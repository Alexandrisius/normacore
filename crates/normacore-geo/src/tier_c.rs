//! Конвейер локальной перетесселяции Tier C для разрешения «серой зоны» ошибки хорды (`I8`).
//!
//! Объединяет аналитическую перетесселяцию в `Rust` (`CircularExtrusion`, `SweptArc`),
//! парсер текстового `.obj` (`f64`) и изолированный CLI-адаптер `IfcConvertFallback`.

use crate::gwn::extract_component_samples;
use crate::model::{
    AnalyticRefineSource::{self, CircularExtrusion, RawBrepStep, SweptArc},
    BlasMesh, BrepRefineRequest, ExternalBrepFallback, RefinedPart,
};
use crate::types::{
    GeoError::{self, BudgetExceeded, ExternalFallback, InvalidGeometry},
    MAX_BLAS_UNCOMPRESSED_BYTES, MAX_OBJ_BYTES, MAX_REFINE_SEGMENTS, MAX_STEP_SUBGRAPH_BYTES,
    is_valid_pose,
};
use glam::DVec3;
use glamx::DPose3;
use std::hash::{BuildHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, atomic::AtomicU64, atomic::Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{cmp::Ordering as CmpOrd, f64::consts::TAU, fs, io::Read, thread};
use twox_hash::XxHash3_64;

const MIN_SWEEP_RAD: f64 = 1e-9; // Минимальный угловой размах дуги (рад).
const FULL_CIRCLE_EPS: f64 = 1e-6; // Допуск замыкания полной окружности/тора (рад).
const MIN_CIRC: u32 = 12; // Минимум сегментов полного круга и сечения трубы.
const MIN_OPEN: u32 = 4; // Минимум сегментов открытой дуги экструзии.
const MIN_ARC: u32 = 8; // Минимум сегментов направляющей дуги `SweptArc`.
const MAX_GRID_CELLS: u64 = 131_072; // Лимит `n_arc * n_tube` (защита от OOM).
const GRID_DENOM: u64 = 1_024; // Знаменатель масштабирования сетки `SweptArc`.
// Минимальный белый список наследуемых переменных окружения для `IfcConvert` (`TMP*` задаётся отдельно).
#[cfg(windows)]
const CLI_ENV_WHITELIST: &[&str] = &["PATH", "SYSTEMROOT", "WINDIR", "COMSPEC"];
#[cfg(unix)]
const CLI_ENV_WHITELIST: &[&str] = &["PATH", "LD_LIBRARY_PATH"];
#[cfg(not(any(windows, unix)))]
const CLI_ENV_WHITELIST: &[&str] = &["PATH"];
static NEXT_WORK_DIR_ID: AtomicU64 = AtomicU64::new(0); // Счётчик каталогов `TempWorkDir`.
type GeoRes<T> = Result<T, GeoError>; // Псевдоним результата для вспомогательных функций модуля.
/// Единая точка входа перетесселяции Tier C до `target_chord_error_m` (`mesh.chord_error_m()`
/// хранит фактическую ошибку: честный `Fail-Closed` при упоре в `MAX_REFINE_SEGMENTS`/бюджет).
pub fn refine_analytic_source(
    source: &AnalyticRefineSource,
    target_chord_error_m: f64,
    brep_fallback: Option<&dyn ExternalBrepFallback>,
) -> Result<RefinedPart, GeoError> {
    if !target_chord_error_m.is_finite() || target_chord_error_m <= 0.0 {
        return Err(InvalidGeometry("target_chord_error_m обязан быть > 0"));
    }
    let err = target_chord_error_m;
    match source {
        CircularExtrusion {
            radius_m: r,
            height_m: h,
            start_angle: a0,
            sweep_angle: da,
            world_pose: p,
        } => build_extrusion(*r, *h, (*a0, *da), *p, err),
        SweptArc {
            directrix_radius_m: dr,
            tube_radius_m: tr,
            start_angle: a0,
            sweep_angle: da,
            world_pose: p,
        } => build_swept(*dr, *tr, (*a0, *da), *p, err),
        RawBrepStep {
            step_id,
            model_offset_rtc: rtc,
            minimal_ifc_bytes: bytes,
        } => {
            if !rtc.is_finite() {
                return Err(InvalidGeometry("неконечный model_offset_rtc"));
            }
            if bytes.len() > MAX_STEP_SUBGRAPH_BYTES {
                return Err(BudgetExceeded("STEP-подграф превышает 2 МБ"));
            }
            let no_fb = || ExternalFallback("ExternalBrepFallback не настроен".into());
            let fb = brep_fallback.ok_or_else(no_fb)?;
            fb.refine_to_mesh(&BrepRefineRequest {
                step_id: *step_id,
                model_offset_rtc: *rtc,
                linear_deflection_m: err,
                minimal_ifc_bytes: Arc::clone(bytes),
            })
        }
    }
}

/// Вычисляет фактическую ошибку хорды `r * (1 - cos(sweep / (2 * n)))` через `2 * r * sin²(sweep / (4 * n))`.
fn chord_error_for_segments(r: f64, sweep_abs: f64, segments: u32) -> f64 {
    let sin_q = (sweep_abs / (4.0 * f64::from(segments))).sin();
    (2.0 * r * sin_q * sin_q).max(0.0)
}
/// Подбирает минимальное число сегментов в `[min_s, MAX_REFINE_SEGMENTS]` и фактическую ошибку хорды.
fn segments_for_chord_error(r: f64, target: f64, sweep: f64, min_s: u32) -> (u32, f64) {
    let max_s = u32::try_from(MAX_REFINE_SEGMENTS).unwrap_or(u32::MAX);
    let (mut lo, mut hi) = (min_s.min(max_s), max_s);
    while lo < hi {
        let m = lo + (hi - lo) / 2;
        let ok = chord_error_for_segments(r, sweep, m) <= target;
        (lo, hi) = if ok { (lo, m) } else { (m + 1, hi) };
    }
    (lo, chord_error_for_segments(r, sweep, lo))
}
/// Валидирует и канонизирует дугу `(start, sweep)` в `(theta_start, sweep_pos, is_full)`.
fn canonical_arc(start: f64, sweep: f64) -> GeoRes<(f64, f64, bool)> {
    if !start.is_finite() || !sweep.is_finite() {
        return Err(InvalidGeometry("неконечные углы дуги Tier C"));
    }
    let abs = sweep.abs();
    if abs <= MIN_SWEEP_RAD || abs > TAU + FULL_CIRCLE_EPS {
        return Err(InvalidGeometry("угловой размах дуги вне (1e-9, 2π]"));
    }
    if abs >= TAU - FULL_CIRCLE_EPS {
        return Ok((start.rem_euclid(TAU), TAU, true));
    }
    let base = if sweep > 0.0 { start } else { start + sweep };
    Ok((base.rem_euclid(TAU), abs, false))
}
/// Пропорционально сжимает сетку `(n_arc, n_tube)` до `<= MAX_GRID_CELLS` без `as`-кастов.
fn clamp_swept_grid(n_arc: u32, n_tube: u32) -> (u32, u32) {
    let (na, nt) = (u64::from(n_arc), u64::from(n_tube));
    if na * nt <= MAX_GRID_CELLS {
        return (n_arc, n_tube);
    }
    let (ma, mt) = (u64::from(MIN_ARC), u64::from(MIN_CIRC));
    let scale = |q: u64| ((na * q / GRID_DENOM).max(ma), (nt * q / GRID_DENOM).max(mt));
    let (mut lo, mut hi) = (1_u64, GRID_DENOM);
    while lo < hi {
        let m = lo + (hi - lo).div_ceil(2);
        let (a, t) = scale(m);
        let ok = a * t <= MAX_GRID_CELLS;
        (lo, hi) = if ok { (m, hi) } else { (lo, m - 1) };
    }
    let (a, t) = scale(lo);
    let cast = |v, fb| u32::try_from(v).unwrap_or(fb);
    (cast(a, MIN_ARC), cast(t, MIN_CIRC))
}
/// Проверяет, что буферы меша укладываются в `MAX_BLAS_UNCOMPRESSED_BYTES` (64 МБ).
fn ensure_blas_budget(verts: usize, tris: usize) -> GeoRes<()> {
    let (vb, tb) = (verts.saturating_mul(24), tris.saturating_mul(12));
    if vb.saturating_add(tb) > MAX_BLAS_UNCOMPRESSED_BYTES {
        return Err(BudgetExceeded("меш Tier C превышает 64 МБ"));
    }
    Ok(())
}
/// Собирает однокомпонентный `BlasMesh` и оборачивает в `RefinedPart` с заданной позой.
fn finish_mesh(err: f64, vs: Vec<DVec3>, ts: Vec<[u32; 3]>, pose: DPose3) -> GeoRes<RefinedPart> {
    let &sample = vs.first().ok_or(InvalidGeometry("пустой меш Tier C"))?;
    let (mesh, world_pose) = (BlasMesh::try_from_parts(err, vs, ts, vec![sample])?, pose);
    Ok(RefinedPart { mesh, world_pose })
}
/// Строит замкнутый меш цилиндра или кругового сектора (`z ∈ [0, h]`, `CCW` наружу).
fn build_extrusion(r: f64, h: f64, arc: (f64, f64), pose: DPose3, err: f64) -> GeoRes<RefinedPart> {
    if !(r.is_finite() && r > 0.0 && h.is_finite() && h > 0.0 && is_valid_pose(&pose)) {
        return Err(InvalidGeometry("невалидные параметры CircularExtrusion"));
    }
    let (theta0, sweep_pos, is_full) = canonical_arc(arc.0, arc.1)?;
    let min_s = if is_full { MIN_CIRC } else { MIN_OPEN };
    let (n_seg, actual_err) = segments_for_chord_error(r, err, sweep_pos, min_s);
    let ring = if is_full { n_seg } else { n_seg + 1 };
    let ring_u = usize::try_from(ring).map_err(|_| BudgetExceeded("переполнение вершин"))?;
    let mut verts = Vec::with_capacity(ring_u * 2 + 2);
    // Нижнее кольцо (`z = 0`) и верхнее кольцо (`z = h`) в направлении `+CCW`.
    for z in [0.0, h] {
        for i in 0..ring {
            let (s, c) = (theta0 + sweep_pos * (f64::from(i) / f64::from(n_seg))).sin_cos();
            verts.push(DVec3::new(r * c, r * s, z));
        }
    }
    let (c_bot, c_top) = (2 * ring, 2 * ring + 1);
    verts.extend([DVec3::ZERO, DVec3::new(0.0, 0.0, h)]);
    let mut tris = Vec::with_capacity(ring_u * 4 + if is_full { 0 } else { 4 });
    for i in 0..n_seg {
        let next = if is_full && i + 1 == n_seg { 0 } else { i + 1 };
        let (b0, b1, t0, t1) = (i, next, ring + i, ring + next);
        // Боковая поверхность наружу, нижняя (`-Z`) и верхняя (`+Z`) крышки.
        tris.extend([[b0, b1, t1], [b0, t1, t0], [c_bot, b1, b0], [c_top, t0, t1]]);
    }
    if !is_full {
        // Две радиальные торцевые стенки сектора с `CCW`-нормалями строго наружу.
        tris.extend([[c_bot, 0, ring], [c_bot, ring, c_top]]);
        tris.extend([[c_bot, c_top, ring + n_seg], [c_bot, ring + n_seg, n_seg]]);
    }
    finish_mesh(actual_err, verts, tris, pose)
}
/// Строит замкнутый меш тороидального отвода (`SweptArc`, `CCW` наружу).
fn build_swept(dr: f64, tr: f64, arc: (f64, f64), pose: DPose3, err: f64) -> GeoRes<RefinedPart> {
    let outer_r = dr + tr;
    if !(outer_r.is_finite() && tr > 0.0 && dr > tr && is_valid_pose(&pose)) {
        return Err(InvalidGeometry("невалидные параметры SweptArc"));
    }
    let (theta0, sweep_pos, is_full) = canonical_arc(arc.0, arc.1)?;
    let (raw_arc, _) = segments_for_chord_error(outer_r, 0.5 * err, sweep_pos, MIN_ARC);
    let (raw_tube, _) = segments_for_chord_error(tr, 0.5 * err, TAU, MIN_CIRC);
    let (n_arc, n_tube) = clamp_swept_grid(raw_arc, raw_tube);
    // Суммируем ошибки хорды дуги и поперечного сечения для честной верхней оценки (`Fail-Closed`).
    let actual_err = chord_error_for_segments(outer_r, sweep_pos, n_arc)
        + chord_error_for_segments(tr, TAU, n_tube);
    let rings = if is_full { n_arc } else { n_arc + 1 };
    let nt_u = usize::try_from(n_tube).map_err(|_| BudgetExceeded("SweptArc"))?;
    let r_u = usize::try_from(rings).map_err(|_| BudgetExceeded("SweptArc"))?;
    let cells = r_u.saturating_mul(nt_u);
    let (cap_verts, cap_tris) = (cells + 2, cells * 2 + nt_u * 2);
    ensure_blas_budget(cap_verts, cap_tris)?;
    // Предвычисляем `(sin φ, cos φ)` окружности поперечного сечения один раз.
    let ps = TAU / f64::from(n_tube);
    let tube_sc: Vec<_> = (0..n_tube).map(|j| (f64::from(j) * ps).sin_cos()).collect();
    let mut verts = Vec::with_capacity(cap_verts);
    for i in 0..rings {
        let (st, ct) = (theta0 + sweep_pos * (f64::from(i) / f64::from(n_arc))).sin_cos();
        for &(sp, cp) in &tube_sc {
            let rad = dr + tr * cp;
            verts.push(DVec3::new(rad * ct, rad * st, tr * sp));
        }
    }
    let mut tris = Vec::with_capacity(cap_tris);
    for i in 0..n_arc {
        let i_next = if is_full && i + 1 == n_arc { 0 } else { i + 1 };
        let (row0, row1) = (i * n_tube, i_next * n_tube);
        for j in 0..n_tube {
            let j_next = if j + 1 == n_tube { 0 } else { j + 1 };
            let (v00, v10, v11, v01) = (row0 + j, row1 + j, row1 + j_next, row0 + j_next);
            // Обход `∂p/∂θ × ∂p/∂φ` ориентирует нормали строго наружу трубы.
            tris.extend([[v00, v10, v11], [v00, v11, v01]]);
        }
    }
    if !is_full {
        let c0 = u32::try_from(verts.len()).map_err(|_| BudgetExceeded("индекс"))?;
        let c1 = c0.checked_add(1).ok_or(BudgetExceeded("индекс"))?;
        let ((s0, cs0), (s1, cs1)) = (theta0.sin_cos(), (theta0 + sweep_pos).sin_cos());
        verts.push(DVec3::new(dr * cs0, dr * s0, 0.0));
        verts.push(DVec3::new(dr * cs1, dr * s1, 0.0));
        let last = n_arc * n_tube;
        for j in 0..n_tube {
            let j_next = if j + 1 == n_tube { 0 } else { j + 1 };
            // Начальный торец вдоль `-tangent_start`, конечный — вдоль `+tangent_end`.
            tris.extend([[c0, j, j_next], [c1, last + j_next, last + j]]);
        }
    }
    finish_mesh(actual_err, verts, tris, pose)
}

/// Парсит текстовый `.obj` (`f64`) в `BlasMesh` с выделением связных компонент для `GWN`.
pub fn parse_obj_to_blas_mesh(obj_bytes: &[u8], chord_error_m: f64) -> Result<BlasMesh, GeoError> {
    if obj_bytes.len() > MAX_OBJ_BYTES {
        return Err(BudgetExceeded("размер .obj превышает 32 МБ"));
    }
    if !chord_error_m.is_finite() || chord_error_m < 0.0 {
        return Err(InvalidGeometry("chord_error_m обязан быть >= 0"));
    }
    let text = std::str::from_utf8(obj_bytes).map_err(|_| InvalidGeometry("невалидный UTF-8"))?;
    let (mut verts, mut tris, mut face) = (Vec::new(), Vec::new(), Vec::new());
    for raw_line in text.lines() {
        let mut parts = raw_line.split('#').next().unwrap_or("").split_whitespace();
        match parts.next() {
            Some("v") => {
                if u32::try_from(verts.len()).is_err() {
                    return Err(BudgetExceeded("вершин .obj > u32::MAX"));
                }
                verts.push(parse_obj_vertex(&mut parts)?);
                ensure_blas_budget(verts.len(), tris.len())?;
            }
            Some("f") => {
                face.clear();
                for tok in parts {
                    let s = tok.split('/').next().unwrap_or("");
                    let raw = s.parse::<i64>().map_err(|_| InvalidGeometry("индекс f"))?;
                    face.push(resolve_obj_index(raw, verts.len())?);
                    let est_tris = tris.len().saturating_add(face.len().saturating_sub(2));
                    ensure_blas_budget(verts.len(), est_tris)?;
                }
                let Some((&v0, rest)) = face.split_first().filter(|(_, r)| r.len() >= 2) else {
                    return Err(InvalidGeometry("грань f содержит < 3 вершин"));
                };
                // Веерная триангуляция `(v0, v_{k-1}, v_k)` с пропуском вырожденных треугольников.
                for pair in rest.windows(2) {
                    if v0 != pair[0] && pair[0] != pair[1] && pair[1] != v0 {
                        tris.push([v0, pair[0], pair[1]]);
                    }
                }
                ensure_blas_budget(verts.len(), tris.len())?;
            }
            _ => {}
        }
    }
    let samples = extract_component_samples(&verts, &tris)?;
    BlasMesh::try_from_parts(chord_error_m, verts, tris, samples)
}
/// Разбирает вершину `.obj` в формате `x y z [w]` с проверкой конечности всех координат.
fn parse_obj_vertex(parts: &mut std::str::SplitWhitespace<'_>) -> GeoRes<DVec3> {
    let pf = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
    let mut nf = || parts.next().and_then(pf);
    let (Some(x), Some(y), Some(z)) = (nf(), nf(), nf()) else {
        return Err(InvalidGeometry("некорректная вершина v в .obj"));
    };
    let w = match (parts.next(), parts.next()) {
        (None, _) => 1.0,
        (Some(s), None) => pf(s).unwrap_or(0.0),
        _ => return Err(InvalidGeometry("лишние поля вершины v")),
    };
    // Деление конечного вектора на `±0.0` всегда даёт `NaN`/`±Inf`, отсекаемые `is_finite()`.
    let pt = DVec3::new(x, y, z) / w;
    pt.is_finite()
        .then_some(pt)
        .ok_or(InvalidGeometry("неконечная вершина или w=0 в .obj"))
}
/// Преобразует 1-based положительный или отрицательный индекс вершины `.obj` в `u32`.
fn resolve_obj_index(raw: i64, len: usize) -> GeoRes<u32> {
    let d = usize::try_from(raw.unsigned_abs()).ok();
    let idx = match raw.cmp(&0) {
        CmpOrd::Greater => d.map(|k| k - 1),
        CmpOrd::Less => d.and_then(|b| len.checked_sub(b)),
        CmpOrd::Equal => None,
    }
    .filter(|&k| k < len);
    let k = idx.ok_or(InvalidGeometry("индекс .obj вне границ"))?;
    u32::try_from(k).map_err(|_| BudgetExceeded("индекс .obj > u32"))
}
/// Создаёт временный подкаталог с правами `0o700` на Unix для изоляции от других пользователей.
#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new().mode(0o700).create(dir)
}
/// Создаёт временный подкаталог на не-Unix платформах.
#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir(dir)
}
/// RAII-страж уникального временного каталога одного запуска `IfcConvertFallback`.
struct TempWorkDir(PathBuf);
impl TempWorkDir {
    /// Создаёт базовый `cache_dir` и непредсказуемый подкаталог `nc_tier_c_<pid>_<seq>_<rnd>`.
    fn create_in(cache_dir: &Path) -> GeoRes<Self> {
        fs::create_dir_all(cache_dir)?;
        let pid = std::process::id();
        for _ in 0..16_u8 {
            let seq = NEXT_WORK_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let dt = SystemTime::now().duration_since(UNIX_EPOCH).ok();
            let rs = std::collections::hash_map::RandomState::new();
            let mut h = XxHash3_64::new();
            (pid, seq, dt, rs.build_hasher().finish()).hash(&mut h);
            let dir = cache_dir.join(format!("nc_tier_c_{pid}_{seq}_{:016x}", h.finish()));
            match create_private_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(GeoError::Io(e)),
            }
        }
        Err(ExternalFallback("не создан временный каталог".into()))
    }
}
impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// Суммирует размеры обычных файлов верхнего уровня в `dir` без перехода по симлинкам.
fn work_dir_bytes(dir: &Path) -> u64 {
    let sz = |e: fs::DirEntry| {
        let m = fs::symlink_metadata(e.path()).ok()?;
        m.file_type().is_file().then_some(m.len())
    };
    fs::read_dir(dir).map_or(0, |r| {
        r.flatten().filter_map(sz).fold(0, u64::saturating_add)
    })
}
/// Ждёт завершения `IfcConvert` в пределах `dur` и лимитов `out_path`/`work_dir`, иначе убивает.
fn wait_child(c: &mut Child, dur: Duration, id: u32, out_path: &Path, max_obj: u64) -> GeoRes<()> {
    let (t0, max_dir, dir) = (Instant::now(), max_obj.saturating_mul(2), out_path.parent());
    let status = loop {
        let err = match c.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if fs::symlink_metadata(out_path).is_ok_and(|m| m.len() > max_obj) => {
                BudgetExceeded("выходной .obj превышает 32 МБ")
            }
            Ok(None) if dir.is_some_and(|d| work_dir_bytes(d) > max_dir) => {
                BudgetExceeded("каталог IfcConvert превышает лимит размера")
            }
            Ok(None) if t0.elapsed() < dur => {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(e) => ExternalFallback(format!("ошибка ожидания IfcConvert: {e}")),
            Ok(None) => ExternalFallback("превышен таймаут внешнего процесса IfcConvert".into()),
        };
        let _ = c.kill();
        let _ = c.wait();
        return Err(err);
    };
    if !status.success() {
        return Err(ExternalFallback(format!("IfcConvert #{id}: {status}")));
    }
    Ok(())
}
/// Изолированный CLI-адаптер перетесселяции `NURBS`/`IfcAdvancedBrep` через внешний `IfcConvert`.
///
/// Изолирует `TMPDIR`/`TEMP`/`TMP` в приватном `work_dir`, ограничивает таймаут и объём
/// входа/выхода/каталога; в продакшене запускается в sidecar/cgroup с `mem_limit`/`RLIMIT_AS`/`RLIMIT_FSIZE`.
#[derive(Debug, Clone)]
pub struct IfcConvertFallback {
    executable: PathBuf, // Путь к `IfcConvert` (строго через `Command::new` без shell).
    cache_dir: PathBuf,  // Корневой каталог кэша для временных поддиректорий одного вызова.
    timeout: Duration,   // Предельное время выполнения процесса до принудительного завершения.
}
impl IfcConvertFallback {
    /// Валидирует параметры и создаёт CLI-адаптер `IfcConvertFallback`.
    pub fn try_new(
        executable: impl Into<PathBuf>,
        cache_dir: impl Into<PathBuf>,
        timeout: Duration,
    ) -> Result<Self, GeoError> {
        let (executable, cache_dir) = (executable.into(), cache_dir.into());
        let empty = executable.as_os_str().is_empty() || cache_dir.as_os_str().is_empty();
        if empty || timeout.is_zero() {
            return Err(InvalidGeometry("невалидные параметры IfcConvertFallback"));
        }
        Ok(Self {
            executable,
            cache_dir,
            timeout,
        })
    }
}
impl ExternalBrepFallback for IfcConvertFallback {
    fn refine_to_mesh(&self, req: &BrepRefineRequest) -> Result<RefinedPart, GeoError> {
        if req.minimal_ifc_bytes.len() > MAX_STEP_SUBGRAPH_BYTES {
            return Err(BudgetExceeded("STEP-подграф превышает 2 МБ"));
        }
        let (def_in, rtc) = (req.linear_deflection_m, req.model_offset_rtc);
        if !(def_in.is_finite() && def_in > 0.0 && rtc.is_finite()) {
            return Err(InvalidGeometry("невалидные параметры BrepRefineRequest"));
        }
        let work_dir = TempWorkDir::create_in(&self.cache_dir)?;
        let out_path = work_dir.0.join("output.obj");
        fs::write(work_dir.0.join("input.ifc"), &req.minimal_ifc_bytes)?;
        // Абсолютизируем относительный путь с разделителями до смены `current_dir`.
        let exe = if self.executable.components().count() > 1 && self.executable.is_relative() {
            std::env::current_dir()?.join(&self.executable)
        } else {
            self.executable.clone()
        };
        let def = def_in.clamp(1e-5, 0.01);
        let (def_arg, off) = (format!("{def:.6}"), -rtc);
        let norm = |v: f64| if v.abs() < 0.5e-6 { 0.0 } else { v };
        let (ox, oy, oz) = (norm(off.x), norm(off.y), norm(off.z));
        // Единый аргумент `--model-offset=...` со знаком минус против `boost::program_options`.
        let off_arg = format!("--model-offset={ox:.6};{oy:.6};{oz:.6}");
        let env_kv = |&k| std::env::var_os(k).map(|v| (k, v));
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&work_dir.0).env_clear();
        // Изолируем каталог временных файлов дочернего процесса в приватном `work_dir`.
        #[cfg(unix)]
        cmd.env("TMPDIR", &work_dir.0);
        #[cfg(windows)]
        cmd.env("TEMP", &work_dir.0).env("TMP", &work_dir.0);
        cmd.envs(CLI_ENV_WHITELIST.iter().filter_map(env_kv))
            .args(["input.ifc", "output.obj", "--kernel", "opencascade"])
            .args(["--mesher-linear-deflection", &def_arg, &off_arg]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let map_e = |e| ExternalFallback(format!("сбой запуска IfcConvert: {e}"));
        let mut child = cmd.spawn().map_err(map_e)?;
        let max_obj = u64::try_from(MAX_OBJ_BYTES).unwrap_or(u64::MAX);
        wait_child(&mut child, self.timeout, req.step_id, &out_path, max_obj)?;
        let meta = fs::symlink_metadata(&out_path)
            .map_err(|e| ExternalFallback(format!("выходной .obj не создан: {e}")))?;
        if !meta.file_type().is_file() {
            return Err(ExternalFallback("выходной .obj не является файлом".into()));
        }
        if meta.len() > max_obj {
            return Err(BudgetExceeded("выходной .obj превышает 32 МБ"));
        }
        let file = fs::File::open(&out_path)?;
        // `fstat` дескриптора отсекает FIFO/устройство; `0o700` + `wait_child` защищают от symlink-swap.
        if !file.metadata()?.file_type().is_file() {
            return Err(ExternalFallback("выходной .obj не обычный файл".into()));
        }
        let (mut obj, lim) = (Vec::new(), max_obj.saturating_add(1));
        file.take(lim).read_to_end(&mut obj)?;
        if obj.len() > MAX_OBJ_BYTES {
            return Err(BudgetExceeded("выходной .obj превысил 32 МБ"));
        }
        // `--model-offset` уже перевёл `.obj` в локальную систему федерации; учитываем квантование.
        let q6 = |v: f64| (v * 1e6).round() * 1e-6;
        let qe = DVec3::new(q6(ox) - off.x, q6(oy) - off.y, q6(oz) - off.z).length();
        let (mesh, world_pose) = (parse_obj_to_blas_mesh(&obj, def + qe)?, DPose3::IDENTITY);
        Ok(RefinedPart { mesh, world_pose })
    }
}
