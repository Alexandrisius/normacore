//! Комплексные интеграционные тесты конвейера локальной перетесселяции Tier C (`tier_c`):
//! аналитическая перетесселяция `CircularExtrusion` и `SweptArc`, маршрутизация `RawBrepStep`,
//! `f64`-парсер `.obj` (`parse_obj_to_blas_mesh`) и кроссплатформенный CLI-адаптер `IfcConvertFallback`.

use std::error::Error;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::fmt::Debug;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use glam::{DQuat, DVec3, EulerRot};
use glamx::DPose3;
use normacore_geo::{
    Aabb3, AnalyticRefineSource, BlasMesh, BrepRefineRequest, ExternalBrepFallback, GeoError,
    IfcConvertFallback, MAX_BLAS_UNCOMPRESSED_BYTES, MAX_OBJ_BYTES, MAX_REFINE_SEGMENTS,
    MAX_STEP_SUBGRAPH_BYTES, RefinedPart, parse_obj_to_blas_mesh, refine_analytic_source,
    winding_number_point,
};

/// Тип результата интеграционных тестов без `unwrap`/`expect`/`panic!`.
type TestResult = Result<(), Box<dyn Error>>;

/// Типичные госкоординаты площадки федерации в двойной точности (`f64`, метры).
const STATE_ORIGIN: DVec3 = DVec3::new(500_000.0, 6_000_000.0, 150.0);

/// Лимит ячеек сетки `n_arc * n_tube` в `SweptArc` (защита от `OOM`).
const MAX_SWEPT_GRID_CELLS: usize = 131_072;

/// Координатор создания и запуска stub-скриптов: исключает Linux `ETXTBSY` (`os error 26`)
/// при параллельном `fs::write` + `fork`/`exec` между потоками `cargo test` (`write` на запись,
/// `read` на параллельное выполнение `IfcConvertFallback`).
static STUB_EXEC_GATE: RwLock<()> = RwLock::new(());

/// Тестовая обёртка над `IfcConvertFallback`, берущая `STUB_EXEC_GATE.read()` на время запуска.
struct GatedFallback(IfcConvertFallback);

impl ExternalBrepFallback for GatedFallback {
    fn refine_to_mesh(&self, req: &BrepRefineRequest) -> Result<RefinedPart, GeoError> {
        let _guard = STUB_EXEC_GATE
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        self.0.refine_to_mesh(req)
    }
}

/// Эталонный текстовый `.obj` единичного замкнутого куба `[0, 1]^3` из 6 квадов (`CCW` наружу).
const SAMPLE_CUBE_OBJ: &str = "\
# Единичный куб из 6 квадов для веерной триангуляции
v 0.0 0.0 0.0
v 1.0 0.0 0.0
v 1.0 1.0 0.0
v 0.0 1.0 0.0
v 0.0 0.0 1.0
v 1.0 0.0 1.0
v 1.0 1.0 1.0
v 0.0 1.0 1.0
f 1 4 3 2
f 5 6 7 8
f 1 2 6 5
f 4 8 7 3
f 1 5 8 4
f 2 3 7 6
";

/// Монотонный счётчик уникальных имён временных каталогов для изоляции параллельных тестов.
static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

// =================================================================================================
// Общие вспомогательные проверки, математика, RAII-каталог и кроссплатформенные stub-скрипты
// =================================================================================================

/// Проверяет произвольный булев инвариант и возвращает диагностическую ошибку вместо `panic!`.
fn ensure(condition: bool, message: impl Into<String>) -> TestResult {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

/// Проверяет равенство двух значений (`PartialEq + Debug`) без вызова `assert_eq!`.
fn assert_eq_val<T: PartialEq + Debug + ?Sized>(
    actual: &T,
    expected: &T,
    context: &str,
) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{context}: ожидалось {expected:?}, получено {actual:?}").into())
    }
}

/// Проверяет близость двух конечных `f64` с допуском `eps` (без `clippy::float_cmp`).
fn assert_near(actual: f64, expected: f64, eps: f64, context: &str) -> TestResult {
    if !actual.is_finite() || !expected.is_finite() {
        return Err(
            format!("{context}: неконечное значение actual={actual}, expected={expected}").into(),
        );
    }
    let delta = (actual - expected).abs();
    if delta > eps {
        return Err(format!(
            "{context}: ожидалось {expected}, получено {actual} (|Δ|={delta} > {eps})"
        )
        .into());
    }
    Ok(())
}

/// Проверяет близость двух `DVec3` по евклидовой норме с допуском `eps`.
fn assert_vec_near(actual: DVec3, expected: DVec3, eps: f64, context: &str) -> TestResult {
    if !actual.is_finite() || !expected.is_finite() {
        return Err(
            format!("{context}: неконечный вектор actual={actual}, expected={expected}").into(),
        );
    }
    let delta = (actual - expected).length();
    if delta > eps {
        return Err(format!(
            "{context}: ожидался вектор {expected}, получен {actual} (|Δ|={delta} > {eps})"
        )
        .into());
    }
    Ok(())
}

/// Проверяет точное сохранение позы `DPose3` (вектор сдвига и единичный кватернион поворота).
fn assert_pose_near(actual: DPose3, expected: DPose3, eps: f64, context: &str) -> TestResult {
    assert_vec_near(
        actual.translation,
        expected.translation,
        eps,
        &format!("{context} (translation)"),
    )?;
    assert_near(
        actual.rotation.x,
        expected.rotation.x,
        eps,
        &format!("{context} (rot.x)"),
    )?;
    assert_near(
        actual.rotation.y,
        expected.rotation.y,
        eps,
        &format!("{context} (rot.y)"),
    )?;
    assert_near(
        actual.rotation.z,
        expected.rotation.z,
        eps,
        &format!("{context} (rot.z)"),
    )?;
    assert_near(
        actual.rotation.w,
        expected.rotation.w,
        eps,
        &format!("{context} (rot.w)"),
    )
}

/// Проверяет, что операция завершилась ошибкой `GeoError::InvalidGeometry`.
fn assert_invalid_geometry<T: Debug>(result: Result<T, GeoError>, context: &str) -> TestResult {
    match result {
        Err(GeoError::InvalidGeometry(_)) => Ok(()),
        other => Err(
            format!("{context}: ожидалась GeoError::InvalidGeometry, получено {other:?}").into(),
        ),
    }
}

/// Проверяет, что операция завершилась ошибкой `GeoError::BudgetExceeded`.
fn assert_budget_exceeded<T: Debug>(result: Result<T, GeoError>, context: &str) -> TestResult {
    match result {
        Err(GeoError::BudgetExceeded(_)) => Ok(()),
        other => {
            Err(format!("{context}: ожидалась GeoError::BudgetExceeded, получено {other:?}").into())
        }
    }
}

/// Проверяет, что операция завершилась ошибкой `GeoError::ExternalFallback`.
fn assert_external_fallback<T: Debug>(result: Result<T, GeoError>, context: &str) -> TestResult {
    match result {
        Err(GeoError::ExternalFallback(_)) => Ok(()),
        other => Err(format!(
            "{context}: ожидалась GeoError::ExternalFallback, получено {other:?}"
        )
        .into()),
    }
}

/// Вычисляет аналитическую ошибку хорды `2 * radius * sin²(sweep_abs / (4 * segments))`.
fn analytic_chord_error(radius: f64, sweep_abs: f64, segments: u32) -> f64 {
    let sin_quarter = (sweep_abs / (4.0 * f64::from(segments))).sin();
    2.0 * radius * sin_quarter * sin_quarter
}

/// Подбирает минимальное число сегментов в `[min_seg, MAX_REFINE_SEGMENTS]`,
/// при котором ошибка хорды не превышает `target`.
fn expected_segments_for_chord_error(
    radius: f64,
    target: f64,
    sweep_abs: f64,
    min_seg: u32,
) -> Result<u32, Box<dyn Error>> {
    let max_seg = u32::try_from(MAX_REFINE_SEGMENTS)?;
    let (mut lo, mut hi) = (min_seg.min(max_seg), max_seg);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if analytic_chord_error(radius, sweep_abs, mid) <= target {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(lo)
}

/// Вычисляет относительный путь с разделителями от каталога `from` до файла `to`
/// (возвращает `None`, если корни или буквы дисков не совпадают).
fn relative_path_from_dir(from: &Path, to: &Path) -> Result<Option<PathBuf>, Box<dyn Error>> {
    let canon_from = fs::canonicalize(from)?;
    let canon_to = fs::canonicalize(to)?;
    let from_comps: Vec<_> = canon_from.components().collect();
    let to_comps: Vec<_> = canon_to.components().collect();
    if from_comps.first() != to_comps.first() {
        return Ok(None);
    }
    let common = from_comps
        .iter()
        .zip(&to_comps)
        .take_while(|(lhs, rhs)| lhs == rhs)
        .count();
    let mut rel = PathBuf::new();
    for _ in common..from_comps.len() {
        rel.push("..");
    }
    for comp in to_comps.iter().skip(common) {
        rel.push(comp.as_os_str());
    }
    if rel.is_relative() && rel.components().count() > 1 {
        Ok(Some(rel))
    } else {
        Ok(None)
    }
}

/// Возвращает канонический путь существующего каталога без Windows-префикса `\\?\`,
/// чтобы `%CD%` (`cmd.exe`) и `pwd` (`sh`) совпадали с путём, переданным в `Command::env`.
fn canonical_dir_for_cli(dir: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let canon = fs::canonicalize(dir)?;
    #[cfg(windows)]
    if let Some(stripped) = canon
        .to_str()
        .and_then(|raw| raw.strip_prefix(r"\\?\"))
        .filter(|path| !path.starts_with("UNC\\"))
    {
        return Ok(PathBuf::from(stripped));
    }
    Ok(canon)
}

/// Сравнивает два пути с учётом регистронезависимости файловой системы Windows.
fn same_path_platform(lhs: &Path, rhs: &Path) -> bool {
    #[cfg(windows)]
    {
        match (lhs.to_str(), rhs.to_str()) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => lhs == rhs,
        }
    }
    #[cfg(not(windows))]
    {
        lhs == rhs
    }
}

/// Извлекает значение поля `KEY=VALUE` из построчного лога stub-скрипта.
fn extract_log_field<'a>(lines: &[&'a str], key: &str) -> Result<&'a str, Box<dyn Error>> {
    let prefix = format!("{key}=");
    for &line in lines {
        if let Some(value) = line.strip_prefix(&prefix) {
            return Ok(value);
        }
    }
    Err(format!("в логе stub-скрипта отсутствует поле {key} (строки: {lines:?})").into())
}

/// Находит реально присутствующую в процессе не-whitelist переменную окружения (без `unsafe set_var`).
fn find_non_whitelist_env_var() -> Result<String, Box<dyn Error>> {
    // Белый список всех платформ, чтобы гарантированно выбрать очищаемую переменную.
    const ENV_WHITELIST: &[&str] = &[
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "TEMP",
        "TMP",
        "LD_LIBRARY_PATH",
        "TMPDIR",
    ];
    if std::env::var("CARGO_PKG_NAME").is_ok_and(|val| !val.is_empty()) {
        return Ok("CARGO_PKG_NAME".to_string());
    }
    for (key, val) in std::env::vars() {
        let valid_first = key
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_');
        let valid_rest = key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        let in_whitelist = ENV_WHITELIST
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&key));
        if !val.is_empty() && valid_first && valid_rest && !in_whitelist {
            return Ok(key);
        }
    }
    Err("в окружении процесса не найдена не-whitelist переменная для проверки env_clear".into())
}

/// Вычисляет знаковый объём замкнутого меша (`> 0` при внешней `CCW`-ориентации нормалей).
fn mesh_signed_volume(vertices: &[DVec3], indices: &[[u32; 3]]) -> Result<f64, Box<dyn Error>> {
    let mut six_volume = 0.0_f64;
    for &[i0, i1, i2] in indices {
        let v0 = *vertices
            .get(usize::try_from(i0)?)
            .ok_or("индекс i0 вне буфера вершин")?;
        let v1 = *vertices
            .get(usize::try_from(i1)?)
            .ok_or("индекс i1 вне буфера вершин")?;
        let v2 = *vertices
            .get(usize::try_from(i2)?)
            .ok_or("индекс i2 вне буфера вершин")?;
        six_volume += v0.dot(v1.cross(v2));
    }
    Ok(six_volume / 6.0)
}

/// Проверяет, что каждый треугольник выпуклого меша имеет ненулевую внешнюю `CCW`-нормаль
/// относительно строго внутренней точки `inner_point`.
fn assert_convex_outward_normals(
    vertices: &[DVec3],
    indices: &[[u32; 3]],
    inner_point: DVec3,
    context: &str,
) -> TestResult {
    for (tri_idx, &[i0, i1, i2]) in indices.iter().enumerate() {
        let v0 = *vertices
            .get(usize::try_from(i0)?)
            .ok_or("индекс i0 вне буфера вершин")?;
        let v1 = *vertices
            .get(usize::try_from(i1)?)
            .ok_or("индекс i1 вне буфера вершин")?;
        let v2 = *vertices
            .get(usize::try_from(i2)?)
            .ok_or("индекс i2 вне буфера вершин")?;
        let normal = (v1 - v0).cross(v2 - v0);
        if normal.length_squared() <= 1e-24 {
            return Err(format!("{context}: вырожденный треугольник #{tri_idx}").into());
        }
        let centroid = (v0 + v1 + v2) * (1.0 / 3.0);
        if (centroid - inner_point).dot(normal) <= 0.0 {
            return Err(format!(
                "{context}: треугольник #{tri_idx} ориентирован внутрь (normal={normal})"
            )
            .into());
        }
    }
    Ok(())
}

/// Проверяет, что `GWN` меша равен `+1.0 ± 1e-6` во всех внутренних точках и `0.0 ± 1e-6` во всех внешних.
fn assert_watertight_gwn(
    mesh: &BlasMesh,
    inside_points: &[DVec3],
    outside_points: &[DVec3],
    context: &str,
) -> TestResult {
    let vertices = mesh.vertices();
    let indices = mesh.indices();
    for (idx, &point) in inside_points.iter().enumerate() {
        let gwn = winding_number_point(point, vertices, indices);
        assert_near(
            gwn,
            1.0,
            1e-6,
            &format!("{context}: GWN внутренней точки #{idx} ({point})"),
        )?;
    }
    for (idx, &point) in outside_points.iter().enumerate() {
        let gwn = winding_number_point(point, vertices, indices);
        assert_near(
            gwn,
            0.0,
            1e-6,
            &format!("{context}: GWN внешней точки #{idx} ({point})"),
        )?;
    }
    Ok(())
}

/// Проверяет, что каталог кэша пуст (или ещё не создавался) после завершения вызова `IfcConvertFallback`.
fn assert_dir_empty(dir: &Path, context: &str) -> TestResult {
    if !dir.exists() {
        return Ok(());
    }
    let mut leftover = Vec::new();
    for entry in fs::read_dir(dir)? {
        leftover.push(entry?.file_name());
    }
    if !leftover.is_empty() {
        return Err(format!(
            "{context}: каталог {} должен быть пуст, обнаружены остатки: {leftover:?}",
            dir.display()
        )
        .into());
    }
    Ok(())
}

/// `RAII`-обёртка уникального временного каталога для файловых тестов `IfcConvertFallback`.
struct TempTestDir {
    /// Абсолютный путь к временному каталогу теста.
    path: PathBuf,
}

impl TempTestDir {
    /// Создаёт новый уникальный каталог в `std::env::temp_dir()` (`PID` + счётчик).
    fn new(label: &str) -> Result<Self, std::io::Error> {
        Self::new_in(&std::env::temp_dir(), label)
    }

    /// Создаёт новый уникальный каталог внутри указанной базовой директории `base_dir`.
    fn new_in(base_dir: &Path, label: &str) -> Result<Self, std::io::Error> {
        let pid = std::process::id();
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir_name = format!("normacore_geo_tier_c_{pid}_{seq}_{label}");
        let path = base_dir.join(dir_name);
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    /// Возвращает путь к временному каталогу.
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// `RAII`-обёртка уникального временного каталога, заданного относительным путём
/// внутри `current_dir()/target/...`, с гарантированной уборкой после завершения теста.
struct RelativeTempDir {
    /// Относительный путь от `current_dir()` до временного каталога теста.
    rel_path: PathBuf,
    /// Абсолютный путь к временному каталогу теста для надёжной очистки в `Drop`.
    abs_path: PathBuf,
    /// Родительский каталог `target`, удаляемый в `Drop` только если он остался пустым.
    parent_dir: PathBuf,
}

impl RelativeTempDir {
    /// Формирует уникальный относительный путь `target/tmp_tier_c_rel_<pid>_<seq>_<label>`
    /// без создания каталога на диске (каталог создаётся тестируемым кодом).
    fn new(label: &str) -> Result<Self, std::io::Error> {
        let pid = std::process::id();
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir_name = format!("tmp_tier_c_rel_{pid}_{seq}_{label}");
        let cwd = std::env::current_dir()?;
        let rel_path = PathBuf::from("target").join(dir_name);
        let abs_path = cwd.join(&rel_path);
        let parent_dir = cwd.join("target");
        Ok(Self {
            rel_path,
            abs_path,
            parent_dir,
        })
    }

    /// Возвращает относительный путь к временному каталогу теста.
    fn rel_path(&self) -> &Path {
        &self.rel_path
    }

    /// Возвращает абсолютный путь к временному каталогу теста.
    fn abs_path(&self) -> &Path {
        &self.abs_path
    }
}

impl Drop for RelativeTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.abs_path);
        // `remove_dir` удалит родительский `target` только если он пуст (безопасно для кэша сборки).
        let _ = fs::remove_dir(&self.parent_dir);
    }
}

/// Режим поведения кроссплатформенного stub-скрипта, имитирующего внешний `IfcConvert`.
enum StubMode {
    /// Проверяет наличие входного `.ifc`, записывает аргументы CLI в `log_path` и копирует `fixture_obj_path` в выход.
    Success {
        /// Путь к файлу, куда stub сохраняет переданные аргументы командной строки.
        log_path: PathBuf,
        /// Путь к эталонному `.obj`, копируемому на место выходного файла `%2`/`$2`.
        fixture_obj_path: PathBuf,
    },
    /// Как `Success`, но дополнительно сохраняет в `env_log_path` состояние запрещённой
    /// переменной `blocked_env_key` и `PATH` внутри дочернего процесса.
    SuccessAndInspectEnv {
        /// Путь к файлу, куда stub сохраняет переданные аргументы командной строки.
        log_path: PathBuf,
        /// Путь к файлу, куда stub сохраняет статус переменных окружения.
        env_log_path: PathBuf,
        /// Имя не-whitelist переменной окружения, которая обязана быть пуста (`env_clear`).
        blocked_env_key: String,
        /// Путь к эталонному `.obj`, копируемому на место выходного файла `%2`/`$2`.
        fixture_obj_path: PathBuf,
    },
    /// Как `Success`, но дополнительно сохраняет в `temp_log_path` текущий рабочий каталог
    /// (`CD`/`pwd`) и переменные временного каталога (`TEMP`/`TMP` на Windows, `TMPDIR` на Unix).
    SuccessAndInspectTempEnv {
        /// Путь к файлу, куда stub сохраняет рабочий каталог и переменные временного каталога.
        temp_log_path: PathBuf,
        /// Путь к эталонному `.obj`, копируемому на место выходного файла `%2`/`$2`.
        fixture_obj_path: PathBuf,
    },
    /// Завершается с заданным ненулевым кодом возврата.
    FailExit(u8),
    /// Бесконечно зависает (без дочерних процессов на Windows / `exec sleep 5` на Unix)
    /// для проверки срабатывания таймаута, убийства процесса и немедленной очистки каталога.
    Timeout,
    /// Создаёт каталог вместо обычного файла по пути выходного `.obj` (`symlink_metadata().is_file()`).
    DirectoryAsOut,
    /// Копирует заранее подготовленный файл размером `> MAX_OBJ_BYTES` в выходной `.obj` и зависает,
    /// проверяя раннее убийство процесса в `wait_child` до истечения таймаута.
    OversizedAndHang {
        /// Путь к заранее созданному файлу-источнику размером `> MAX_OBJ_BYTES`.
        big_file_path: PathBuf,
    },
    /// Создаёт подкаталог `sub` внутри `work_dir`, копирует туда две копии файла размером
    /// `> MAX_OBJ_BYTES` (`sub/a.tmp` и `sub/b.tmp`, суммарно `> 2 * MAX_OBJ_BYTES`) и зависает,
    /// проверяя раннее убийство процесса по рекурсивному лимиту `work_dir_bytes`.
    OversizedSubdirAndHang {
        /// Путь к заранее созданному файлу-источнику размером `> MAX_OBJ_BYTES`.
        big_file_path: PathBuf,
    },
}

/// Преобразует путь в безопасную строку для вставки внутрь двойных кавычек Windows `.cmd`.
///
/// Если `path` находится непосредственно в каталоге `script_dir`, подставляет `%~dp0<имя_файла>`:
/// содержимое `.cmd`-скрипта становится детерминированным (без уникального `<pid>_<seq>` в теле),
/// что исключает лавину синхронных сканов новых скриптов в Windows Defender при параллельном запуске.
#[cfg(windows)]
fn format_cmd_path(script_dir: &Path, path: &Path) -> Result<String, Box<dyn Error>> {
    if path.parent() == Some(script_dir)
        && let Some(file_name) = path.file_name().and_then(|name| name.to_str())
    {
        return Ok(format!("%~dp0{}", file_name.replace('%', "%%")));
    }
    let raw = path
        .to_str()
        .ok_or("путь stub-скрипта содержит невалидный UTF-8")?;
    Ok(raw.replace('%', "%%"))
}

/// Создаёт исполняемый Windows `.cmd`-скрипт для заданного режима `StubMode`.
#[cfg(windows)]
fn create_stub_script(dir: &Path, name: &str, mode: &StubMode) -> Result<PathBuf, Box<dyn Error>> {
    let script_path = dir.join(format!("{name}.cmd"));
    let lines: Vec<String> = match mode {
        StubMode::Success {
            log_path,
            fixture_obj_path,
        } => {
            let log = format_cmd_path(dir, log_path)?;
            let fixture = format_cmd_path(dir, fixture_obj_path)?;
            vec![
                "@echo off".to_string(),
                "if not exist \"%~1\" exit /b 99".to_string(),
                format!("set \"_NC_LOG={log}\""),
                "> \"%_NC_LOG%\" echo.%~1".to_string(),
                ">> \"%_NC_LOG%\" echo.%~2".to_string(),
                ">> \"%_NC_LOG%\" echo.%~3".to_string(),
                ">> \"%_NC_LOG%\" echo.%~4".to_string(),
                ">> \"%_NC_LOG%\" echo.%~5".to_string(),
                ">> \"%_NC_LOG%\" echo.%~6".to_string(),
                ">> \"%_NC_LOG%\" echo.%~7".to_string(),
                ">> \"%_NC_LOG%\" echo.%~8".to_string(),
                ">> \"%_NC_LOG%\" echo.%~9".to_string(),
                format!("copy /y \"{fixture}\" \"%~2\" >nul"),
                "shift /1".to_string(),
                ":extra_args".to_string(),
                "if \"%~9\"==\"\" goto extra_done".to_string(),
                ">> \"%_NC_LOG%\" echo.%~9".to_string(),
                "shift /1".to_string(),
                "goto extra_args".to_string(),
                ":extra_done".to_string(),
                "exit /b 0".to_string(),
            ]
        }
        StubMode::SuccessAndInspectEnv {
            log_path,
            env_log_path,
            blocked_env_key,
            fixture_obj_path,
        } => {
            let log = format_cmd_path(dir, log_path)?;
            let env_log = format_cmd_path(dir, env_log_path)?;
            let fixture = format_cmd_path(dir, fixture_obj_path)?;
            vec![
                "@echo off".to_string(),
                "if not exist \"%~1\" exit /b 99".to_string(),
                format!("set \"_NC_LOG={log}\""),
                format!("set \"_NC_ENV={env_log}\""),
                "> \"%_NC_LOG%\" echo.%~1".to_string(),
                ">> \"%_NC_LOG%\" echo.%~2".to_string(),
                ">> \"%_NC_LOG%\" echo.%~3".to_string(),
                ">> \"%_NC_LOG%\" echo.%~4".to_string(),
                ">> \"%_NC_LOG%\" echo.%~5".to_string(),
                ">> \"%_NC_LOG%\" echo.%~6".to_string(),
                ">> \"%_NC_LOG%\" echo.%~7".to_string(),
                ">> \"%_NC_LOG%\" echo.%~8".to_string(),
                ">> \"%_NC_LOG%\" echo.%~9".to_string(),
                format!("copy /y \"{fixture}\" \"%~2\" >nul"),
                "shift /1".to_string(),
                ":extra_args".to_string(),
                "if \"%~9\"==\"\" goto extra_done".to_string(),
                ">> \"%_NC_LOG%\" echo.%~9".to_string(),
                "shift /1".to_string(),
                "goto extra_args".to_string(),
                ":extra_done".to_string(),
                "set \"_NC_BLK=0\"".to_string(),
                format!("if defined {blocked_env_key} set \"_NC_BLK=1\""),
                "set \"_NC_PATH=0\"".to_string(),
                "if defined PATH set \"_NC_PATH=1\"".to_string(),
                "> \"%_NC_ENV%\" echo.BLOCKED_SET=%_NC_BLK%".to_string(),
                ">> \"%_NC_ENV%\" echo.PATH_SET=%_NC_PATH%".to_string(),
                "exit /b 0".to_string(),
            ]
        }
        StubMode::SuccessAndInspectTempEnv {
            temp_log_path,
            fixture_obj_path,
        } => {
            let temp_log = format_cmd_path(dir, temp_log_path)?;
            let fixture = format_cmd_path(dir, fixture_obj_path)?;
            vec![
                "@echo off".to_string(),
                "if not exist \"%~1\" exit /b 99".to_string(),
                format!("> \"{temp_log}\" echo.CWD=%CD%"),
                format!(">> \"{temp_log}\" echo.TEMP=%TEMP%"),
                format!(">> \"{temp_log}\" echo.TMP=%TMP%"),
                format!("copy /y \"{fixture}\" \"%~2\" >nul"),
                "exit /b 0".to_string(),
            ]
        }
        StubMode::FailExit(code) => vec!["@echo off".to_string(), format!("exit /b {code}")],
        // Чистый бесконечный цикл внутри самого `cmd.exe` без дочерних процессов (иначе осиротевший
        // потомок вроде `ping.exe` удерживает handle `current_dir` и мешает `TempWorkDir::drop`).
        StubMode::Timeout => vec![
            "@echo off".to_string(),
            ":spin".to_string(),
            "goto spin".to_string(),
        ],
        StubMode::DirectoryAsOut => vec![
            "@echo off".to_string(),
            "mkdir \"%~2\"".to_string(),
            "exit /b 0".to_string(),
        ],
        // Копируем встроенной командой `cmd.exe` и уходим в бесконечный цикл без дочерних процессов,
        // чтобы при убийстве процесса не возникала гонка удержания `current_dir` осиротевшим потомком.
        StubMode::OversizedAndHang { big_file_path } => {
            let big = format_cmd_path(dir, big_file_path)?;
            vec![
                "@echo off".to_string(),
                format!("copy /y \"{big}\" \"%~2\" >nul"),
                ":spin".to_string(),
                "goto spin".to_string(),
            ]
        }
        // Создаём подкаталог `sub`, копируем туда две копии файла `> MAX_OBJ_BYTES` встроенной
        // командой `cmd.exe` (суммарно `> 2 * MAX_OBJ_BYTES`) и уходим в бесконечный цикл без
        // дочерних процессов, проверяя раннее убийство по лимиту подкаталогов `work_dir_bytes`.
        StubMode::OversizedSubdirAndHang { big_file_path } => {
            let big = format_cmd_path(dir, big_file_path)?;
            vec![
                "@echo off".to_string(),
                "mkdir sub".to_string(),
                format!("copy /y \"{big}\" \"sub\\a.tmp\" >nul"),
                format!("copy /y \"{big}\" \"sub\\b.tmp\" >nul"),
                ":spin".to_string(),
                "goto spin".to_string(),
            ]
        }
    };
    let body = format!("{}\r\n", lines.join("\r\n"));
    let _write_guard = STUB_EXEC_GATE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    fs::write(&script_path, body)?;
    Ok(script_path)
}

/// Экранирует путь для вставки в одинарные кавычки POSIX `sh`.
#[cfg(unix)]
fn format_sh_single_quoted(path: &Path) -> Result<String, Box<dyn Error>> {
    let raw = path
        .to_str()
        .ok_or("путь stub-скрипта содержит невалидный UTF-8")?;
    Ok(raw.replace('\'', "'\\''"))
}

/// Создаёт исполняемый POSIX `#!/bin/sh`-скрипт (`0o755`) для заданного режима `StubMode`.
#[cfg(unix)]
fn create_stub_script(dir: &Path, name: &str, mode: &StubMode) -> Result<PathBuf, Box<dyn Error>> {
    use std::os::unix::fs::PermissionsExt;

    let script_path = dir.join(format!("{name}.sh"));
    let body = match mode {
        StubMode::Success {
            log_path,
            fixture_obj_path,
        } => {
            let log = format_sh_single_quoted(log_path)?;
            let fixture = format_sh_single_quoted(fixture_obj_path)?;
            format!(
                "#!/bin/sh\n[ -f \"$1\" ] || exit 99\nprintf '%s\\n' \"$@\" > '{log}'\ncp '{fixture}' \"$2\"\nexit 0\n"
            )
        }
        StubMode::SuccessAndInspectEnv {
            log_path,
            env_log_path,
            blocked_env_key,
            fixture_obj_path,
        } => {
            let log = format_sh_single_quoted(log_path)?;
            let env_log = format_sh_single_quoted(env_log_path)?;
            let fixture = format_sh_single_quoted(fixture_obj_path)?;
            format!(
                "#!/bin/sh\n[ -f \"$1\" ] || exit 99\nprintf '%s\\n' \"$@\" > '{log}'\nif [ -n \"${{{blocked_env_key}:-}}\" ]; then\n  printf 'BLOCKED_SET=1\\n' > '{env_log}'\nelse\n  printf 'BLOCKED_SET=0\\n' > '{env_log}'\nfi\nif [ -n \"${{PATH:-}}\" ]; then\n  printf 'PATH_SET=1\\n' >> '{env_log}'\nelse\n  printf 'PATH_SET=0\\n' >> '{env_log}'\nfi\ncp '{fixture}' \"$2\"\nexit 0\n"
            )
        }
        StubMode::SuccessAndInspectTempEnv {
            temp_log_path,
            fixture_obj_path,
        } => {
            let temp_log = format_sh_single_quoted(temp_log_path)?;
            let fixture = format_sh_single_quoted(fixture_obj_path)?;
            format!(
                "#!/bin/sh\n[ -f \"$1\" ] || exit 99\nprintf 'CWD=%s\\nTMPDIR=%s\\n' \"$(pwd)\" \"${{TMPDIR:-}}\" > '{temp_log}'\ncp '{fixture}' \"$2\"\nexit 0\n"
            )
        }
        StubMode::FailExit(code) => format!("#!/bin/sh\nexit {code}\n"),
        StubMode::Timeout => "#!/bin/sh\nexec sleep 5\n".to_string(),
        StubMode::DirectoryAsOut => "#!/bin/sh\nmkdir -p \"$2\"\nexit 0\n".to_string(),
        StubMode::OversizedAndHang { big_file_path } => {
            let big = format_sh_single_quoted(big_file_path)?;
            format!("#!/bin/sh\ncp '{big}' \"$2\"\nexec sleep 30\n")
        }
        StubMode::OversizedSubdirAndHang { big_file_path } => {
            let big = format_sh_single_quoted(big_file_path)?;
            format!(
                "#!/bin/sh\nmkdir -p sub\ncp '{big}' sub/a.tmp\ncp '{big}' sub/b.tmp\nexec sleep 30\n"
            )
        }
    };
    let _write_guard = STUB_EXEC_GATE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    fs::write(&script_path, body)?;
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))?;
    Ok(script_path)
}

/// Захваченный запрос `BrepRefineRequest` для проверки точной маршрутизации в `MockBrepFallback`.
#[derive(Debug, Clone)]
struct CapturedBrepRequest {
    /// Захваченный `STEP` `#id`.
    step_id: u32,
    /// Захваченный `RTC`-сдвиг федерации.
    model_offset_rtc: DVec3,
    /// Захваченное целевое линейное отклонение хорды в метрах.
    linear_deflection_m: f64,
    /// Захваченные байты минимального `STEP`-подграфа.
    minimal_ifc_bytes: Vec<u8>,
}

/// Тестовая заглушка `ExternalBrepFallback`, записывающая входящий запрос и возвращающая эталонный `RefinedPart`.
struct MockBrepFallback {
    /// Последний полученный запрос (или `None`, если fallback не вызывался).
    captured: Mutex<Option<CapturedBrepRequest>>,
    /// Эталонный `RefinedPart`, возвращаемый при вызове `refine_to_mesh`.
    response: RefinedPart,
}

impl MockBrepFallback {
    /// Создаёт `MockBrepFallback` с заданным эталонным ответом.
    const fn new(response: RefinedPart) -> Self {
        Self {
            captured: Mutex::new(None),
            response,
        }
    }

    /// Извлекает копию последнего перехваченного запроса (без `unwrap`).
    fn take_captured(&self) -> Result<Option<CapturedBrepRequest>, Box<dyn Error>> {
        let guard = self
            .captured
            .lock()
            .map_err(|_| "отравлен мьютекс MockBrepFallback")?;
        Ok(guard.clone())
    }
}

impl ExternalBrepFallback for MockBrepFallback {
    fn refine_to_mesh(&self, req: &BrepRefineRequest) -> Result<RefinedPart, GeoError> {
        let mut guard = self
            .captured
            .lock()
            .map_err(|_| GeoError::ExternalFallback("отравлен мьютекс MockBrepFallback".into()))?;
        *guard = Some(CapturedBrepRequest {
            step_id: req.step_id,
            model_offset_rtc: req.model_offset_rtc,
            linear_deflection_m: req.linear_deflection_m,
            minimal_ifc_bytes: req.minimal_ifc_bytes.to_vec(),
        });
        Ok(self.response.clone())
    }
}

// =================================================================================================
// 1. refine_analytic_source — CircularExtrusion
// =================================================================================================

/// Проверяет полный замкнутый цилиндр (`R = 0.5 м, H = 3.0 м, target = 0.05 мм`):
/// точность хорды, водонепроницаемость (`GWN`), точное положение боковых вершин,
/// сохранение `SO(3)`-позы и `world_aabb` в госкоординатах `(500_000, 6_000_000, 150)`.
#[test]
fn circular_extrusion_full_cylinder_precision_watertight_and_world_pose() -> TestResult {
    let radius = 0.5;
    let height = 3.0;
    let target = 5e-5;
    let rotation = DQuat::from_euler(EulerRot::XYZ, 0.7, -0.4, 1.2).normalize();
    let world_pose = DPose3::from_parts(STATE_ORIGIN, rotation);
    let source = AnalyticRefineSource::CircularExtrusion {
        radius_m: radius,
        height_m: height,
        start_angle: 0.0,
        sweep_angle: TAU,
        world_pose,
    };

    let part = refine_analytic_source(&source, target, None)?;
    ensure(
        part.mesh.chord_error_m() > 0.0 && part.mesh.chord_error_m() <= target,
        format!(
            "фактическая ошибка хорды {} должна лежать в (0, {target}]",
            part.mesh.chord_error_m()
        ),
    )?;
    assert_pose_near(part.world_pose, world_pose, 1e-12, "world_pose цилиндра")?;

    // Проверяем водонепроницаемость `GWN` внутри и снаружи локального цилиндра.
    assert_watertight_gwn(
        &part.mesh,
        &[
            DVec3::new(0.0, 0.0, 1.5),
            DVec3::new(0.25, -0.2, 0.5),
            DVec3::new(-0.3, 0.25, 2.5),
        ],
        &[
            DVec3::new(0.6, 0.0, 1.5),
            DVec3::new(0.0, 0.0, -0.1),
            DVec3::new(0.0, 0.0, 3.1),
            DVec3::new(-0.55, 0.55, 1.5),
        ],
        "полный цилиндр",
    )?;

    // Все боковые вершины лежат строго на окружности `R = 0.5 ± 1e-12`, ровно 2 центра на оси, `z ∈ [0, 3]`.
    let mut axis_count = 0_usize;
    let mut rim_count = 0_usize;
    for &vert in part.mesh.vertices() {
        let z_coord = vert.z;
        ensure(
            z_coord >= -1e-12 && z_coord <= height + 1e-12,
            format!("координата z={z_coord} вне [0.0, {height}]"),
        )?;
        let radial = vert.x.hypot(vert.y);
        if radial <= 1e-12 {
            axis_count = axis_count.saturating_add(1);
        } else {
            assert_near(radial, radius, 1e-12, "радиус боковой вершины цилиндра")?;
            rim_count = rim_count.saturating_add(1);
        }
    }
    let expected_rim = part
        .mesh
        .vertices()
        .len()
        .checked_sub(2)
        .ok_or("в цилиндре меньше 2 вершин")?;
    assert_eq_val(&axis_count, &2_usize, "число осевых центров крышек")?;
    assert_eq_val(
        &rim_count,
        &expected_rim,
        "число боковых вершин на окружности",
    )?;

    // Проверяем сохранение `world_aabb` под `SO(3)` и госкоординатами `STATE_ORIGIN`.
    let world_aabb = part.mesh.world_aabb(&part.world_pose)?;
    let transformed: Vec<DVec3> = part
        .mesh
        .vertices()
        .iter()
        .map(|&pt| world_pose.transform_point(pt))
        .collect();
    let expected_aabb = Aabb3::from_points(&transformed)?;
    assert_vec_near(
        world_aabb.min(),
        expected_aabb.min(),
        1e-12,
        "world_aabb.min",
    )?;
    assert_vec_near(
        world_aabb.max(),
        expected_aabb.max(),
        1e-12,
        "world_aabb.max",
    )?;
    let expected_center = world_pose.transform_point(DVec3::new(0.0, 0.0, height * 0.5));
    assert_vec_near(
        world_aabb.center(),
        expected_center,
        1e-3,
        "центр world_aabb цилиндра в госкоординатах",
    )
}

/// Проверяет полный цилиндр с отрицательным обходом (`sweep = -TAU`) и ненулевым начальным углом.
#[test]
fn circular_extrusion_full_cylinder_negative_sweep_and_nonzero_start() -> TestResult {
    let source = AnalyticRefineSource::CircularExtrusion {
        radius_m: 0.4,
        height_m: 2.0,
        start_angle: 1.23,
        sweep_angle: -TAU,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, 0.0005, None)?;
    ensure(
        part.mesh.chord_error_m() <= 0.0005,
        "ошибка хорды полного цилиндра с -TAU превышает target",
    )?;
    // Полный цилиндр не имеет торцевых стенок сектора: `tris == 4 * n_seg`, `verts == 2 * n_seg + 2`.
    let rim_verts = part
        .mesh
        .vertices()
        .len()
        .checked_sub(2)
        .ok_or("в цилиндре меньше 2 вершин")?;
    let n_seg = rim_verts / 2;
    assert_eq_val(
        &part.mesh.indices().len(),
        &(n_seg * 4),
        "число треугольников замкнутого цилиндра без торцевых стенок",
    )?;
    assert_watertight_gwn(
        &part.mesh,
        &[DVec3::new(0.0, 0.0, 1.0), DVec3::new(-0.2, 0.15, 0.4)],
        &[DVec3::new(0.5, 0.0, 1.0), DVec3::new(0.0, 0.0, 2.2)],
        "полный цилиндр с sweep = -TAU",
    )
}

/// Проверяет круговой сектор (`sweep = +PI / 2`): замкнутость (`GWN = +1` внутри, `0` в пустых квадрантах),
/// строго внешние нормали всех треугольников и корректный знаковый объём.
#[test]
fn circular_extrusion_quarter_sector_positive_sweep_watertight_and_outward_normals() -> TestResult {
    let radius = 0.6;
    let height = 2.5;
    let target = 0.0002;
    let source = AnalyticRefineSource::CircularExtrusion {
        radius_m: radius,
        height_m: height,
        start_angle: 0.0,
        sweep_angle: FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    ensure(
        part.mesh.chord_error_m() <= target,
        "ошибка хорды положительного сектора превышает target",
    )?;

    let inner_pt = DVec3::new(0.25, 0.25, 1.25);
    assert_watertight_gwn(
        &part.mesh,
        &[inner_pt, DVec3::new(0.45, 0.15, 0.3)],
        &[
            DVec3::new(-0.25, 0.25, 1.25),
            DVec3::new(-0.25, -0.25, 1.25),
            DVec3::new(0.25, -0.25, 1.25),
            DVec3::new(0.25, 0.25, -0.2),
            DVec3::new(0.25, 0.25, 2.7),
        ],
        "круговой сектор +PI/2",
    )?;
    assert_convex_outward_normals(
        part.mesh.vertices(),
        part.mesh.indices(),
        inner_pt,
        "внешние нормали сектора +PI/2",
    )?;

    let expected_vol = 0.25 * PI * radius * radius * height;
    let actual_vol = mesh_signed_volume(part.mesh.vertices(), part.mesh.indices())?;
    assert_near(
        actual_vol,
        expected_vol,
        0.005,
        "знаковый объём сектора +PI/2",
    )
}

/// Проверяет круговой сектор с отрицательным размахом (`sweep = -PI / 2`, 4-й квадрант):
/// водонепроницаемость (`GWN`), внешнюю ориентацию всех нормалей и положительный объём.
#[test]
fn circular_extrusion_quarter_sector_negative_sweep_watertight_and_outward_normals() -> TestResult {
    let radius = 0.6;
    let height = 2.5;
    let target = 0.0002;
    let source = AnalyticRefineSource::CircularExtrusion {
        radius_m: radius,
        height_m: height,
        start_angle: 0.0,
        sweep_angle: -FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    ensure(
        part.mesh.chord_error_m() <= target,
        "ошибка хорды отрицательного сектора превышает target",
    )?;

    let inner_pt = DVec3::new(0.25, -0.25, 1.25);
    assert_watertight_gwn(
        &part.mesh,
        &[inner_pt, DVec3::new(0.45, -0.15, 2.1)],
        &[
            DVec3::new(0.25, 0.25, 1.25),
            DVec3::new(-0.25, 0.25, 1.25),
            DVec3::new(-0.25, -0.25, 1.25),
            DVec3::new(0.25, -0.25, -0.2),
            DVec3::new(0.25, -0.25, 2.7),
        ],
        "круговой сектор -PI/2",
    )?;
    assert_convex_outward_normals(
        part.mesh.vertices(),
        part.mesh.indices(),
        inner_pt,
        "внешние нормали сектора -PI/2",
    )?;

    let expected_vol = 0.25 * PI * radius * radius * height;
    let actual_vol = mesh_signed_volume(part.mesh.vertices(), part.mesh.indices())?;
    assert_near(
        actual_vol,
        expected_vol,
        0.005,
        "знаковый объём сектора -PI/2",
    )
}

/// Проверяет честный `Fail-Closed` кламп `MAX_REFINE_SEGMENTS = 1_024` на гигантском радиусе:
/// `R = 100.0 м, target = 1e-9 м` ограничивает сегменты до `1_024` и записывает фактическую ошибку хорды.
#[test]
fn circular_extrusion_fail_closed_clamp_at_max_refine_segments() -> TestResult {
    let radius = 100.0;
    let target = 1e-9;
    let source = AnalyticRefineSource::CircularExtrusion {
        radius_m: radius,
        height_m: 10.0,
        start_angle: 0.0,
        sweep_angle: TAU,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    let rim_verts = part
        .mesh
        .vertices()
        .len()
        .checked_sub(2)
        .ok_or("в цилиндре меньше 2 вершин")?;
    let n_seg = rim_verts / 2;
    ensure(
        n_seg <= MAX_REFINE_SEGMENTS,
        format!("число сегментов {n_seg} превысило MAX_REFINE_SEGMENTS ({MAX_REFINE_SEGMENTS})"),
    )?;
    assert_eq_val(&n_seg, &MAX_REFINE_SEGMENTS, "число сегментов на клампе")?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &(MAX_REFINE_SEGMENTS * 4),
        "число треугольников при MAX_REFINE_SEGMENTS",
    )?;

    let max_seg_u32 = u32::try_from(MAX_REFINE_SEGMENTS)?;
    let expected_err = analytic_chord_error(radius, TAU, max_seg_u32);
    ensure(
        part.mesh.chord_error_m() > target,
        "фактическая ошибка хорды на клампе обязана честно превышать недостижимый target",
    )?;
    assert_near(
        part.mesh.chord_error_m(),
        expected_err,
        1e-9,
        "фактическая ошибка хорды при клампе MAX_REFINE_SEGMENTS",
    )
}

/// Проверяет отказ `CircularExtrusion` при некорректных `target`, `radius_m` и `height_m`.
#[test]
fn circular_extrusion_rejects_invalid_target_and_dimensions() -> TestResult {
    let valid = AnalyticRefineSource::CircularExtrusion {
        radius_m: 0.5,
        height_m: 2.0,
        start_angle: 0.0,
        sweep_angle: TAU,
        world_pose: DPose3::IDENTITY,
    };
    for bad_target in [0.0, -1e-4, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_invalid_geometry(
            refine_analytic_source(&valid, bad_target, None),
            &format!("target={bad_target}"),
        )?;
    }

    for bad_radius in [0.0, -0.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let src = AnalyticRefineSource::CircularExtrusion {
            radius_m: bad_radius,
            height_m: 2.0,
            start_angle: 0.0,
            sweep_angle: TAU,
            world_pose: DPose3::IDENTITY,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("radius={bad_radius}"),
        )?;
    }

    for bad_height in [0.0, -2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let src = AnalyticRefineSource::CircularExtrusion {
            radius_m: 0.5,
            height_m: bad_height,
            start_angle: 0.0,
            sweep_angle: TAU,
            world_pose: DPose3::IDENTITY,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("height={bad_height}"),
        )?;
    }
    Ok(())
}

/// Проверяет отказ `CircularExtrusion` при невалидных углах дуги и некорректной позе `world_pose`.
#[test]
fn circular_extrusion_rejects_invalid_arc_angles_and_pose() -> TestResult {
    let bad_arcs = [
        (0.0, 0.0),
        (0.0, 1e-10),
        (0.0, -1e-10),
        (0.0, TAU + 0.1),
        (0.0, -(TAU + 0.1)),
        (f64::NAN, FRAC_PI_2),
        (f64::INFINITY, FRAC_PI_2),
        (0.0, f64::NAN),
        (0.0, f64::NEG_INFINITY),
    ];
    for (start_angle, sweep_angle) in bad_arcs {
        let src = AnalyticRefineSource::CircularExtrusion {
            radius_m: 0.5,
            height_m: 2.0,
            start_angle,
            sweep_angle,
            world_pose: DPose3::IDENTITY,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("arc=({start_angle}, {sweep_angle})"),
        )?;
    }

    let bad_poses = [
        DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(1.0, 2.0, 3.0, 4.0)),
        DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0)),
        DPose3::from_parts(DVec3::new(f64::NAN, 0.0, 0.0), DQuat::IDENTITY),
        DPose3::from_parts(DVec3::new(0.0, f64::INFINITY, 0.0), DQuat::IDENTITY),
    ];
    for (idx, bad_pose) in bad_poses.into_iter().enumerate() {
        let src = AnalyticRefineSource::CircularExtrusion {
            radius_m: 0.5,
            height_m: 2.0,
            start_angle: 0.0,
            sweep_angle: TAU,
            world_pose: bad_pose,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("bad_pose #{idx}"),
        )?;
    }
    Ok(())
}

// =================================================================================================
// 2. refine_analytic_source — SweptArc
// =================================================================================================

/// Проверяет 90°-отвод (`R = 0.5, r = 0.05, sweep = +PI / 2, target = 0.0002`):
/// замкнутость (`GWN = +1` на оси дуги под `+45°`, `0` в центре и снаружи) и положительный объём.
#[test]
fn swept_arc_90_deg_elbow_positive_sweep_watertight() -> TestResult {
    let directrix = 0.5;
    let tube = 0.05;
    let target = 0.0002;
    let source = AnalyticRefineSource::SweptArc {
        directrix_radius_m: directrix,
        tube_radius_m: tube,
        start_angle: 0.0,
        sweep_angle: FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    ensure(
        part.mesh.chord_error_m() > 0.0 && part.mesh.chord_error_m() <= target,
        format!(
            "ошибка хорды SweptArc +PI/2 ({}) вне (0, {target}]",
            part.mesh.chord_error_m()
        ),
    )?;

    let axis_point = |angle: f64| DVec3::new(directrix * angle.cos(), directrix * angle.sin(), 0.0);
    assert_watertight_gwn(
        &part.mesh,
        &[axis_point(FRAC_PI_4), axis_point(0.35), axis_point(1.2)],
        &[
            DVec3::ZERO,
            axis_point(-FRAC_PI_4),
            DVec3::new(directrix, -0.1, 0.0),
            DVec3::new(-0.1, directrix, 0.0),
            DVec3::new(
                directrix * FRAC_PI_4.cos(),
                directrix * FRAC_PI_4.sin(),
                0.15,
            ),
        ],
        "90°-отвод SweptArc +PI/2",
    )?;

    let expected_vol = FRAC_PI_2 * directrix * PI * tube * tube;
    let actual_vol = mesh_signed_volume(part.mesh.vertices(), part.mesh.indices())?;
    assert_near(
        actual_vol,
        expected_vol,
        expected_vol * 0.02,
        "знаковый объём 90°-отвода +PI/2",
    )
}

/// Проверяет 90°-отвод с отрицательным обходом (`R = 0.5, r = 0.05, sweep = -PI / 2, target = 0.0002`):
/// замкнутость (`GWN = +1` под `-45°`, `0` в центре и в остальных квадрантах) и внешнюю ориентацию.
#[test]
fn swept_arc_90_deg_elbow_negative_sweep_watertight() -> TestResult {
    let directrix = 0.5;
    let tube = 0.05;
    let target = 0.0002;
    let source = AnalyticRefineSource::SweptArc {
        directrix_radius_m: directrix,
        tube_radius_m: tube,
        start_angle: 0.0,
        sweep_angle: -FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    ensure(
        part.mesh.chord_error_m() <= target,
        "ошибка хорды SweptArc -PI/2 превышает target",
    )?;

    let axis_point = |angle: f64| DVec3::new(directrix * angle.cos(), directrix * angle.sin(), 0.0);
    assert_watertight_gwn(
        &part.mesh,
        &[axis_point(-FRAC_PI_4), axis_point(-0.35), axis_point(-1.2)],
        &[
            DVec3::ZERO,
            axis_point(FRAC_PI_4),
            DVec3::new(directrix, 0.1, 0.0),
            DVec3::new(-0.1, -directrix, 0.0),
            DVec3::new(
                directrix * (-FRAC_PI_4).cos(),
                directrix * (-FRAC_PI_4).sin(),
                -0.15,
            ),
        ],
        "90°-отвод SweptArc -PI/2",
    )?;

    let expected_vol = FRAC_PI_2 * directrix * PI * tube * tube;
    let actual_vol = mesh_signed_volume(part.mesh.vertices(), part.mesh.indices())?;
    assert_near(
        actual_vol,
        expected_vol,
        expected_vol * 0.02,
        "знаковый объём 90°-отвода -PI/2",
    )
}

/// Проверяет полный замкнутый тор (`sweep = TAU`, без торцевых крышек):
/// `GWN = +1` во всех 4 квадрантах на оси тора, `GWN = 0` в центральном отверстии `(0, 0, 0)` и снаружи,
/// а также сохранение `world_pose` в госкоординатах с поворотом `SO(3)`.
#[test]
fn swept_arc_full_torus_closed_without_end_caps() -> TestResult {
    let directrix = 0.5;
    let tube = 0.05;
    let target = 0.0005;
    let rotation = DQuat::from_euler(EulerRot::YXZ, 0.5, -0.8, 0.3).normalize();
    let world_pose = DPose3::from_parts(STATE_ORIGIN, rotation);
    let source = AnalyticRefineSource::SweptArc {
        directrix_radius_m: directrix,
        tube_radius_m: tube,
        start_angle: 0.0,
        sweep_angle: TAU,
        world_pose,
    };

    let part = refine_analytic_source(&source, target, None)?;
    ensure(
        part.mesh.chord_error_m() <= target,
        "ошибка хорды полного тора превышает target",
    )?;
    assert_pose_near(
        part.world_pose,
        world_pose,
        1e-12,
        "world_pose полного тора",
    )?;
    // У замкнутого тора без торцевых крышек `tris == 2 * verts`.
    assert_eq_val(
        &part.mesh.indices().len(),
        &(part.mesh.vertices().len() * 2),
        "соотношение треугольников и вершин замкнутого тора без крышек",
    )?;

    let axis_point = |angle: f64| DVec3::new(directrix * angle.cos(), directrix * angle.sin(), 0.0);
    assert_watertight_gwn(
        &part.mesh,
        &[
            axis_point(FRAC_PI_4),
            axis_point(3.0 * FRAC_PI_4),
            axis_point(5.0 * FRAC_PI_4),
            axis_point(7.0 * FRAC_PI_4),
        ],
        &[
            DVec3::ZERO,
            DVec3::new(1.0, 0.0, 0.0),
            DVec3::new(-1.0, 0.0, 0.0),
            DVec3::new(directrix, 0.0, 0.2),
            DVec3::new(-directrix, 0.0, -0.2),
        ],
        "полный замкнутый тор",
    )?;

    let expected_vol = 2.0 * PI * PI * directrix * tube * tube;
    let actual_vol = mesh_signed_volume(part.mesh.vertices(), part.mesh.indices())?;
    assert_near(
        actual_vol,
        expected_vol,
        expected_vol * 0.03,
        "знаковый объём полного тора",
    )
}

/// Проверяет защиту от `OOM` на сжатии сетки полного тора (`n_arc * n_tube <= 131_072`)
/// и честный пересчёт фактической `chord_error_m()` после сжатия (`R = 50.0, r = 5.0, target = 1e-8`).
#[test]
fn swept_arc_grid_clamp_prevents_oom_and_recomputes_chord_error() -> TestResult {
    let directrix = 50.0;
    let tube = 5.0;
    let outer_radius = directrix + tube;
    let target = 1e-8;
    let source = AnalyticRefineSource::SweptArc {
        directrix_radius_m: directrix,
        tube_radius_m: tube,
        start_angle: 0.0,
        sweep_angle: TAU,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    // Для полного тора число вершин в точности равно `n_arc * n_tube`.
    let cell_count = part.mesh.vertices().len();
    ensure(
        cell_count <= MAX_SWEPT_GRID_CELLS,
        format!("число ячеек сетки {cell_count} превысило {MAX_SWEPT_GRID_CELLS}"),
    )?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &(cell_count * 2),
        "число треугольников сжатого тора",
    )?;

    let max_seg_u32 = u32::try_from(MAX_REFINE_SEGMENTS)?;
    let unclamped_err = analytic_chord_error(outer_radius, TAU, max_seg_u32)
        + analytic_chord_error(tube, TAU, max_seg_u32);
    // При симметричном сжатии `1024 × 1024 -> 362 × 362` (`362^2 = 131_044 <= 131_072`).
    // На внешнем экваторе тора прогибы хорды по направляющей `R + r` и по сечению `r` складываются.
    let expected_clamped_err =
        analytic_chord_error(outer_radius, TAU, 362) + analytic_chord_error(tube, TAU, 362);
    ensure(
        part.mesh.chord_error_m() > target && part.mesh.chord_error_m() > unclamped_err,
        format!(
            "ошибка хорды {} обязана честно превышать и target={target}, и несжатую {unclamped_err}",
            part.mesh.chord_error_m()
        ),
    )?;
    assert_near(
        part.mesh.chord_error_m(),
        expected_clamped_err,
        1e-9,
        "фактическая суммарная ошибка хорды после сжатия сетки SweptArc",
    )
}

/// Проверяет сжатие сетки `OOM`-лимитом для открытой дуги с торцевыми крышками (`sweep = PI / 2`)
/// и честный пересчёт суммарной `chord_error_m() = err_arc + err_tube` после сжатия.
#[test]
fn swept_arc_open_arc_grid_clamp_prevents_oom_and_recomputes_chord_error() -> TestResult {
    let directrix = 50.0;
    let tube = 1.0;
    let outer_radius = directrix + tube;
    let target = 1e-8;
    let source = AnalyticRefineSource::SweptArc {
        directrix_radius_m: directrix,
        tube_radius_m: tube,
        start_angle: 0.0,
        sweep_angle: FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    // Для открытой дуги: `verts = (n_arc + 1) * n_tube + 2`, `tris = 2 * n_arc * n_tube + 2 * n_tube`.
    let max_open_verts = MAX_SWEPT_GRID_CELLS + MAX_REFINE_SEGMENTS + 2;
    ensure(
        part.mesh.vertices().len() <= max_open_verts,
        format!(
            "число вершин открытого SweptArc ({}) превысило верхний предел {max_open_verts}",
            part.mesh.vertices().len()
        ),
    )?;
    // На внешнем экваторе тора прогибы хорды по направляющей `R + r` и по сечению `r` складываются.
    let expected_err =
        analytic_chord_error(outer_radius, FRAC_PI_2, 362) + analytic_chord_error(tube, TAU, 362);
    ensure(
        part.mesh.chord_error_m() > target,
        "ошибка хорды сжатой открытой дуги обязана превышать target",
    )?;
    assert_near(
        part.mesh.chord_error_m(),
        expected_err,
        1e-9,
        "фактическая суммарная ошибка хорды сжатой открытой дуги SweptArc",
    )
}

/// Регрессионный тест: на 90°-отводе без клампа сетки `chord_error_m()` строго укладывается
/// в целевой `target` и в точности равна сумме `err_arc + err_tube`, а не `max(err_arc, err_tube)`.
#[test]
fn swept_arc_unclamped_chord_error_is_sum_and_within_target() -> TestResult {
    let directrix = 0.5;
    let tube = 0.05;
    let outer_radius = directrix + tube;
    let target = 0.0002;
    let source = AnalyticRefineSource::SweptArc {
        directrix_radius_m: directrix,
        tube_radius_m: tube,
        start_angle: 0.0,
        sweep_angle: FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };

    let part = refine_analytic_source(&source, target, None)?;
    // Каждая из двух кривизн подбирается под половину бюджета `0.5 * target`.
    let n_arc = expected_segments_for_chord_error(outer_radius, 0.5 * target, FRAC_PI_2, 8)?;
    let n_tube = expected_segments_for_chord_error(tube, 0.5 * target, TAU, 12)?;
    let n_arc_u = usize::try_from(n_arc)?;
    let n_tube_u = usize::try_from(n_tube)?;
    ensure(
        n_arc_u < MAX_REFINE_SEGMENTS
            && n_tube_u < MAX_REFINE_SEGMENTS
            && n_arc_u.saturating_mul(n_tube_u) <= MAX_SWEPT_GRID_CELLS,
        "тест проверяет режим без клампа сегментов и ячеек сетки",
    )?;
    // Сверяем фактическое число вершин и треугольников с рассчитанной сеткой `(n_arc, n_tube)`.
    let expected_verts = (n_arc_u + 1) * n_tube_u + 2;
    let expected_tris = 2 * (n_arc_u + 1) * n_tube_u;
    assert_eq_val(
        &part.mesh.vertices().len(),
        &expected_verts,
        "число вершин несжатого 90°-отвода",
    )?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &expected_tris,
        "число треугольников несжатого 90°-отвода",
    )?;

    let err_arc = analytic_chord_error(outer_radius, FRAC_PI_2, n_arc);
    let err_tube = analytic_chord_error(tube, TAU, n_tube);
    let err_sum = err_arc + err_tube;
    let err_max = err_arc.max(err_tube);

    ensure(
        part.mesh.chord_error_m() <= target,
        format!(
            "фактическая ошибка хорды {} обязана быть <= target={target}",
            part.mesh.chord_error_m()
        ),
    )?;
    assert_near(
        part.mesh.chord_error_m(),
        err_sum,
        1e-12,
        "суммарная ошибка хорды err_arc + err_tube несжатого 90°-отвода",
    )?;
    ensure(
        part.mesh.chord_error_m() > err_max + 1e-6,
        format!(
            "ошибка хорды {} обязана строго превышать max(err_arc, err_tube)={err_max}",
            part.mesh.chord_error_m()
        ),
    )
}

/// Проверяет отказ `SweptArc` на самопересекающемся торе (`directrix <= tube`), неположительных
/// и неконечных радиусах, а также при переполнении `directrix + tube`.
#[test]
fn swept_arc_rejects_self_intersecting_and_nonpositive_radii() -> TestResult {
    let invalid_pairs = [
        (0.1, 0.1),
        (0.05, 0.1),
        (0.5, 0.0),
        (0.5, -0.05),
        (0.0, 0.05),
        (-0.5, 0.05),
        (f64::NAN, 0.05),
        (0.5, f64::NAN),
        (f64::INFINITY, 0.05),
        (0.5, f64::INFINITY),
        (f64::MAX, f64::MAX * 0.5),
    ];
    for (directrix_radius_m, tube_radius_m) in invalid_pairs {
        let src = AnalyticRefineSource::SweptArc {
            directrix_radius_m,
            tube_radius_m,
            start_angle: 0.0,
            sweep_angle: FRAC_PI_2,
            world_pose: DPose3::IDENTITY,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("SweptArc radii=({directrix_radius_m}, {tube_radius_m})"),
        )?;
    }
    Ok(())
}

/// Проверяет отказ `SweptArc` при невалидных углах, `target` и ненормированной позе `world_pose`.
#[test]
fn swept_arc_rejects_invalid_angles_target_and_pose() -> TestResult {
    let bad_arcs = [
        (0.0, 0.0),
        (0.0, 1e-10),
        (0.0, TAU + 0.1),
        (0.0, -(TAU + 0.1)),
        (f64::NAN, FRAC_PI_2),
        (0.0, f64::INFINITY),
    ];
    for (start_angle, sweep_angle) in bad_arcs {
        let src = AnalyticRefineSource::SweptArc {
            directrix_radius_m: 0.5,
            tube_radius_m: 0.05,
            start_angle,
            sweep_angle,
            world_pose: DPose3::IDENTITY,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("SweptArc arc=({start_angle}, {sweep_angle})"),
        )?;
    }

    let valid_arc = AnalyticRefineSource::SweptArc {
        directrix_radius_m: 0.5,
        tube_radius_m: 0.05,
        start_angle: 0.0,
        sweep_angle: FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    };
    for bad_target in [0.0, -0.01, f64::NAN, f64::INFINITY] {
        assert_invalid_geometry(
            refine_analytic_source(&valid_arc, bad_target, None),
            &format!("SweptArc target={bad_target}"),
        )?;
    }

    let bad_poses = [
        DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0)),
        DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(2.0, 0.0, 0.0, 0.0)),
        DPose3::from_parts(DVec3::new(0.0, 0.0, f64::NAN), DQuat::IDENTITY),
    ];
    for (idx, bad_pose) in bad_poses.into_iter().enumerate() {
        let src = AnalyticRefineSource::SweptArc {
            directrix_radius_m: 0.5,
            tube_radius_m: 0.05,
            start_angle: 0.0,
            sweep_angle: FRAC_PI_2,
            world_pose: bad_pose,
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, None),
            &format!("SweptArc bad_pose #{idx}"),
        )?;
    }
    Ok(())
}

// =================================================================================================
// 3. refine_analytic_source — RawBrepStep
// =================================================================================================

/// Проверяет, что `RawBrepStep` при `brep_fallback = None` возвращает `Err(GeoError::ExternalFallback)`.
#[test]
fn raw_brep_step_without_fallback_returns_external_fallback_error() -> TestResult {
    let source = AnalyticRefineSource::RawBrepStep {
        step_id: 101,
        model_offset_rtc: STATE_ORIGIN,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };
    assert_external_fallback(
        refine_analytic_source(&source, 5e-5, None),
        "RawBrepStep без ExternalBrepFallback",
    )
}

/// Проверяет точную передачу `step_id`, `target_chord_error_m`, `model_offset_rtc`,
/// `minimal_ifc_bytes` и возврат `RefinedPart` при работе с кастомным `MockBrepFallback`.
#[test]
fn raw_brep_step_with_mock_fallback_forwards_request_and_returns_part() -> TestResult {
    let expected_mesh = parse_obj_to_blas_mesh(SAMPLE_CUBE_OBJ.as_bytes(), 5e-5)?;
    let expected_pose = DPose3::from_translation(DVec3::new(1.5, -2.5, 3.0));
    let mock = MockBrepFallback::new(RefinedPart {
        mesh: expected_mesh,
        world_pose: expected_pose,
    });

    let payload = b"ISO-10303-21;\n#10=IFCPROJECT('id');\nEND-ISO-10303-21;\n";
    let step_id = 42_017;
    let target = 5e-5;
    let source = AnalyticRefineSource::RawBrepStep {
        step_id,
        model_offset_rtc: STATE_ORIGIN,
        minimal_ifc_bytes: Arc::from(payload.as_slice()),
    };

    let part = refine_analytic_source(&source, target, Some(&mock))?;
    assert_pose_near(part.world_pose, expected_pose, 1e-12, "world_pose от mock")?;
    assert_near(
        part.mesh.chord_error_m(),
        target,
        1e-15,
        "chord_error_m от mock",
    )?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &12_usize,
        "число треугольников от mock",
    )?;

    let captured = mock
        .take_captured()?
        .ok_or("MockBrepFallback не был вызван")?;
    assert_eq_val(&captured.step_id, &step_id, "переданный step_id")?;
    assert_near(
        captured.linear_deflection_m,
        target,
        1e-15,
        "переданный target_chord_error_m",
    )?;
    assert_vec_near(
        captured.model_offset_rtc,
        STATE_ORIGIN,
        1e-12,
        "переданный shard_rtc",
    )?;
    assert_eq_val(
        &captured.minimal_ifc_bytes,
        &payload.to_vec(),
        "переданный minimal_ifc_bytes",
    )
}

/// Проверяет, что `RawBrepStep` с `minimal_ifc_bytes.len() > MAX_STEP_SUBGRAPH_BYTES`
/// отклоняется с `GeoError::BudgetExceeded` ещё до вызова `ExternalBrepFallback`.
#[test]
fn raw_brep_step_exceeding_max_subgraph_bytes_returns_budget_exceeded() -> TestResult {
    let dummy_mesh = parse_obj_to_blas_mesh(SAMPLE_CUBE_OBJ.as_bytes(), 0.001)?;
    let mock = MockBrepFallback::new(RefinedPart {
        mesh: dummy_mesh,
        world_pose: DPose3::IDENTITY,
    });
    let oversized: Arc<[u8]> = Arc::from(vec![b'A'; MAX_STEP_SUBGRAPH_BYTES + 1]);
    let source = AnalyticRefineSource::RawBrepStep {
        step_id: 77,
        model_offset_rtc: DVec3::ZERO,
        minimal_ifc_bytes: oversized,
    };

    assert_budget_exceeded(
        refine_analytic_source(&source, 0.001, Some(&mock)),
        "RawBrepStep > MAX_STEP_SUBGRAPH_BYTES",
    )?;
    ensure(
        mock.take_captured()?.is_none(),
        "MockBrepFallback не должен вызываться при превышении бюджета подграфа",
    )
}

/// Проверяет отказ `RawBrepStep` на неконечном `model_offset_rtc` и невалидном `target_chord_error_m`
/// до вызова `ExternalBrepFallback`.
#[test]
fn raw_brep_step_rejects_nonfinite_rtc_and_invalid_target() -> TestResult {
    let dummy_mesh = parse_obj_to_blas_mesh(SAMPLE_CUBE_OBJ.as_bytes(), 0.001)?;
    let mock = MockBrepFallback::new(RefinedPart {
        mesh: dummy_mesh,
        world_pose: DPose3::IDENTITY,
    });
    let small_bytes: Arc<[u8]> = Arc::from(b"ISO-10303-21;".as_slice());

    let bad_rtcs = [
        DVec3::new(f64::NAN, 0.0, 0.0),
        DVec3::new(0.0, f64::INFINITY, 0.0),
        DVec3::new(0.0, 0.0, f64::NEG_INFINITY),
    ];
    for (idx, bad_rtc) in bad_rtcs.into_iter().enumerate() {
        let src = AnalyticRefineSource::RawBrepStep {
            step_id: 5,
            model_offset_rtc: bad_rtc,
            minimal_ifc_bytes: Arc::clone(&small_bytes),
        };
        assert_invalid_geometry(
            refine_analytic_source(&src, 0.001, Some(&mock)),
            &format!("неконечный model_offset_rtc #{idx}"),
        )?;
    }

    let valid_src = AnalyticRefineSource::RawBrepStep {
        step_id: 5,
        model_offset_rtc: DVec3::ZERO,
        minimal_ifc_bytes: small_bytes,
    };
    assert_invalid_geometry(
        refine_analytic_source(&valid_src, 0.0, Some(&mock)),
        "target = 0.0 для RawBrepStep",
    )?;
    ensure(
        mock.take_captured()?.is_none(),
        "MockBrepFallback не должен вызываться при некорректных параметрах",
    )
}

// =================================================================================================
// 4. parse_obj_to_blas_mesh
// =================================================================================================

/// Проверяет разбор куба из 6 квадов: веерная триангуляция даёт 12 треугольников,
/// 1 связную компоненту и `GWN = +1.0` внутри / `0.0` снаружи.
#[test]
fn parse_obj_quad_cube_triangulates_to_12_tris_with_unit_gwn() -> TestResult {
    let chord_err = 0.000_25;
    let mesh = parse_obj_to_blas_mesh(SAMPLE_CUBE_OBJ.as_bytes(), chord_err)?;

    assert_near(mesh.chord_error_m(), chord_err, 1e-15, "chord_error_m куба")?;
    assert_eq_val(&mesh.vertices().len(), &8_usize, "число вершин куба")?;
    assert_eq_val(
        &mesh.indices().len(),
        &12_usize,
        "число треугольников куба после веерной триангуляции",
    )?;
    assert_eq_val(
        &mesh.component_samples().len(),
        &1_usize,
        "число связных компонент куба",
    )?;
    assert_watertight_gwn(
        &mesh,
        &[DVec3::new(0.5, 0.5, 0.5), DVec3::new(0.1, 0.9, 0.2)],
        &[DVec3::new(1.5, 0.5, 0.5), DVec3::new(-0.2, 0.5, 0.5)],
        "куб из квадов .obj",
    )
}

/// Проверяет веерную триангуляцию 5-угольника (`3` треугольника) и пропуск вырожденного
/// треугольника при повторении вершины в грани.
#[test]
fn parse_obj_pentagon_and_degenerate_fan_skip() -> TestResult {
    let pentagon_obj = "\
v 0.0 0.0 0.0
v 2.0 0.0 0.0
v 3.0 1.5 0.0
v 1.0 3.0 0.0
v -1.0 1.5 0.0
f 1 2 3 4 5
";
    let pentagon = parse_obj_to_blas_mesh(pentagon_obj.as_bytes(), 0.0)?;
    assert_eq_val(&pentagon.vertices().len(), &5_usize, "вершины 5-угольника")?;
    assert_eq_val(
        pentagon.indices(),
        [[0, 1, 2], [0, 2, 3], [0, 3, 4]].as_slice(),
        "треугольники веерной триангуляции 5-угольника",
    )?;

    // Грань с дублирующимся индексом вершины пропускает вырожденный треугольник `[0, 1, 1]`.
    let deg_obj = "\
v 0.0 0.0 0.0
v 1.0 0.0 0.0
v 1.0 1.0 0.0
v 0.0 1.0 0.0
f 1 2 2 3 4
";
    let mesh = parse_obj_to_blas_mesh(deg_obj.as_bytes(), 0.0)?;
    assert_eq_val(
        mesh.indices(),
        [[0, 1, 2], [0, 2, 3]].as_slice(),
        "пропуск вырожденного треугольника веера",
    )
}

/// Проверяет все форматы граней (`f i`, `f i/t`, `f i//n`, `f i/t/n`), отрицательные индексы
/// (`f -4 -3 -2 -1`), однородные вершины `v x y z w` (`w = 2.0`), комментарии `#` и прочие директивы.
#[test]
fn parse_obj_all_face_formats_negative_indices_homogeneous_w_and_directives() -> TestResult {
    let obj = "\
# Комментарий в начале файла
mtllib materials.mtl
o WallPart
g MainGroup
usemtl Concrete
s 1
vt 0.0 0.0
vt 1.0 0.0
vt 1.0 1.0
vn 0.0 0.0 1.0
vn 0.0 -1.0 0.0
vn 1.0 0.0 0.0
v 0.0 0.0 0.0 2.0 # однородная координата w = 2.0
v 2.0 0.0 0.0 2.0
v 2.0 2.0 0.0 2.0
v 0.0 2.0 0.0 2.0
v 0.0 0.0 1.0
v 1.0 0.0 1.0
v 1.0 1.0 1.0
v 0.0 1.0 1.0
f 1 4 3 # формат v
f 1/1 3/2 2/3 # формат v/vt
f 1//1 2//2 6//3 # формат v//vn
f 1/1/1 6/2/2 5/3/3 # формат v/vt/vn
f -4 -3 -2 -1 # отрицательные индексы для квада из последних 4 вершин
";
    let mesh = parse_obj_to_blas_mesh(obj.as_bytes(), 0.001)?;

    // Проверяем деление первых 4 однородных вершин на `w = 2.0`.
    let expected_verts = [
        DVec3::new(0.0, 0.0, 0.0),
        DVec3::new(1.0, 0.0, 0.0),
        DVec3::new(1.0, 1.0, 0.0),
        DVec3::new(0.0, 1.0, 0.0),
        DVec3::new(0.0, 0.0, 1.0),
        DVec3::new(1.0, 0.0, 1.0),
        DVec3::new(1.0, 1.0, 1.0),
        DVec3::new(0.0, 1.0, 1.0),
    ];
    assert_eq_val(
        &mesh.vertices().len(),
        &expected_verts.len(),
        "число вершин",
    )?;
    for (idx, (&actual, &expected)) in mesh.vertices().iter().zip(&expected_verts).enumerate() {
        assert_vec_near(actual, expected, 1e-12, &format!("вершина #{idx}"))?;
    }

    let expected_tris = [
        [0, 3, 2],
        [0, 2, 1],
        [0, 1, 5],
        [0, 5, 4],
        [4, 5, 6],
        [4, 6, 7],
    ];
    assert_eq_val(
        mesh.indices(),
        expected_tris.as_slice(),
        "треугольники всех форматов f и отрицательных индексов",
    )
}

/// Проверяет сохранение полной `f64`-точности при разборе госкоординат
/// `(500_000.123_456_789, 6_000_000.987_654_321, 150.555_555_555)` без потери дробной части (`f32`).
#[test]
fn parse_obj_preserves_f64_precision_at_state_coordinates() -> TestResult {
    let expected = [
        DVec3::new(500_000.123_456_789, 6_000_000.987_654_321, 150.555_555_555),
        DVec3::new(500_001.123_456_789, 6_000_000.987_654_321, 150.555_555_555),
        DVec3::new(500_000.123_456_789, 6_000_001.987_654_321, 150.555_555_555),
    ];
    let obj = format!(
        "v {:.9} {:.9} {:.9}\nv {:.9} {:.9} {:.9}\nv {:.9} {:.9} {:.9}\nf 1 2 3\n",
        expected[0].x,
        expected[0].y,
        expected[0].z,
        expected[1].x,
        expected[1].y,
        expected[1].z,
        expected[2].x,
        expected[2].y,
        expected[2].z,
    );

    let mesh = parse_obj_to_blas_mesh(obj.as_bytes(), 0.0)?;
    assert_eq_val(
        &mesh.vertices().len(),
        &3_usize,
        "число вершин треугольника",
    )?;
    for (idx, (&actual, &exp)) in mesh.vertices().iter().zip(&expected).enumerate() {
        assert_near(actual.x, exp.x, 1e-9, &format!("f64 X вершины #{idx}"))?;
        assert_near(actual.y, exp.y, 1e-9, &format!("f64 Y вершины #{idx}"))?;
        assert_near(actual.z, exp.z, 1e-9, &format!("f64 Z вершины #{idx}"))?;
    }
    Ok(())
}

/// Проверяет отказ `parse_obj_to_blas_mesh` при превышении лимита `MAX_OBJ_BYTES` (`BudgetExceeded`).
#[test]
fn parse_obj_rejects_oversized_input_budget_exceeded() -> TestResult {
    let oversized = vec![b' '; MAX_OBJ_BYTES + 1];
    assert_budget_exceeded(
        parse_obj_to_blas_mesh(&oversized, 0.0),
        "входной .obj > MAX_OBJ_BYTES",
    )
}

/// Проверяет ранний отказ `parse_obj_to_blas_mesh` (`BudgetExceeded`) на одном полигоне `f`,
/// число треугольников которого превышает лимит `MAX_BLAS_UNCOMPRESSED_BYTES`,
/// при том что общий размер входного `.obj` строго укладывается в `MAX_OBJ_BYTES`.
#[test]
fn parse_obj_rejects_oversized_single_face_early() -> TestResult {
    // 3 вершины занимают `3 * 24 = 72` байта; остаток бюджета `64 МБ` вмещает `max_tris` треугольников.
    let max_tris_per_mesh = (MAX_BLAS_UNCOMPRESSED_BYTES - 3 * 24) / 12;
    // Для превышения лимита в одной строке `f` достаточно `max_tris + 3` вершин (добавляем небольшой запас).
    let target_tokens = max_tris_per_mesh + 15;
    let triples = target_tokens.div_ceil(3);
    let header = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf";
    let mut obj = Vec::with_capacity(header.len() + triples * 6 + 1);
    obj.extend_from_slice(header);
    for _ in 0..triples {
        obj.extend_from_slice(b" 1 2 3");
    }
    obj.push(b'\n');

    ensure(
        obj.len() <= MAX_OBJ_BYTES,
        format!(
            "тестовый .obj ({} байт) обязан укладываться в MAX_OBJ_BYTES ({MAX_OBJ_BYTES}), чтобы сработал ранний отказ внутри строки f",
            obj.len()
        ),
    )?;
    match parse_obj_to_blas_mesh(&obj, 0.0) {
        Err(GeoError::BudgetExceeded(msg)) => {
            ensure(
                !msg.contains("32 МБ"),
                format!("ожидался ранний отказ по лимиту BLAS-меша (64 МБ), получено: {msg}"),
            )?;
            Ok(())
        }
        other => Err(format!(
            "ожидалась GeoError::BudgetExceeded на гигантской одиночной грани f, получено {other:?}"
        )
        .into()),
    }
}

/// Проверяет отказ `parse_obj_to_blas_mesh` на невалидном `UTF-8`, неконечных координатах,
/// `w == 0.0`, лишних полях вершины и некорректном `chord_error_m`.
#[test]
fn parse_obj_rejects_invalid_vertices_and_utf8_and_chord_error() -> TestResult {
    // Невалидный `UTF-8`.
    assert_invalid_geometry(
        parse_obj_to_blas_mesh(&[0xFF, 0xFE, 0x80], 0.0),
        "невалидный UTF-8",
    )?;

    // Некорректный `chord_error_m`.
    for bad_err in [-1e-6, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_invalid_geometry(
            parse_obj_to_blas_mesh(SAMPLE_CUBE_OBJ.as_bytes(), bad_err),
            &format!("chord_error_m={bad_err}"),
        )?;
    }

    // Некорректные строки вершин `v`.
    let bad_vertex_docs = [
        ("NaN координата", "v NaN 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        ("Inf координата", "v 0 inf 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        ("-Inf координата", "v 0 0 -inf\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        ("w == 0.0", "v 1 2 3 0.0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        ("w == -0.0", "v 1 2 3 -0.0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        ("w == NaN", "v 1 2 3 NaN\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
        (
            "лишняя 5-я координата",
            "v 1 2 3 4 5\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        ),
        ("неполная вершина", "v 1 2\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
    ];
    for (label, doc) in bad_vertex_docs {
        assert_invalid_geometry(parse_obj_to_blas_mesh(doc.as_bytes(), 0.0), label)?;
    }
    Ok(())
}

/// Проверяет отказ `parse_obj_to_blas_mesh` на нулевом индексе, выходе за границы (в обе стороны),
/// гранях из `< 3` вершин и файлах без граней.
#[test]
fn parse_obj_rejects_invalid_face_indices_and_empty_or_faceless_obj() -> TestResult {
    let bad_docs = [
        ("индекс 0", "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\n"),
        (
            "положительный индекс за границей",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 4\n",
        ),
        (
            "отрицательный индекс за границей",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf -1 -2 -4\n",
        ),
        (
            "нечисловой индекс",
            "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 abc 3\n",
        ),
        ("грань из 2 вершин", "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2\n"),
        ("пустой файл", ""),
        ("только комментарии", "# нет геометрии\n"),
        ("вершины без граней", "v 0 0 0\nv 1 0 0\nv 0 1 0\n"),
    ];
    for (label, doc) in bad_docs {
        assert_invalid_geometry(parse_obj_to_blas_mesh(doc.as_bytes(), 0.0), label)?;
    }
    Ok(())
}

// =================================================================================================
// 5. Кроссплатформенные тесты IfcConvertFallback (Windows .cmd и Unix sh)
// =================================================================================================

/// Проверяет валидацию параметров конструктора `IfcConvertFallback::try_new`:
/// пустой `executable`, пустой `cache_dir`, нулевой `timeout` отклоняются с `InvalidGeometry`.
#[test]
fn ifcconvert_fallback_try_new_validates_params() -> TestResult {
    assert_invalid_geometry(
        IfcConvertFallback::try_new("", "/tmp/nc_cache", Duration::from_secs(5)),
        "пустой executable",
    )?;
    assert_invalid_geometry(
        IfcConvertFallback::try_new("IfcConvert", "", Duration::from_secs(5)),
        "пустой cache_dir",
    )?;
    assert_invalid_geometry(
        IfcConvertFallback::try_new("IfcConvert", "/tmp/nc_cache", Duration::ZERO),
        "нулевой timeout",
    )?;

    let valid = IfcConvertFallback::try_new("IfcConvert", "/tmp/nc_cache", Duration::from_secs(5));
    ensure(
        valid.is_ok(),
        "валидные параметры IfcConvertFallback::try_new обязаны приниматься",
    )
}

/// Проверяет успешный запуск `IfcConvertFallback` через кроссплатформенный stub:
/// точный состав 9 CLI-аргументов (`--kernel opencascade`, `--mesher-linear-deflection`,
/// `--model-offset=-500000.000000;-6000000.000000;-150.000000`,
/// `--exclude=entities IfcVirtualElement`), валидный `BlasMesh` (`GWN = +1.0`)
/// и полную очистку временного подкаталога в `cache_dir` (`RAII TempWorkDir`).
#[test]
fn ifcconvert_fallback_success_checks_cli_args_and_cleans_temp_dir() -> TestResult {
    let temp = TempTestDir::new("success")?;
    let cache_dir = temp.path().join("cache");
    let log_path = temp.path().join("cli_args.log");
    let fixture_obj_path = temp.path().join("cube_fixture.obj");
    fs::write(&fixture_obj_path, SAMPLE_CUBE_OBJ)?;

    let stub = create_stub_script(
        temp.path(),
        "ifcconvert_ok",
        &StubMode::Success {
            log_path: log_path.clone(),
            fixture_obj_path,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(10),
    )?);
    let source = AnalyticRefineSource::RawBrepStep {
        step_id: 9_001,
        model_offset_rtc: STATE_ORIGIN,
        minimal_ifc_bytes: Arc::from(
            b"ISO-10303-21;\n#1=IFCPROJECT('ok');\nEND-ISO-10303-21;\n".as_slice(),
        ),
    };

    let part = refine_analytic_source(&source, 5e-5, Some(&fallback))?;
    assert_pose_near(
        part.world_pose,
        DPose3::IDENTITY,
        1e-15,
        "world_pose результата IfcConvertFallback",
    )?;
    assert_near(
        part.mesh.chord_error_m(),
        5e-5,
        1e-12,
        "chord_error_m результата IfcConvertFallback",
    )?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &12_usize,
        "число треугольников куба",
    )?;
    assert_watertight_gwn(
        &part.mesh,
        &[DVec3::new(0.5, 0.5, 0.5)],
        &[DVec3::new(2.0, 0.5, 0.5)],
        "BlasMesh из IfcConvertFallback",
    )?;

    // Проверяем точные 9 аргументов CLI, полученные stub-процессом.
    let raw_log = fs::read_to_string(&log_path)?;
    let cli_args: Vec<&str> = raw_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [
        in_arg,
        out_arg,
        flag_kernel,
        val_kernel,
        flag_deflection,
        val_deflection,
        arg_offset,
        flag_exclude,
        val_exclude,
    ] = cli_args.as_slice()
    else {
        return Err(format!("ожидалось ровно 9 аргументов CLI, получено {cli_args:?}").into());
    };
    // Аргументы #1 и #2 обязаны быть строго относительными именами внутри `work_dir`
    // (защита от трактовки пути как CLI-флага при ведущем `-` в `cache_dir`).
    assert_eq_val(*in_arg, "input.ifc", "аргумент #1 CLI (относительный путь)")?;
    assert_eq_val(
        *out_arg,
        "output.obj",
        "аргумент #2 CLI (относительный путь)",
    )?;
    assert_eq_val(*flag_kernel, "--kernel", "аргумент #3 CLI")?;
    assert_eq_val(*val_kernel, "opencascade", "аргумент #4 CLI")?;
    assert_eq_val(
        *flag_deflection,
        "--mesher-linear-deflection",
        "аргумент #5 CLI",
    )?;
    assert_eq_val(*val_deflection, "0.000050", "аргумент #6 CLI")?;
    assert_eq_val(
        *arg_offset,
        "--model-offset=-500000.000000;-6000000.000000;-150.000000",
        "единый аргумент --model-offset с инверсией знака",
    )?;
    assert_eq_val(*flag_exclude, "--exclude=entities", "аргумент #8 CLI")?;
    assert_eq_val(*val_exclude, "IfcVirtualElement", "аргумент #9 CLI")?;

    assert_dir_empty(&cache_dir, "очистка cache_dir после успешного вызова")
}

/// Проверяет защиту от ведущего дефиса в `cache_dir` (`-dash-cache`), абсолютизацию
/// относительного пути к исполняемому файлу до смены `current_dir` и очистку окружения
/// (`env_clear` + белый список: не-whitelist переменная пуста, `PATH` сохранена).
#[test]
fn ifcconvert_fallback_handles_dash_prefixed_cache_dir_and_clears_env() -> TestResult {
    // Базируем каталог в `CARGO_TARGET_TMPDIR` (тот же диск/раздел, что и `current_dir`),
    // чтобы передать stub по настоящему относительному пути с разделителями.
    let base_dir =
        option_env!("CARGO_TARGET_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let temp = TempTestDir::new_in(&base_dir, "dash_env")?;
    let cache_dir = temp.path().join("-dash-cache");
    let log_path = temp.path().join("cli_args.log");
    let env_log_path = temp.path().join("env.log");
    let fixture_obj_path = temp.path().join("cube_fixture.obj");
    fs::write(&fixture_obj_path, SAMPLE_CUBE_OBJ)?;

    let blocked_env_key = find_non_whitelist_env_var()?;
    ensure(
        std::env::var_os("PATH").is_some_and(|val| !val.is_empty()),
        "в родительском процессе обязана присутствовать непустая переменная PATH",
    )?;

    let abs_stub = create_stub_script(
        temp.path(),
        "ifcconvert_dash_env",
        &StubMode::SuccessAndInspectEnv {
            log_path: log_path.clone(),
            env_log_path: env_log_path.clone(),
            blocked_env_key: blocked_env_key.clone(),
            fixture_obj_path,
        },
    )?;

    // Формируем относительный путь к stub относительно `current_dir` (ветка абсолютизации в `tier_c`).
    let cwd = std::env::current_dir()?;
    let rel_stub = relative_path_from_dir(&cwd, &abs_stub)?.ok_or(
        "не удалось построить относительный путь к stub-скрипту от current_dir для проверки абсолютизации",
    )?;
    ensure(
        rel_stub.is_relative() && rel_stub.components().count() > 1,
        format!(
            "путь к stub должен быть относительным с разделителями: {}",
            rel_stub.display()
        ),
    )?;

    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &rel_stub,
        &cache_dir,
        Duration::from_secs(10),
    )?);
    let source = AnalyticRefineSource::RawBrepStep {
        step_id: 9_002,
        model_offset_rtc: DVec3::new(10.0, -20.0, 30.0),
        minimal_ifc_bytes: Arc::from(
            b"ISO-10303-21;\n#1=IFCPROJECT('dash');\nEND-ISO-10303-21;\n".as_slice(),
        ),
    };

    let part = refine_analytic_source(&source, 1e-4, Some(&fallback))?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &12_usize,
        "число треугольников при -dash-cache и относительном stub",
    )?;
    assert_watertight_gwn(
        &part.mesh,
        &[DVec3::new(0.5, 0.5, 0.5)],
        &[DVec3::new(2.0, 0.5, 0.5)],
        "куб при -dash-cache",
    )?;

    // Проверяем, что аргументы #1 и #2 ровно `"input.ifc"` и `"output.obj"` (без префикса `-dash-cache`),
    // а #8 и #9 — минимальный фильтр `--exclude=entities IfcVirtualElement`.
    let raw_cli = fs::read_to_string(&log_path)?;
    let cli_args: Vec<&str> = raw_cli
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [in_arg, out_arg, _, _, _, _, _, flag_exclude, val_exclude] = cli_args.as_slice() else {
        return Err(format!("ожидалось ровно 9 аргументов CLI, получено {cli_args:?}").into());
    };
    assert_eq_val(*in_arg, "input.ifc", "аргумент #1 CLI при -dash-cache")?;
    assert_eq_val(*out_arg, "output.obj", "аргумент #2 CLI при -dash-cache")?;
    assert_eq_val(
        *flag_exclude,
        "--exclude=entities",
        "аргумент #8 CLI при -dash-cache",
    )?;
    assert_eq_val(
        *val_exclude,
        "IfcVirtualElement",
        "аргумент #9 CLI при -dash-cache",
    )?;

    // Проверяем, что не-whitelist переменная очищена (`env_clear`), а `PATH` сохранена.
    let raw_env = fs::read_to_string(&env_log_path)?;
    let env_lines: Vec<&str> = raw_env
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq_val(
        env_lines.as_slice(),
        ["BLOCKED_SET=0", "PATH_SET=1"].as_slice(),
        &format!(
            "изоляция окружения дочернего процесса (проверялась переменная {blocked_env_key})"
        ),
    )?;

    assert_dir_empty(&cache_dir, "очистка -dash-cache после успешного вызова")
}

/// Проверяет, что `IfcConvertFallback` перенаправляет временные переменные окружения
/// (`TEMP` и `TMP` на Windows, `TMPDIR` на Unix) строго в приватный `work_dir` внутри `cache_dir`
/// (равны текущему рабочему каталогу stub-процесса `CD`/`pwd`), а не наследует системные `%TEMP%`/`/tmp`.
#[test]
fn ifcconvert_fallback_redirects_temp_env_to_work_dir() -> TestResult {
    let temp = TempTestDir::new("temp_env_redirect")?;
    let raw_cache_dir = temp.path().join("isolated_cache");
    fs::create_dir_all(&raw_cache_dir)?;
    let cache_dir = canonical_dir_for_cli(&raw_cache_dir)?;
    let temp_log_path = temp.path().join("temp_env.log");
    let fixture_obj_path = temp.path().join("cube_fixture.obj");
    fs::write(&fixture_obj_path, SAMPLE_CUBE_OBJ)?;

    let stub = create_stub_script(
        temp.path(),
        "ifcconvert_temp_env",
        &StubMode::SuccessAndInspectTempEnv {
            temp_log_path: temp_log_path.clone(),
            fixture_obj_path,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(10),
    )?);
    let req = BrepRefineRequest {
        step_id: 9_003,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 1e-4,
        minimal_ifc_bytes: Arc::from(
            b"ISO-10303-21;\n#1=IFCPROJECT('temp_env');\nEND-ISO-10303-21;\n".as_slice(),
        ),
    };

    let part = fallback.refine_to_mesh(&req)?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &12_usize,
        "число треугольников куба при проверке изоляции TEMP/TMP/TMPDIR",
    )?;

    let raw_log = fs::read_to_string(&temp_log_path)?;
    let log_lines: Vec<&str> = raw_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();

    let cwd_raw = extract_log_field(&log_lines, "CWD")?;
    ensure(
        !cwd_raw.is_empty(),
        "текущий рабочий каталог (CWD) stub-процесса не должен быть пуст",
    )?;
    let cwd_path = Path::new(cwd_raw);
    let cwd_parent = cwd_path
        .parent()
        .ok_or("у рабочего каталога stub-процесса отсутствует родительский каталог")?;
    ensure(
        cwd_path.starts_with(&cache_dir) && same_path_platform(cwd_parent, &cache_dir),
        format!(
            "рабочий каталог stub-процесса ({}) обязан быть непосредственным подкаталогом cache_dir ({})",
            cwd_path.display(),
            cache_dir.display()
        ),
    )?;
    let work_dir_name = cwd_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("не удалось извлечь имя временного каталога work_dir")?;
    ensure(
        work_dir_name.starts_with("nc_tier_c_"),
        format!("имя work_dir ({work_dir_name}) должно начинаться с префикса 'nc_tier_c_'"),
    )?;

    // Проверяем перенаправление `TEMP`/`TMP` (Windows) и `TMPDIR` (Unix) строго в `work_dir`.
    #[cfg(windows)]
    {
        for var_name in ["TEMP", "TMP"] {
            let val_raw = extract_log_field(&log_lines, var_name)?;
            ensure(
                !val_raw.is_empty(),
                format!("переменная {var_name} в дочернем процессе не должна быть пуста"),
            )?;
            let val_path = Path::new(val_raw);
            ensure(
                same_path_platform(val_path, cwd_path),
                format!(
                    "{var_name} дочернего процесса ({}) обязан совпадать с work_dir ({})",
                    val_path.display(),
                    cwd_path.display()
                ),
            )?;
            ensure(
                val_path.starts_with(&cache_dir),
                format!(
                    "{var_name} ({}) обязан начинаться с cache_dir ({})",
                    val_path.display(),
                    cache_dir.display()
                ),
            )?;
            for parent_key in ["TEMP", "TMP"] {
                if let Some(parent_val) = std::env::var_os(parent_key) {
                    let parent_raw = PathBuf::from(parent_val);
                    let parent_path = match canonical_dir_for_cli(&parent_raw) {
                        Ok(canon) => canon,
                        Err(_) => parent_raw,
                    };
                    ensure(
                        !same_path_platform(val_path, &parent_path),
                        format!(
                            "{var_name} дочернего процесса не должен наследоваться из родительской переменной {parent_key} ({})",
                            parent_path.display()
                        ),
                    )?;
                }
            }
        }
    }

    #[cfg(unix)]
    {
        let tmpdir_raw = extract_log_field(&log_lines, "TMPDIR")?;
        ensure(
            !tmpdir_raw.is_empty(),
            "переменная TMPDIR в дочернем процессе не должна быть пуста",
        )?;
        let tmpdir_path = Path::new(tmpdir_raw);

        ensure(
            same_path_platform(tmpdir_path, cwd_path),
            format!(
                "TMPDIR дочернего процесса ({}) обязан совпадать с work_dir ({})",
                tmpdir_path.display(),
                cwd_path.display()
            ),
        )?;
        ensure(
            tmpdir_path.starts_with(&cache_dir),
            format!(
                "TMPDIR ({}) обязан начинаться с cache_dir ({})",
                tmpdir_path.display(),
                cache_dir.display()
            ),
        )?;
        if let Some(parent_val) = std::env::var_os("TMPDIR") {
            let parent_raw = PathBuf::from(parent_val);
            let parent_path = match canonical_dir_for_cli(&parent_raw) {
                Ok(canon) => canon,
                Err(_) => parent_raw,
            };
            ensure(
                !same_path_platform(tmpdir_path, &parent_path),
                format!(
                    "TMPDIR дочернего процесса не должен наследоваться из родительского TMPDIR ({})",
                    parent_path.display()
                ),
            )?;
        }
        ensure(
            !same_path_platform(tmpdir_path, Path::new("/tmp")),
            "TMPDIR дочернего процесса не должен указывать на системный /tmp",
        )?;
    }

    let sys_temp_raw = std::env::temp_dir();
    let sys_temp = match canonical_dir_for_cli(&sys_temp_raw) {
        Ok(canon) => canon,
        Err(_) => sys_temp_raw,
    };
    ensure(
        !same_path_platform(cwd_path, &sys_temp),
        format!(
            "work_dir ({}) не должен совпадать с системным временным каталогом ({})",
            cwd_path.display(),
            sys_temp.display()
        ),
    )?;
    ensure(
        !cwd_path.exists(),
        format!(
            "приватный work_dir ({}) обязан быть удалён RAII-стражем после завершения вызова",
            cwd_path.display()
        ),
    )?;
    assert_dir_empty(
        &cache_dir,
        "очистка cache_dir после проверки перенаправления TEMP/TMP/TMPDIR",
    )
}

/// Проверяет кламп `--mesher-linear-deflection` в `[1e-5, 0.01]`, нормализацию `-0.0`
/// и суб-микрометровых значений `±1e-9` в `--model-offset=0.000000;0.000000;0.000000` (без `-0.000000`),
/// а также честный учёт погрешности квантования `--model-offset` в `chord_error_m()`.
#[test]
fn ifcconvert_fallback_clamps_deflection_and_normalizes_negative_zero_offset() -> TestResult {
    let temp = TempTestDir::new("clamp_zero")?;
    let cache_dir = temp.path().join("cache");
    let log_path = temp.path().join("cli_args.log");
    let fixture_obj_path = temp.path().join("cube_fixture.obj");
    fs::write(&fixture_obj_path, SAMPLE_CUBE_OBJ)?;

    let stub = create_stub_script(
        temp.path(),
        "ifcconvert_clamp",
        &StubMode::Success {
            log_path: log_path.clone(),
            fixture_obj_path,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(10),
    )?);
    let payload: Arc<[u8]> = Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice());

    // Нижний кламп `1e-8 -> 0.000010` и нормализация `-0.0 -> 0.000000`.
    let low_part = fallback.refine_to_mesh(&BrepRefineRequest {
        step_id: 1,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 1e-8,
        minimal_ifc_bytes: Arc::clone(&payload),
    })?;
    assert_near(
        low_part.mesh.chord_error_m(),
        1e-5,
        1e-12,
        "нижний кламп deflection",
    )?;
    let low_log = fs::read_to_string(&log_path)?;
    let low_args: Vec<&str> = low_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [
        _,
        _,
        _,
        _,
        _,
        clamped_deflection,
        normalized_offset,
        low_exclude_flag,
        low_exclude_val,
    ] = low_args.as_slice()
    else {
        return Err(
            format!("ожидалось ровно 9 аргументов (нижний кламп), получено {low_args:?}").into(),
        );
    };
    assert_eq_val(*clamped_deflection, "0.000010", "кламп deflection снизу")?;
    assert_eq_val(
        *normalized_offset,
        "--model-offset=0.000000;0.000000;0.000000",
        "нормализация -0.0 в --model-offset",
    )?;
    assert_eq_val(
        *low_exclude_flag,
        "--exclude=entities",
        "аргумент #8 CLI (нижний кламп)",
    )?;
    assert_eq_val(
        *low_exclude_val,
        "IfcVirtualElement",
        "аргумент #9 CLI (нижний кламп)",
    )?;
    assert_dir_empty(&cache_dir, "очистка cache_dir после нижнего клампа")?;

    // Верхний кламп `0.25 -> 0.010000`, нормализация `DVec3::new(1e-9, -1e-9, 0.0)` без `-0.000000`
    // и честный учёт погрешности квантования `--model-offset` в итоговой `chord_error_m()`.
    let tiny_rtc = DVec3::new(1e-9, -1e-9, 0.0);
    let high_part = fallback.refine_to_mesh(&BrepRefineRequest {
        step_id: 2,
        model_offset_rtc: tiny_rtc,
        linear_deflection_m: 0.25,
        minimal_ifc_bytes: Arc::clone(&payload),
    })?;
    assert_near(
        high_part.mesh.chord_error_m(),
        0.01 + tiny_rtc.length(),
        1e-12,
        "верхний кламп deflection с учётом погрешности квантования --model-offset",
    )?;
    let high_log = fs::read_to_string(&log_path)?;
    let high_args: Vec<&str> = high_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [
        _,
        _,
        _,
        _,
        _,
        upper_deflection,
        tiny_offset,
        high_exclude_flag,
        high_exclude_val,
    ] = high_args.as_slice()
    else {
        return Err(format!(
            "ожидалось ровно 9 аргументов (верхний кламп), получено {high_args:?}"
        )
        .into());
    };
    assert_eq_val(*upper_deflection, "0.010000", "кламп deflection сверху")?;
    assert_eq_val(
        *tiny_offset,
        "--model-offset=0.000000;0.000000;0.000000",
        "нормализация (1e-9, -1e-9, 0.0) в --model-offset без -0.000000",
    )?;
    assert_eq_val(
        *high_exclude_flag,
        "--exclude=entities",
        "аргумент #8 CLI (верхний кламп)",
    )?;
    assert_eq_val(
        *high_exclude_val,
        "IfcVirtualElement",
        "аргумент #9 CLI (верхний кламп)",
    )?;
    assert_dir_empty(&cache_dir, "очистка cache_dir после верхнего клампа")?;

    // Дробный `model_offset_rtc = (0.1234564, 0.0, 0.0)` при `def = 1e-5`:
    // квантование до 6 знаков (`-0.123456`) даёт погрешность `4e-7`, прибавляемую к `chord_error_m()`.
    let frac_part = fallback.refine_to_mesh(&BrepRefineRequest {
        step_id: 3,
        model_offset_rtc: DVec3::new(0.123_456_4, 0.0, 0.0),
        linear_deflection_m: 1e-5,
        minimal_ifc_bytes: payload,
    })?;
    assert_near(
        frac_part.mesh.chord_error_m(),
        1e-5 + 4e-7,
        1e-12,
        "chord_error_m при квантовании дробного model_offset_rtc (0.1234564, 0.0, 0.0)",
    )?;
    let frac_log = fs::read_to_string(&log_path)?;
    let frac_args: Vec<&str> = frac_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [
        _,
        _,
        _,
        _,
        _,
        frac_deflection,
        frac_offset,
        frac_exclude_flag,
        frac_exclude_val,
    ] = frac_args.as_slice()
    else {
        return Err(format!(
            "ожидалось ровно 9 аргументов (дробный offset), получено {frac_args:?}"
        )
        .into());
    };
    assert_eq_val(
        *frac_deflection,
        "0.000010",
        "deflection при дробном model_offset_rtc",
    )?;
    assert_eq_val(
        *frac_offset,
        "--model-offset=-0.123456;0.000000;0.000000",
        "квантование дробного model_offset_rtc до 6 знаков в --model-offset",
    )?;
    assert_eq_val(
        *frac_exclude_flag,
        "--exclude=entities",
        "аргумент #8 CLI (дробный offset)",
    )?;
    assert_eq_val(
        *frac_exclude_val,
        "IfcVirtualElement",
        "аргумент #9 CLI (дробный offset)",
    )?;
    assert_dir_empty(&cache_dir, "очистка cache_dir после дробного offset")
}

/// Проверяет срабатывание таймаута (`200 ms`): процесс принудительно завершается быстрее `5 s`,
/// возвращается `Err(GeoError::ExternalFallback)` и `cache_dir` очищается.
#[test]
fn ifcconvert_fallback_timeout_kills_process_and_cleans_temp_dir() -> TestResult {
    let temp = TempTestDir::new("timeout")?;
    let cache_dir = temp.path().join("cache");
    let stub = create_stub_script(temp.path(), "ifcconvert_hang", &StubMode::Timeout)?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_millis(200),
    )?);

    let req = BrepRefineRequest {
        step_id: 303,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };

    let started = Instant::now();
    let outcome = fallback.refine_to_mesh(&req);
    let elapsed = started.elapsed();

    assert_external_fallback(outcome, "таймаут внешнего процесса IfcConvert")?;
    ensure(
        elapsed < Duration::from_secs(5),
        format!("таймаут должен сработать быстрее 5s, фактически прошло {elapsed:?}"),
    )?;
    assert_dir_empty(&cache_dir, "очистка cache_dir после таймаута")
}

/// Проверяет обработку ненулевого кода возврата stub-процесса (`exit 7`):
/// возвращается `Err(GeoError::ExternalFallback)` и `cache_dir` очищается.
#[test]
fn ifcconvert_fallback_nonzero_exit_returns_error_and_cleans_temp_dir() -> TestResult {
    let temp = TempTestDir::new("fail_exit")?;
    let cache_dir = temp.path().join("cache");
    let stub = create_stub_script(temp.path(), "ifcconvert_fail", &StubMode::FailExit(7))?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(5),
    )?);

    let req = BrepRefineRequest {
        step_id: 404,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };

    assert_external_fallback(
        fallback.refine_to_mesh(&req),
        "ненулевой код выхода IfcConvert",
    )?;
    assert_dir_empty(&cache_dir, "очистка cache_dir после ненулевого выхода")
}

/// Проверяет отказ `IfcConvertFallback` при каталоге вместо обычного файла `output.obj`,
/// при превышении `MAX_STEP_SUBGRAPH_BYTES` (`BudgetExceeded`) и при невалидных параметрах запроса.
#[test]
fn ifcconvert_fallback_rejects_non_regular_output_and_oversized_step_subgraph() -> TestResult {
    let temp = TempTestDir::new("non_regular_and_budget")?;
    let cache_dir = temp.path().join("cache");
    let stub = create_stub_script(temp.path(), "ifcconvert_dir", &StubMode::DirectoryAsOut)?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(5),
    )?);

    // Выходной путь `output.obj` создан как каталог вместо обычного файла.
    let dir_req = BrepRefineRequest {
        step_id: 505,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };
    assert_external_fallback(
        fallback.refine_to_mesh(&dir_req),
        "каталог вместо обычного файла output.obj",
    )?;
    assert_dir_empty(
        &cache_dir,
        "очистка cache_dir после каталога вместо output.obj",
    )?;

    // Прямой вызов с `STEP`-подграфом `> MAX_STEP_SUBGRAPH_BYTES` отклоняется с `BudgetExceeded`.
    let oversized_req = BrepRefineRequest {
        step_id: 506,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(vec![b'B'; MAX_STEP_SUBGRAPH_BYTES + 1]),
    };
    assert_budget_exceeded(
        fallback.refine_to_mesh(&oversized_req),
        "прямой BrepRefineRequest > MAX_STEP_SUBGRAPH_BYTES",
    )?;
    assert_dir_empty(&cache_dir, "cache_dir после BudgetExceeded")?;

    // Некорректные `linear_deflection_m` и `model_offset_rtc` в прямом вызове.
    let zero_deflection_req = BrepRefineRequest {
        step_id: 507,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.0,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;".as_slice()),
    };
    assert_invalid_geometry(
        fallback.refine_to_mesh(&zero_deflection_req),
        "linear_deflection_m = 0.0 в IfcConvertFallback",
    )?;

    let nan_offset_req = BrepRefineRequest {
        step_id: 508,
        model_offset_rtc: DVec3::new(f64::NAN, 0.0, 0.0),
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;".as_slice()),
    };
    assert_invalid_geometry(
        fallback.refine_to_mesh(&nan_offset_req),
        "NaN model_offset_rtc в IfcConvertFallback",
    )?;
    assert_dir_empty(&cache_dir, "cache_dir после InvalidGeometry")
}

/// Регрессионный тест: при записи выходного `.obj` сверх лимита `MAX_OBJ_BYTES` (32 МБ)
/// зависший процесс принудительно завершается внутри `wait_child` задолго до таймаута (`20 s`),
/// возвращается строго `Err(GeoError::BudgetExceeded(_))` и `cache_dir` полностью очищается.
#[test]
fn ifcconvert_fallback_kills_process_writing_oversized_obj_during_wait() -> TestResult {
    let temp = TempTestDir::new("oversized_hang")?;
    let cache_dir = temp.path().join("cache");
    let big_src = temp.path().join("oversized_source.obj");
    // Однократно подготавливаем файл-источник размером `32 МБ + 1 КБ` для копирования stub-скриптом.
    fs::write(&big_src, vec![b'#'; MAX_OBJ_BYTES + 1024])?;

    let stub = create_stub_script(
        temp.path(),
        "ifcconvert_oversized_hang",
        &StubMode::OversizedAndHang {
            big_file_path: big_src,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(20),
    )?);
    let req = BrepRefineRequest {
        step_id: 509,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };

    let started = Instant::now();
    let outcome = fallback.refine_to_mesh(&req);
    let elapsed = started.elapsed();

    assert_budget_exceeded(
        outcome,
        "прерывание процесса при превышении лимита output.obj во время wait_child",
    )?;
    ensure(
        elapsed < Duration::from_secs(12),
        format!(
            "процесс должен быть убит по превышению размера output.obj задолго до 20s-таймаута (< 12s), фактически прошло {elapsed:?}"
        ),
    )?;
    assert_dir_empty(
        &cache_dir,
        "очистка cache_dir после убийства процесса за превышение размера output.obj",
    )
}

/// Регрессионный тест: при передаче относительного `cache_dir` (относительно `current_dir()`)
/// `TempWorkDir` абсолютизирует базовый каталог, поэтому переменные временного каталога
/// (`TEMP`/`TMP` на Windows, `TMPDIR` на Unix) в дочернем процессе строго абсолютные
/// и точно совпадают с текущим рабочим каталогом `work_dir` (`CD`/`pwd`).
#[test]
fn ifcconvert_fallback_relative_cache_dir_resolves_absolute_temp_env() -> TestResult {
    let aux_temp = TempTestDir::new("rel_cache_aux")?;
    let rel_root = RelativeTempDir::new("rel_cache")?;
    let rel_cache_dir = rel_root.rel_path().join("cache");
    ensure(
        rel_cache_dir.is_relative(),
        format!(
            "тестовый cache_dir обязан быть относительным: {}",
            rel_cache_dir.display()
        ),
    )?;

    let temp_log_path = aux_temp.path().join("temp_env.log");
    let fixture_obj_path = aux_temp.path().join("cube_fixture.obj");
    fs::write(&fixture_obj_path, SAMPLE_CUBE_OBJ)?;

    let stub = create_stub_script(
        aux_temp.path(),
        "ifcconvert_rel_cache",
        &StubMode::SuccessAndInspectTempEnv {
            temp_log_path: temp_log_path.clone(),
            fixture_obj_path,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &rel_cache_dir,
        Duration::from_secs(10),
    )?);
    let req = BrepRefineRequest {
        step_id: 510,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 1e-4,
        minimal_ifc_bytes: Arc::from(
            b"ISO-10303-21;\n#1=IFCPROJECT('rel_cache');\nEND-ISO-10303-21;\n".as_slice(),
        ),
    };

    let part = fallback.refine_to_mesh(&req)?;
    assert_eq_val(
        &part.mesh.indices().len(),
        &12_usize,
        "число треугольников куба при относительном cache_dir",
    )?;

    let abs_cache_dir = canonical_dir_for_cli(&rel_root.abs_path().join("cache"))?;
    let raw_log = fs::read_to_string(&temp_log_path)?;
    let log_lines: Vec<&str> = raw_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();

    let cwd_raw = extract_log_field(&log_lines, "CWD")?;
    let cwd_path = Path::new(cwd_raw);
    ensure(
        cwd_path.is_absolute(),
        format!(
            "рабочий каталог дочернего процесса обязан быть абсолютным: {}",
            cwd_path.display()
        ),
    )?;
    let cwd_parent = cwd_path
        .parent()
        .ok_or("у рабочего каталога дочернего процесса отсутствует родительский каталог")?;
    ensure(
        same_path_platform(cwd_parent, &abs_cache_dir),
        format!(
            "work_dir ({}) обязан располагаться непосредственно в абсолютизированном cache_dir ({})",
            cwd_path.display(),
            abs_cache_dir.display()
        ),
    )?;

    #[cfg(windows)]
    {
        for var_name in ["TEMP", "TMP"] {
            let val_raw = extract_log_field(&log_lines, var_name)?;
            let val_path = Path::new(val_raw);
            ensure(
                val_path.is_absolute(),
                format!(
                    "переменная {var_name} в дочернем процессе обязана быть абсолютной, получено: {val_raw}"
                ),
            )?;
            ensure(
                same_path_platform(val_path, cwd_path),
                format!(
                    "{var_name} ({}) обязан точно совпадать с work_dir ({})",
                    val_path.display(),
                    cwd_path.display()
                ),
            )?;
        }
    }

    #[cfg(unix)]
    {
        let tmpdir_raw = extract_log_field(&log_lines, "TMPDIR")?;
        let tmpdir_path = Path::new(tmpdir_raw);
        ensure(
            tmpdir_path.is_absolute(),
            format!(
                "переменная TMPDIR в дочернем процессе обязана быть абсолютной, получено: {tmpdir_raw}"
            ),
        )?;
        ensure(
            same_path_platform(tmpdir_path, cwd_path),
            format!(
                "TMPDIR ({}) обязан точно совпадать с work_dir ({})",
                tmpdir_path.display(),
                cwd_path.display()
            ),
        )?;
    }

    ensure(
        !cwd_path.exists(),
        format!(
            "временный work_dir ({}) обязан быть удалён RAII-стражем после завершения вызова",
            cwd_path.display()
        ),
    )?;
    assert_dir_empty(
        &abs_cache_dir,
        "очистка относительного cache_dir после успешного вызова",
    )
}

/// Регрессионный тест: при записи файлов в подкаталог `sub/` внутри `work_dir` суммарным объёмом
/// свыше `2 * MAX_OBJ_BYTES` (64 МБ) зависший процесс принудительно завершается внутри `wait_child`
/// задолго до 20-секундного таймаута (`< 12 s`), возвращается строго `Err(GeoError::BudgetExceeded(_))`
/// и `cache_dir` полностью очищается.
#[test]
fn ifcconvert_fallback_kills_process_writing_oversized_subdir_in_work_dir() -> TestResult {
    let temp = TempTestDir::new("oversized_subdir_hang")?;
    let cache_dir = temp.path().join("cache");
    let big_src = temp.path().join("oversized_subdir_source.bin");
    // Один источник размером `32 МБ + 1 КБ`: две его копии в `sub/a.tmp` и `sub/b.tmp`
    // превышают лимит `2 * MAX_OBJ_BYTES` (64 МБ) при минимальном расходе диска и времени.
    fs::write(&big_src, vec![b'#'; MAX_OBJ_BYTES + 1024])?;

    let stub = create_stub_script(
        temp.path(),
        "ifcconvert_oversized_subdir",
        &StubMode::OversizedSubdirAndHang {
            big_file_path: big_src,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(20),
    )?);
    let req = BrepRefineRequest {
        step_id: 511,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };

    let started = Instant::now();
    let outcome = fallback.refine_to_mesh(&req);
    let elapsed = started.elapsed();

    match outcome {
        Err(GeoError::BudgetExceeded(msg)) => {
            ensure(
                msg.contains("каталог"),
                format!("ожидался отказ по рекурсивному лимиту каталога work_dir, получено: {msg}"),
            )?;
        }
        other => {
            return Err(format!(
                "прерывание процесса при превышении лимита подкаталога work_dir: ожидалась GeoError::BudgetExceeded, получено {other:?}"
            )
            .into());
        }
    }
    ensure(
        elapsed < Duration::from_secs(12),
        format!(
            "процесс должен быть убит по превышению размера подкаталога work_dir задолго до 20s-таймаута (< 12s), фактически прошло {elapsed:?}"
        ),
    )?;
    assert_dir_empty(
        &cache_dir,
        "очистка cache_dir после убийства процесса за раздувание подкаталога work_dir",
    )
}

/// Регрессионный тест: при квантовании `linear_deflection_m` до 6 знаков после запятой
/// (`0.000_012_6 -> "0.000013"` и `0.000_012_4 -> "0.000012"`) `IfcConvertFallback` записывает
/// в `part.mesh.chord_error_m()` консервативную верхнюю границу `def.max(def_sent) + qe`,
/// не занижающую фактическое отклонение, переданное в CLI.
#[test]
fn ifcconvert_fallback_quantized_deflection_matches_chord_error_bound() -> TestResult {
    let temp = TempTestDir::new("quantized_deflection")?;
    let cache_dir = temp.path().join("cache");
    let log_path = temp.path().join("cli_args.log");
    let fixture_obj_path = temp.path().join("cube_fixture.obj");
    fs::write(&fixture_obj_path, SAMPLE_CUBE_OBJ)?;

    let stub = create_stub_script(
        temp.path(),
        "ifcconvert_quantized_def",
        &StubMode::Success {
            log_path: log_path.clone(),
            fixture_obj_path,
        },
    )?;
    let fallback = GatedFallback(IfcConvertFallback::try_new(
        &stub,
        &cache_dir,
        Duration::from_secs(10),
    )?);
    let payload: Arc<[u8]> = Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice());

    // Округление вверх `0.000_012_6 -> 0.000013`: итоговая `chord_error_m()` обязана
    // учитывать реально переданный в CLI аргумент `def_sent = 0.000013` (`>= 0.000013 - 1e-12`).
    let up_part = fallback.refine_to_mesh(&BrepRefineRequest {
        step_id: 512,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.000_012_6,
        minimal_ifc_bytes: Arc::clone(&payload),
    })?;
    let up_log = fs::read_to_string(&log_path)?;
    let up_args: Vec<&str> = up_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [_, _, _, _, _, up_def_arg, up_off_arg, up_ex_flag, up_ex_val] = up_args.as_slice() else {
        return Err(format!(
            "ожидалось ровно 9 аргументов (квантование вверх), получено {up_args:?}"
        )
        .into());
    };
    assert_eq_val(
        *up_def_arg,
        "0.000013",
        "переданный в CLI квантованный --mesher-linear-deflection (0.000_012_6 -> 0.000013)",
    )?;
    assert_eq_val(
        *up_off_arg,
        "--model-offset=0.000000;0.000000;0.000000",
        "нулевой --model-offset при проверке квантования deflection",
    )?;
    assert_eq_val(
        *up_ex_flag,
        "--exclude=entities",
        "аргумент #8 CLI при квантовании deflection",
    )?;
    assert_eq_val(
        *up_ex_val,
        "IfcVirtualElement",
        "аргумент #9 CLI при квантовании deflection",
    )?;
    ensure(
        up_part.mesh.chord_error_m() >= 0.000_013 - 1e-12,
        format!(
            "chord_error_m ({}) не должна быть ниже переданного в CLI 0.000013",
            up_part.mesh.chord_error_m()
        ),
    )?;
    assert_near(
        up_part.mesh.chord_error_m(),
        0.000_013,
        1e-12,
        "точная верхняя граница chord_error_m при округлении deflection вверх",
    )?;

    // Округление вниз `0.000_012_4 -> 0.000012`: `def.max(def_sent)` сохраняет исходный `0.000_012_4`.
    let down_part = fallback.refine_to_mesh(&BrepRefineRequest {
        step_id: 513,
        model_offset_rtc: DVec3::ZERO,
        linear_deflection_m: 0.000_012_4,
        minimal_ifc_bytes: payload,
    })?;
    let down_log = fs::read_to_string(&log_path)?;
    let down_args: Vec<&str> = down_log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [_, _, _, _, _, down_def_arg, _, _, _] = down_args.as_slice() else {
        return Err(format!(
            "ожидалось ровно 9 аргументов (квантование вниз), получено {down_args:?}"
        )
        .into());
    };
    assert_eq_val(
        *down_def_arg,
        "0.000012",
        "переданный в CLI квантованный --mesher-linear-deflection (0.000_012_4 -> 0.000012)",
    )?;
    assert_near(
        down_part.mesh.chord_error_m(),
        0.000_012_4,
        1e-12,
        "консервативная верхняя граница chord_error_m при округлении deflection вниз",
    )?;
    assert_dir_empty(
        &cache_dir,
        "очистка cache_dir после проверки квантования deflection",
    )
}

/// Регрессионный тест: конечный, но экстремальный `model_offset_rtc` (`1e304`, где `off * 1e6`
/// переполняется в `Inf`) отклоняется с `GeoError::InvalidGeometry` до создания `work_dir`
/// и запуска внешнего процесса, поэтому `cache_dir` не создаётся на диске.
#[test]
fn ifcconvert_fallback_rejects_extreme_finite_rtc_before_spawn() -> TestResult {
    // Временный корневой каталог теста; сам `cache_dir` внутри него не должен создаваться.
    let temp = TempTestDir::new("extreme_finite_rtc")?;
    let cache_dir = temp.path().join("cache");
    // Заведомо несуществующий бинарник: попытка `spawn` дала бы `ExternalFallback`, а не `InvalidGeometry`.
    let missing_bin = temp.path().join("missing_ifcconvert_binary");
    let fallback = IfcConvertFallback::try_new(&missing_bin, &cache_dir, Duration::from_secs(5))?;

    // Конечный сдвиг, для которого масштабирование `off * 1e6` при квантовании переполняется в `Inf`.
    let extreme_rtc_req = BrepRefineRequest {
        step_id: 514,
        model_offset_rtc: DVec3::new(1e304, 0.0, 0.0),
        linear_deflection_m: 0.001,
        minimal_ifc_bytes: Arc::from(b"ISO-10303-21;\nEND-ISO-10303-21;\n".as_slice()),
    };

    assert_invalid_geometry(
        fallback.refine_to_mesh(&extreme_rtc_req),
        "конечный экстремальный model_offset_rtc (1e304) в IfcConvertFallback",
    )?;
    ensure(
        !cache_dir.exists(),
        format!(
            "каталог cache_dir ({}) не должен создаваться при отказе валидации model_offset_rtc до spawn",
            cache_dir.display()
        ),
    )?;
    assert_dir_empty(
        &cache_dir,
        "отсутствие артефактов в cache_dir после отказа по экстремальному model_offset_rtc",
    )
}
