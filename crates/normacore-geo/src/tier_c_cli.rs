//! Изолированный CLI-адаптер Tier C (`IfcConvertFallback`) для перетесселяции `NURBS`/`IfcAdvancedBrep`.
//!
//! Запускает внешний `IfcConvert` в приватном абсолютном рабочем каталоге с очищенным окружением,
//! контролем таймаута, размера выходного `.obj` и суммарного объёма подкаталогов (`I8`).

use crate::model::{BrepRefineRequest, ExternalBrepFallback, RefinedPart};
use crate::tier_c::parse_obj_to_blas_mesh;
use crate::types::{
    GeoError::{self, BudgetExceeded, ExternalFallback, InvalidGeometry},
    MAX_OBJ_BYTES, MAX_STEP_SUBGRAPH_BYTES,
};
use glam::DVec3;
use glamx::DPose3;
use std::fs;
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use twox_hash::XxHash3_64;

/// Предельная глубина обхода подкаталогов рабочего каталога `IfcConvert`.
const MAX_WORK_DIR_DEPTH: usize = 16;
/// Предельное число записей при обходе рабочего каталога `IfcConvert`.
const MAX_WORK_DIR_ENTRIES: usize = 1_024;
// Минимальный белый список наследуемых переменных окружения для `IfcConvert` (`TMP*` задаётся отдельно).
#[cfg(windows)]
const CLI_ENV_WHITELIST: &[&str] = &["PATH", "SYSTEMROOT", "WINDIR", "COMSPEC"];
#[cfg(unix)]
const CLI_ENV_WHITELIST: &[&str] = &["PATH", "LD_LIBRARY_PATH"];
#[cfg(not(any(windows, unix)))]
const CLI_ENV_WHITELIST: &[&str] = &["PATH"];
/// Монотонный счётчик уникальных временных каталогов `TempWorkDir`.
static NEXT_WORK_DIR_ID: AtomicU64 = AtomicU64::new(0);
/// Псевдоним результата для вспомогательных функций CLI-адаптера.
type GeoRes<T> = Result<T, GeoError>;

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

/// RAII-страж уникального абсолютного временного каталога одного запуска `IfcConvertFallback`.
struct TempWorkDir(PathBuf);

impl TempWorkDir {
    /// Создаёт базовый `cache_dir` (предварительно абсолютизируя относительный путь)
    /// и непредсказуемый приватный подкаталог `nc_tier_c_<pid>_<seq>_<rnd>`.
    fn create_in(cache_dir: &Path) -> GeoRes<Self> {
        // Абсолютизируем `cache_dir`, чтобы `work_dir.0` и `TMPDIR`/`TEMP`/`TMP`
        // оставались валидными после смены `current_dir` дочернего процесса.
        let abs_base = if cache_dir.is_relative() {
            std::env::current_dir()?.join(cache_dir)
        } else {
            cache_dir.to_path_buf()
        };
        fs::create_dir_all(&abs_base)?;
        let pid = std::process::id();
        for _ in 0..16_u8 {
            let seq = NEXT_WORK_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let dt = SystemTime::now().duration_since(UNIX_EPOCH).ok();
            let rs = std::collections::hash_map::RandomState::new();
            let mut h = XxHash3_64::new();
            (pid, seq, dt, rs.build_hasher().finish()).hash(&mut h);
            let dir = abs_base.join(format!("nc_tier_c_{pid}_{seq}_{:016x}", h.finish()));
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

/// Итеративно суммирует размеры обычных файлов в `dir` и всех его подкаталогах
/// без перехода по симлинкам (`fs::symlink_metadata`).
///
/// При превышении `MAX_WORK_DIR_DEPTH` или `MAX_WORK_DIR_ENTRIES` возвращает `u64::MAX`
/// (`Fail-Closed` → `BudgetExceeded` в `wait_child`).
fn work_dir_bytes(dir: &Path) -> u64 {
    let mut total = 0_u64;
    let mut seen = 0_usize;
    // Явный стек `(каталог, глубина)` предотвращает переполнение стека вызовов.
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    while let Some((cur_dir, depth)) = stack.pop() {
        let entries = match fs::read_dir(&cur_dir) {
            Ok(e) => e,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(_) => return u64::MAX,
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return u64::MAX;
            };
            seen = seen.saturating_add(1);
            if seen > MAX_WORK_DIR_ENTRIES {
                return u64::MAX;
            }
            let entry_path = entry.path();
            let meta = match fs::symlink_metadata(&entry_path) {
                Ok(m) => m,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(_) => return u64::MAX,
            };
            let ft = meta.file_type();
            if ft.is_file() {
                total = total.saturating_add(meta.len());
            } else if ft.is_dir() {
                if depth >= MAX_WORK_DIR_DEPTH {
                    return u64::MAX;
                }
                stack.push((entry_path, depth + 1));
            } else {
                // Симлинки, FIFO и устройства внутри `work_dir` отклоняются Fail-Closed.
                return u64::MAX;
            }
        }
    }
    total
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
    if dir.is_some_and(|d| work_dir_bytes(d) > max_dir) {
        return Err(BudgetExceeded("каталог IfcConvert превышает лимит размера"));
    }
    if !status.success() {
        return Err(ExternalFallback(format!("IfcConvert #{id}: {status}")));
    }
    Ok(())
}

/// Изолированный CLI-адаптер перетесселяции `NURBS`/`IfcAdvancedBrep` через внешний `IfcConvert`.
///
/// Изолирует `TMPDIR`/`TEMP`/`TMP` в приватном абсолютном `work_dir`, ограничивает таймаут
/// и объём входа/выхода/подкаталогов; в продакшене запускается в sidecar/cgroup с
/// `mem_limit`/`RLIMIT_AS`/`RLIMIT_FSIZE`.
#[derive(Debug, Clone)]
pub struct IfcConvertFallback {
    /// Путь к `IfcConvert` (строго через `Command::new` без shell).
    executable: PathBuf,
    /// Корневой каталог кэша для временных поддиректорий одного вызова.
    cache_dir: PathBuf,
    /// Предельное время выполнения процесса до принудительного завершения.
    timeout: Duration,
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
        let q6 = |v: f64| (v * 1e6).round() * 1e-6;
        let off = -rtc;
        let norm = |v: f64| if v.abs() < 0.5e-6 { 0.0 } else { v };
        let (ox, oy, oz) = (norm(off.x), norm(off.y), norm(off.z));
        let qe = DVec3::new(q6(ox) - off.x, q6(oy) - off.y, q6(oz) - off.z).length();
        let valid_rtc = rtc.is_finite() && (off * 1e6).is_finite() && qe.is_finite();
        if !(def_in.is_finite() && def_in > 0.0 && valid_rtc) {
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
        // Квантуем `--mesher-linear-deflection` и `--model-offset` с шагом `1e-6` для
        // согласованности переданного аргумента CLI и консервативной оценки `chord_error_m`.
        let def = def_in.clamp(1e-5, 0.01);
        let def_sent = q6(def);
        let def_arg = format!("{def_sent:.6}");
        // Единый аргумент `--model-offset=...` со знаком минус против `boost::program_options`.
        let off_arg = format!("--model-offset={ox:.6};{oy:.6};{oz:.6}");
        let env_kv = |&k| std::env::var_os(k).map(|v| (k, v));
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&work_dir.0).env_clear();
        // Изолируем каталог временных файлов дочернего процесса в приватном абсолютном `work_dir`.
        #[cfg(unix)]
        cmd.env("TMPDIR", &work_dir.0);
        #[cfg(windows)]
        cmd.env("TEMP", &work_dir.0).env("TMP", &work_dir.0);
        cmd.envs(CLI_ENV_WHITELIST.iter().filter_map(env_kv))
            .args(["input.ifc", "output.obj", "--kernel", "opencascade"])
            .args(["--mesher-linear-deflection", &def_arg, &off_arg])
            // В `IfcConvert 0.8+` по умолчанию исключаются `IfcOpeningElement` и `IfcSpace`;
            // явный минимальный `--exclude=entities IfcVirtualElement` снимает дефолтный фильтр,
            // чтобы перетесселировать проёмы и помещения из минимального `STEP`-подграфа.
            .args(["--exclude=entities", "IfcVirtualElement"]);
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
        // `--model-offset` уже перевёл `.obj` в локальную систему федерации; учитываем
        // погрешность квантования сдвига и верхнюю границу округлённого `--mesher-linear-deflection`.
        let (mesh, world_pose) = (
            parse_obj_to_blas_mesh(&obj, def.max(def_sent) + qe)?,
            DPose3::IDENTITY,
        );
        Ok(RefinedPart { mesh, world_pose })
    }
}
