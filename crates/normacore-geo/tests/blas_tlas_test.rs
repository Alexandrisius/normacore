//! Комплексные интеграционные тесты подсистем `blas_codec`, `BlasStore`, `StoreyTable`,
//! `TlasTable`, `SpatialIndex`, `ClashMatrix`, `SelectionSet`, `PortTopology`
//! и `MacroTopologyGraph` крейта `normacore-geo`.

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{DQuat, DVec3};
use glamx::DPose3;
use normacore_core::{EntityId, GeometryQuality, ShardId};
use normacore_geo::{
    Aabb3, AnalyticPrimitive, AnalyticRefineSource, BLAS_FORMAT_VERSION, BLAS_MAGIC, BlasId,
    BlasMesh, BlasStore, ClashMatrix, ClashRule, DoorFillingLink, GeoElementKind, GeoError,
    INDEX_FORMAT_VERSION, INDEX_MAGIC, IngestDiagnostics, MAX_BLAS_UNCOMPRESSED_BYTES,
    MAX_INDEX_BYTES, MAX_INDEX_ENTRIES, MAX_PORT_NEIGHBORS_PER_ENDPOINT, MacroEdge, MacroNode,
    MacroTopologyGraph, MemoryBudget, PackIndexEntry, PortEndpoint, PortTopology, SelectionSet,
    ShardIngestOutput, SpaceBoundaryLink, SpatialIndex, StoreyId, StoreyInfo, StoreyTable,
    SystemId, TileCoord, TlasEntry, TlasPart, TlasPartKind, TlasTable, decode_blas, decode_index,
    encode_blas, encode_index,
};
use petgraph::visit::{EdgeRef, IntoEdgeReferences};
use rayon::prelude::*;
use roaring::RoaringBitmap;
use twox_hash::XxHash3_64;

/// Тип результата интеграционных тестов без `unwrap`/`expect`/`panic!`.
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Монотонный счётчик уникальных имён временных каталогов в рамках процесса.
static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// `RAII`-обёртка временного каталога в `std::env::temp_dir()` (`PID` + монотонный счётчик).
struct TempDir {
    /// Абсолютный путь к временному каталогу теста.
    path: PathBuf,
    /// Флаг уже выполненного явного удаления каталога.
    removed: bool,
}

impl TempDir {
    /// Создаёт новый уникальный временный каталог для дискового теста `BlasStore`.
    fn new(label: &str) -> Result<Self, std::io::Error> {
        let pid = std::process::id();
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir_name = format!("normacore_geo_blas_tlas_{pid}_{seq}_{label}");
        let path = std::env::temp_dir().join(dir_name);
        fs::create_dir_all(&path)?;
        Ok(Self {
            path,
            removed: false,
        })
    }

    /// Возвращает путь к временному каталогу.
    fn path(&self) -> &Path {
        &self.path
    }

    /// Явно удаляет каталог и возвращает `Result` `remove_dir_all` для проверки на Windows.
    fn remove_and_verify(mut self) -> Result<(), std::io::Error> {
        fs::remove_dir_all(&self.path)?;
        self.removed = true;
        Ok(())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.removed {
            BlasStore::drop_thread_handles();
            if self.path.exists() && fs::remove_dir_all(&self.path).is_ok() {
                self.removed = true;
            }
        }
    }
}

/// Описание сырого несжатого блока `NCBL` для негативных тестов декодера `decode_blas`.
struct RawNcblSpec<'a> {
    /// Сигнатура формата (нормально `BLAS_MAGIC`).
    magic: [u8; 4],
    /// Версия формата (нормально `BLAS_FORMAT_VERSION`).
    version: u16,
    /// Значение `chord_error_m` в заголовке.
    chord_error_m: f64,
    /// Вершины меша.
    vertices: &'a [DVec3],
    /// Треугольники меша.
    indices: &'a [[u32; 3]],
    /// Опорные сэмплы связных компонент.
    samples: &'a [DVec3],
    /// Дополнительный «мусорный» хвост для проверки контроля точной длины.
    trailing: &'a [u8],
}

/// Собирает сырой буфер формата `NCBL`, сжимает `zstd` и вычисляет валидный `XxHash3_64`.
fn compress_raw_ncbl(spec: &RawNcblSpec<'_>) -> Result<(Vec<u8>, u64), Box<dyn std::error::Error>> {
    let mut raw = Vec::new();
    raw.extend_from_slice(&spec.magic);
    raw.extend_from_slice(&spec.version.to_le_bytes());
    raw.extend_from_slice(&spec.chord_error_m.to_le_bytes());
    raw.extend_from_slice(&u32::try_from(spec.vertices.len())?.to_le_bytes());
    raw.extend_from_slice(&u32::try_from(spec.indices.len())?.to_le_bytes());
    raw.extend_from_slice(&u32::try_from(spec.samples.len())?.to_le_bytes());
    for &v in spec.vertices {
        raw.extend_from_slice(&v.x.to_le_bytes());
        raw.extend_from_slice(&v.y.to_le_bytes());
        raw.extend_from_slice(&v.z.to_le_bytes());
    }
    for &idx in spec.indices.iter().flatten() {
        raw.extend_from_slice(&idx.to_le_bytes());
    }
    for &s in spec.samples {
        raw.extend_from_slice(&s.x.to_le_bytes());
        raw.extend_from_slice(&s.y.to_le_bytes());
        raw.extend_from_slice(&s.z.to_le_bytes());
    }
    raw.extend_from_slice(spec.trailing);
    let checksum = XxHash3_64::oneshot(&raw);
    let compressed = zstd::bulk::compress(&raw, 3)?;
    Ok((compressed, checksum))
}

/// Проверяет побитовое равенство двух векторов `DVec3` без срабатывания `clippy::float_cmp`.
fn assert_vec3_bits_eq(actual: DVec3, expected: DVec3) {
    assert_eq!(actual.x.to_bits(), expected.x.to_bits());
    assert_eq!(actual.y.to_bits(), expected.y.to_bits());
    assert_eq!(actual.z.to_bits(), expected.z.to_bits());
}

/// Проверяет побитовое равенство двух ограничивающих параллелепипедов `Aabb3`.
fn assert_aabb_bits_eq(actual: Aabb3, expected: Aabb3) {
    assert_vec3_bits_eq(actual.min(), expected.min());
    assert_vec3_bits_eq(actual.max(), expected.max());
}

/// Проверяет приближённое равенство чисел `f64` в пределах допуска `eps`.
fn assert_f64_near(actual: f64, expected: f64, eps: f64) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= eps,
        "ожидалось {expected} ± {eps}, получено {actual} (разница {diff})"
    );
}

/// Строит куб (`8` вершин, `12` треугольников, `1` сэмпл) со сдвигом `origin` и ребром `size`.
fn cube_mesh(origin: DVec3, size: f64) -> (Vec<DVec3>, Vec<[u32; 3]>, Vec<DVec3>) {
    let x0 = origin.x;
    let y0 = origin.y;
    let z0 = origin.z;
    let x1 = x0 + size;
    let y1 = y0 + size;
    let z1 = z0 + size;
    let vertices = vec![
        DVec3::new(x0, y0, z0),
        DVec3::new(x1, y0, z0),
        DVec3::new(x1, y1, z0),
        DVec3::new(x0, y1, z0),
        DVec3::new(x0, y0, z1),
        DVec3::new(x1, y0, z1),
        DVec3::new(x1, y1, z1),
        DVec3::new(x0, y1, z1),
    ];
    let indices = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [2, 3, 7],
        [2, 7, 6],
        [1, 2, 6],
        [1, 6, 5],
        [3, 0, 4],
        [3, 4, 7],
    ];
    let samples = vec![vertices[0]];
    (vertices, indices, samples)
}

/// Строит компактный валидный тетраэдр (`4` вершины, `4` треугольника, `1` сэмпл) со сдвигом по X.
fn tetra_mesh(shift_x: f64) -> (Vec<DVec3>, Vec<[u32; 3]>, Vec<DVec3>) {
    let vertices = vec![
        DVec3::new(shift_x, 0.0, 0.0),
        DVec3::new(shift_x + 1.0, 0.0, 0.0),
        DVec3::new(shift_x, 1.0, 0.0),
        DVec3::new(shift_x, 0.0, 1.0),
    ];
    let indices = vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];
    let samples = vec![vertices[0]];
    (vertices, indices, samples)
}

/// Вершины, индексы и опорные точки компонент многокомпонентного тестового меша.
type MultiCubeGeometry = (Vec<DVec3>, Vec<[u32; 3]>, Vec<DVec3>);

/// Строит валидный 3-компонентный меш из непересекающихся кубов с уникальными дробными
/// координатами для надёжного превышения малого лимита pack-файла после сжатия `zstd`.
fn multi_cube_mesh(seed: u32) -> TestResult<MultiCubeGeometry> {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    let mut samples = Vec::with_capacity(3);
    for comp in 0u32..3 {
        let salt = f64::from(seed * 11 + comp * 3 + 1);
        let origin = DVec3::new(
            salt * 1.137_913_451,
            salt * 0.719_283_647 + f64::from(comp) * 2.318_471_293,
            salt * 0.431_827_365,
        );
        let size =
            0.613_928_471 + f64::from(comp) * 0.173_918_245 + f64::from(seed) * 0.031_415_926;
        let (cube_verts, cube_tris, cube_samples) = cube_mesh(origin, size);
        let base_idx = u32::try_from(vertices.len())?;
        vertices.extend(cube_verts);
        for tri in cube_tris {
            indices.push([tri[0] + base_idx, tri[1] + base_idx, tri[2] + base_idx]);
        }
        samples.extend(cube_samples);
    }
    Ok((vertices, indices, samples))
}

/// Создаёт `Aabb3` из координат минимального и максимального углов.
fn make_aabb(lo: [f64; 3], hi: [f64; 3]) -> Result<Aabb3, GeoError> {
    Aabb3::try_new(DVec3::from_array(lo), DVec3::from_array(hi))
}

/// Создаёт аналитическую часть `TlasPart` типа `Cuboid`, точно заполняющую `aabb`.
fn make_cuboid_part(aabb: Aabb3) -> Result<TlasPart, GeoError> {
    let half = aabb.extents() * 0.5;
    let prim = AnalyticPrimitive::try_cuboid(half)?;
    Ok(TlasPart {
        kind: TlasPartKind::Analytic(prim),
        world_pose: DPose3::from_translation(aabb.center()),
        world_aabb: aabb,
    })
}

/// Создаёт `TlasEntry` для элемента с заданными идентификатором, типом, `Aabb3` и этажом.
fn make_tlas_entry(
    entity_id: u32,
    kind: GeoElementKind,
    aabb: Aabb3,
    storey: StoreyId,
    system_id: Option<SystemId>,
) -> TlasEntry {
    TlasEntry {
        entity_id: EntityId(entity_id),
        quality: GeometryQuality::Exact,
        kind,
        pose: DPose3::from_translation(aabb.center()),
        aabb,
        storey,
        class_id: None,
        system_id,
        step_id: entity_id,
        part_offset: 0,
        part_count: 0,
    }
}

/// Создаёт базовое правило `ClashRule` с нулевыми допусками и отключёнными фильтрами.
fn make_clash_rule(name: &str, set_a: SelectionSet, set_b: SelectionSet) -> ClashRule {
    ClashRule {
        name: name.to_owned(),
        set_a,
        set_b,
        expansion_m: 0.0,
        finish_allowance_m: 0.0,
        ignore_connected_ports: false,
        ignore_aggregates: false,
        same_system_only: false,
    }
}

/// Собирает пустой `ShardIngestOutput` для конструирования многошардовых сценариев `TlasTable`.
fn empty_shard(shard_id: u16) -> ShardIngestOutput {
    ShardIngestOutput {
        shard_id: ShardId(shard_id),
        entries: Vec::new(),
        parts: Vec::new(),
        refine_sources: HashMap::new(),
        storeys: Vec::new(),
        port_edges: Vec::new(),
        port_endpoints: Vec::new(),
        aggregate_pairs: Vec::new(),
        space_boundaries: Vec::new(),
        door_fillings: Vec::new(),
        diagnostics: IngestDiagnostics::default(),
    }
}

// ============================================================================
// Раздел 1: Кодек `blas_codec` (18 тестов)
// ============================================================================

/// Проверяет полный цикл `encode_blas` / `decode_blas` на двукомпонентном меше.
#[test]
fn codec_encode_decode_blas_round_trip() -> TestResult {
    let (mut vertices, mut indices, mut samples) = cube_mesh(DVec3::ZERO, 1.0);
    let (verts_b, tris_b, samples_b) = cube_mesh(DVec3::new(5.0, 2.0, -1.5), 0.75);
    let base_idx = u32::try_from(vertices.len())?;
    vertices.extend(verts_b);
    for tri in tris_b {
        indices.push([tri[0] + base_idx, tri[1] + base_idx, tri[2] + base_idx]);
    }
    samples.extend(samples_b);

    let chord_err = 0.0025;
    let encoded = encode_blas(&vertices, &indices, chord_err, &samples)?;
    assert_ne!(encoded.compressed.len(), 0);

    let decoded = decode_blas(&encoded.compressed, encoded.raw_xxh3_64)?;
    assert_eq!(decoded.vertices().len(), vertices.len());
    for (&actual, &expected) in decoded.vertices().iter().zip(&vertices) {
        assert_vec3_bits_eq(actual, expected);
    }
    assert_eq!(decoded.indices(), indices.as_slice());
    assert_eq!(decoded.component_samples().len(), 2);
    for (&actual, &expected) in decoded.component_samples().iter().zip(&samples) {
        assert_vec3_bits_eq(actual, expected);
    }
    assert_eq!(decoded.chord_error_m().to_bits(), chord_err.to_bits());

    let expected_aabb = Aabb3::from_points(&vertices)?;
    assert_aabb_bits_eq(decoded.local_aabb(), expected_aabb);
    assert_aabb_bits_eq(decoded.world_aabb(&DPose3::IDENTITY)?, expected_aabb);
    assert!(decoded.estimated_bytes() > 0);
    Ok(())
}

/// Проверяет нормализацию `-0.0` в `+0.0` для `dedup_key_128`, `raw_xxh3_64` и `decode_blas`.
#[test]
fn codec_neg_zero_normalized_to_pos_zero() -> TestResult {
    let neg_verts = vec![
        DVec3::new(-0.0, -0.0, -0.0),
        DVec3::new(1.0, -0.0, -0.0),
        DVec3::new(-0.0, 1.0, -0.0),
        DVec3::new(-0.0, -0.0, 1.0),
    ];
    let pos_verts = vec![
        DVec3::new(0.0, 0.0, 0.0),
        DVec3::new(1.0, 0.0, 0.0),
        DVec3::new(0.0, 1.0, 0.0),
        DVec3::new(0.0, 0.0, 1.0),
    ];
    let tris = vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];
    let neg_samples = vec![DVec3::new(-0.0, -0.0, -0.0)];
    let pos_samples = vec![DVec3::new(0.0, 0.0, 0.0)];

    let enc_neg = encode_blas(&neg_verts, &tris, -0.0, &neg_samples)?;
    let enc_pos = encode_blas(&pos_verts, &tris, 0.0, &pos_samples)?;

    assert_eq!(enc_neg.dedup_key_128, enc_pos.dedup_key_128);
    assert_eq!(enc_neg.raw_xxh3_64, enc_pos.raw_xxh3_64);

    let decoded = decode_blas(&enc_neg.compressed, enc_neg.raw_xxh3_64)?;
    assert_eq!(decoded.chord_error_m().to_bits(), 0.0_f64.to_bits());
    assert_vec3_bits_eq(decoded.vertices()[0], DVec3::ZERO);
    assert_vec3_bits_eq(decoded.component_samples()[0], DVec3::ZERO);
    Ok(())
}

/// Проверяет, что разный `chord_error_m` при идентичной геометрии даёт разные `dedup_key_128`.
#[test]
fn codec_different_chord_error_gives_different_dedup_key() -> TestResult {
    let (verts, tris, samples) = tetra_mesh(0.0);
    let enc_exact = encode_blas(&verts, &tris, 0.0, &samples)?;
    let enc_approx = encode_blas(&verts, &tris, 0.002, &samples)?;

    assert_ne!(enc_exact.dedup_key_128, enc_approx.dedup_key_128);
    assert_ne!(enc_exact.raw_xxh3_64, enc_approx.raw_xxh3_64);
    Ok(())
}

/// Проверяет Fail-Closed отклонение при повреждении байта внутри сжатого `zstd`-блока.
#[test]
fn codec_decode_rejects_corrupted_compressed_byte() -> TestResult {
    let (verts, tris, samples) = cube_mesh(DVec3::ZERO, 1.0);
    let mut enc = encode_blas(&verts, &tris, 0.001, &samples)?;
    let mid = enc.compressed.len() / 2;
    enc.compressed[mid] ^= 0xFF;

    let Err(err) = decode_blas(&enc.compressed, enc.raw_xxh3_64) else {
        return Err("ожидалась ошибка при повреждённом сжатом байте".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет Fail-Closed отклонение при неверной ожидаемой контрольной сумме `expected_xxh3_64`.
#[test]
fn codec_decode_rejects_wrong_xxh3_checksum() -> TestResult {
    let (verts, tris, samples) = tetra_mesh(1.0);
    let enc = encode_blas(&verts, &tris, 0.0, &samples)?;

    let Err(err) = decode_blas(&enc.compressed, enc.raw_xxh3_64 ^ 1) else {
        return Err("ожидалась ошибка при неверной контрольной сумме xxh3".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет отклонение подменённой сигнатуры `BLAS_MAGIC` даже при валидных `zstd` и `xxh3`.
#[test]
fn codec_decode_rejects_invalid_magic() -> TestResult {
    let (verts, tris, samples) = tetra_mesh(0.0);
    let (compressed, hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: *b"BAD!",
        version: BLAS_FORMAT_VERSION,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &tris,
        samples: &samples,
        trailing: &[],
    })?;

    let Err(err) = decode_blas(&compressed, hash) else {
        return Err("ожидалась ошибка при неверной сигнатуре BLAS_MAGIC".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет отклонение неподдерживаемой версии формата `BLAS_FORMAT_VERSION`.
#[test]
fn codec_decode_rejects_unsupported_version() -> TestResult {
    let (verts, tris, samples) = tetra_mesh(0.0);
    let (compressed, hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION + 1,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &tris,
        samples: &samples,
        trailing: &[],
    })?;

    let Err(err) = decode_blas(&compressed, hash) else {
        return Err("ожидалась ошибка при неверной версии BLAS".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет отклонение блока `NCBL` с нулевым числом треугольников (`triangle_count == 0`).
#[test]
fn codec_decode_rejects_zero_triangles() -> TestResult {
    let (verts, _tris, samples) = tetra_mesh(0.0);
    let (compressed, hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &[],
        samples: &samples,
        trailing: &[],
    })?;

    let Err(err) = decode_blas(&compressed, hash) else {
        return Err("ожидалась ошибка при triangle_count == 0".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет отклонение блока `NCBL` с лишними байтами в хвосте (trailing garbage).
#[test]
fn codec_decode_rejects_trailing_garbage() -> TestResult {
    let (verts, tris, samples) = tetra_mesh(0.0);
    let (compressed, hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &tris,
        samples: &samples,
        trailing: &[0xDE, 0xAD, 0xBE, 0xEF],
    })?;

    let Err(err) = decode_blas(&compressed, hash) else {
        return Err("ожидалась ошибка при лишних байтах в конце блока".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет отклонение блока `NCBL` с индексом вершины треугольника вне диапазона.
#[test]
fn codec_decode_rejects_out_of_range_vertex_index() -> TestResult {
    let (verts, _tris, samples) = tetra_mesh(0.0);
    let bad_tris = [[0, 1, 99]];
    let (compressed, hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &bad_tris,
        samples: &samples,
        trailing: &[],
    })?;

    let Err(err) = decode_blas(&compressed, hash) else {
        return Err("ожидалась ошибка при выходе индекса вершины за диапазон".into());
    };
    assert!(matches!(err, GeoError::InvalidGeometry(_)));
    Ok(())
}

/// Проверяет отклонение блока `NCBL`, содержащего `NaN` в координатах вершин.
#[test]
fn codec_decode_rejects_nan_vertex_coordinates() -> TestResult {
    let (mut verts, tris, samples) = tetra_mesh(0.0);
    verts[2].y = f64::NAN;
    let (compressed, hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &tris,
        samples: &samples,
        trailing: &[],
    })?;

    let Err(err) = decode_blas(&compressed, hash) else {
        return Err("ожидалась ошибка при NaN в координатах вершин".into());
    };
    assert!(matches!(err, GeoError::InvalidGeometry(_)));
    Ok(())
}

/// Проверяет отклонение отрицательного `chord_error_m` и пустого списка `component_samples`.
#[test]
fn codec_decode_rejects_negative_chord_error_and_zero_samples() -> TestResult {
    let (verts, tris, samples) = tetra_mesh(0.0);

    let (neg_chord_buf, neg_chord_hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION,
        chord_error_m: -0.01,
        vertices: &verts,
        indices: &tris,
        samples: &samples,
        trailing: &[],
    })?;
    let Err(err_chord) = decode_blas(&neg_chord_buf, neg_chord_hash) else {
        return Err("ожидалась ошибка при отрицательном chord_error_m".into());
    };
    assert!(matches!(err_chord, GeoError::InvalidGeometry(_)));

    let (zero_samples_buf, zero_samples_hash) = compress_raw_ncbl(&RawNcblSpec {
        magic: BLAS_MAGIC,
        version: BLAS_FORMAT_VERSION,
        chord_error_m: 0.0,
        vertices: &verts,
        indices: &tris,
        samples: &[],
        trailing: &[],
    })?;
    let Err(err_samples) = decode_blas(&zero_samples_buf, zero_samples_hash) else {
        return Err("ожидалась ошибка при пустых component_samples".into());
    };
    assert!(matches!(err_samples, GeoError::CorruptedBlas(_)));
    Ok(())
}

/// Проверяет потоковую защиту от `zstd`-бомбы (`MAX_BLAS_UNCOMPRESSED_BYTES + 4096` нулей).
#[test]
fn codec_decode_blocks_zstd_bomb() -> TestResult {
    let bomb_raw = vec![0u8; MAX_BLAS_UNCOMPRESSED_BYTES + 4_096];
    let bomb_compressed = zstd::bulk::compress(&bomb_raw, 3)?;
    // Убеждаемся, что сжатая «бомба» действительно компактна (< 16 КБ).
    assert!(bomb_compressed.len() < 16 * 1024);

    let Err(err) = decode_blas(&bomb_compressed, 0) else {
        return Err("zstd-бомба должна быть отклонена лимитом распаковки".into());
    };
    assert!(matches!(
        err,
        GeoError::BlasDecompressLimit {
            max_bytes: MAX_BLAS_UNCOMPRESSED_BYTES
        }
    ));
    Ok(())
}

/// Проверяет валидацию входных данных в `encode_blas` до упаковки.
#[test]
fn codec_encode_blas_rejects_invalid_inputs() {
    let (verts, tris, samples) = tetra_mesh(0.0);

    assert!(matches!(
        encode_blas(&[], &tris, 0.0, &samples),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        encode_blas(&verts, &[], 0.0, &samples),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        encode_blas(&verts, &tris, -0.001, &samples),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        encode_blas(&verts, &tris, f64::NAN, &samples),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        encode_blas(&verts, &tris, 0.0, &[]),
        Err(GeoError::MeshTooManyComponents { actual: 0, .. })
    ));
    assert!(matches!(
        encode_blas(&verts, &[[0, 1, 77]], 0.0, &samples),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut nan_verts = verts;
    nan_verts[0].x = f64::INFINITY;
    assert!(matches!(
        encode_blas(&nan_verts, &tris, 0.0, &samples),
        Err(GeoError::InvalidGeometry(_))
    ));
}

/// Проверяет `encode_index` / `decode_index` round-trip для пустого и непустого индекса `NCIX`.
#[test]
fn codec_index_round_trip() -> TestResult {
    let empty_bytes = encode_index(&[])?;
    assert_eq!(decode_index(&empty_bytes)?.len(), 0);

    let entries = vec![
        PackIndexEntry {
            pack_id: 0,
            offset: 0,
            len: 128,
            xxh3_64: 0x1122_3344_5566_7788,
            dedup_key_128: 0x0102_0304_0506_0708_090A_0B0C_0D0E_0F10,
        },
        PackIndexEntry {
            pack_id: 1,
            offset: 65_536,
            len: 4_096,
            xxh3_64: 0xAABB_CCDD_EEFF_0011,
            dedup_key_128: 0xF0E0_D0C0_B0A0_9080_7060_5040_3020_1000,
        },
        PackIndexEntry {
            pack_id: 3,
            offset: 1_048_576,
            len: 512,
            xxh3_64: 42,
            dedup_key_128: 99_999,
        },
    ];
    let bytes = encode_index(&entries)?;
    let decoded = decode_index(&bytes)?;
    assert_eq!(decoded, entries);
    Ok(())
}

/// Проверяет отклонение индекса `NCIX` при повреждении контрольной суммы или усечении буфера.
#[test]
fn codec_index_rejects_corrupted_checksum_and_truncation() -> TestResult {
    let entries = vec![PackIndexEntry {
        pack_id: 0,
        offset: 10,
        len: 20,
        xxh3_64: 30,
        dedup_key_128: 40,
    }];
    let valid = encode_index(&entries)?;

    let mut bad_body = valid.clone();
    bad_body[12] ^= 0x01;
    assert!(matches!(
        decode_index(&bad_body),
        Err(GeoError::CorruptedBlas(_))
    ));

    let mut bad_tail = valid.clone();
    let last_idx = bad_tail.len() - 1;
    bad_tail[last_idx] ^= 0x80;
    assert!(matches!(
        decode_index(&bad_tail),
        Err(GeoError::CorruptedBlas(_))
    ));

    assert!(matches!(
        decode_index(&valid[..valid.len() - 5]),
        Err(GeoError::CorruptedBlas(_))
    ));
    assert!(matches!(
        decode_index(&valid[..4]),
        Err(GeoError::CorruptedBlas(_))
    ));
    Ok(())
}

/// Проверяет отклонение индекса `NCIX` с подменённым magic, неверной версией или лишними байтами.
#[test]
fn codec_index_rejects_invalid_magic_version_and_length() {
    // Собираем индекс с валидным хвостовым xxh3, но подменённым magic.
    let mut bad_magic = Vec::new();
    bad_magic.extend_from_slice(b"NOPE");
    bad_magic.extend_from_slice(&INDEX_FORMAT_VERSION.to_le_bytes());
    bad_magic.extend_from_slice(&0u32.to_le_bytes());
    bad_magic.extend_from_slice(&XxHash3_64::oneshot(&bad_magic).to_le_bytes());
    assert!(matches!(
        decode_index(&bad_magic),
        Err(GeoError::CorruptedBlas(_))
    ));

    // Индекс с валидным magic и xxh3, но неверной версией.
    let mut bad_ver = Vec::new();
    bad_ver.extend_from_slice(&INDEX_MAGIC);
    bad_ver.extend_from_slice(&(INDEX_FORMAT_VERSION + 2).to_le_bytes());
    bad_ver.extend_from_slice(&0u32.to_le_bytes());
    bad_ver.extend_from_slice(&XxHash3_64::oneshot(&bad_ver).to_le_bytes());
    assert!(matches!(
        decode_index(&bad_ver),
        Err(GeoError::CorruptedBlas(_))
    ));

    // Индекс с валидным magic, версией и xxh3, но лишним байтом в теле (count = 0, body > header).
    let mut bad_len = Vec::new();
    bad_len.extend_from_slice(&INDEX_MAGIC);
    bad_len.extend_from_slice(&INDEX_FORMAT_VERSION.to_le_bytes());
    bad_len.extend_from_slice(&0u32.to_le_bytes());
    bad_len.push(0xAA);
    bad_len.extend_from_slice(&XxHash3_64::oneshot(&bad_len).to_le_bytes());
    assert!(matches!(
        decode_index(&bad_len),
        Err(GeoError::CorruptedBlas(_))
    ));
}

/// Проверяет отклонение индекса `NCIX` при превышении `MAX_INDEX_BYTES` и `MAX_INDEX_ENTRIES`
/// до аллокации буфера записей `Vec::with_capacity`.
#[test]
fn codec_decode_index_rejects_oversized_bytes_and_entry_count() -> TestResult {
    // 1. Компактный подписанный заголовок `NCIX` с `count = MAX_INDEX_ENTRIES + 1`:
    // проверка лимита `count > MAX_INDEX_ENTRIES` срабатывает после `xxh3`, но ДО `Vec::with_capacity`.
    let oversized_count = u32::try_from(MAX_INDEX_ENTRIES + 1)?;
    let mut forged_header = Vec::with_capacity(18);
    forged_header.extend_from_slice(&INDEX_MAGIC);
    forged_header.extend_from_slice(&INDEX_FORMAT_VERSION.to_le_bytes());
    forged_header.extend_from_slice(&oversized_count.to_le_bytes());
    let checksum = XxHash3_64::oneshot(&forged_header);
    forged_header.extend_from_slice(&checksum.to_le_bytes());

    let Err(err_count) = decode_index(&forged_header) else {
        return Err("ожидалась ошибка BudgetExceeded при count = MAX_INDEX_ENTRIES + 1".into());
    };
    assert!(matches!(err_count, GeoError::BudgetExceeded(_)));

    // 2. Буфер длиннее `MAX_INDEX_BYTES` отклоняется немедленно на входе `decode_index`.
    let oversized_buf = vec![0u8; MAX_INDEX_BYTES + 1];
    let Err(err_bytes) = decode_index(&oversized_buf) else {
        return Err("ожидалась ошибка BudgetExceeded при длине > MAX_INDEX_BYTES".into());
    };
    assert!(matches!(err_bytes, GeoError::BudgetExceeded(_)));
    Ok(())
}

// ============================================================================
// Раздел 2: Хранилище `BlasStore` (14 тестов)
// ============================================================================

/// Проверяет вставку, дедупликацию (`-0.0` vs `+0.0`), `chord_error_m` и `BlasNotFound` в памяти.
#[test]
fn store_in_memory_insert_dedup_and_not_found() -> TestResult {
    let mut store = BlasStore::in_memory(MemoryBudget::default_workstation());
    assert!(store.is_empty());
    assert_eq!(store.len(), 0);
    assert_eq!(store.stats().pack_count, 0);

    let (verts_pos, tris, samples_pos) = tetra_mesh(0.0);
    let mut verts_neg = verts_pos.clone();
    verts_neg[0] = DVec3::new(-0.0, -0.0, -0.0);
    let samples_neg = vec![DVec3::new(-0.0, -0.0, -0.0)];

    let id0 = store.insert_mesh(&verts_pos, &tris, 0.0, &samples_pos)?;
    let id0_dup = store.insert_mesh(&verts_neg, &tris, -0.0, &samples_neg)?;
    assert_eq!(id0, BlasId(0));
    assert_eq!(id0_dup, id0);
    assert_eq!(store.len(), 1);
    assert!(!store.is_empty());

    let id1 = store.insert_mesh(&verts_pos, &tris, 0.005, &samples_pos)?;
    assert_eq!(id1, BlasId(1));
    assert_ne!(id1, id0);
    assert_eq!(store.len(), 2);

    let mesh0 = store.get(id0)?;
    let mesh1 = store.get(id1)?;
    assert_eq!(mesh0.chord_error_m().to_bits(), 0.0_f64.to_bits());
    assert_eq!(mesh1.chord_error_m().to_bits(), 0.005_f64.to_bits());

    let Err(err) = store.get(BlasId(999)) else {
        return Err("ожидалась ошибка GeoError::BlasNotFound(999)".into());
    };
    assert!(matches!(err, GeoError::BlasNotFound(999)));
    Ok(())
}

/// Проверяет вставку, дедупликацию и `BlasNotFound(999)` для дискового `BlasStore::open_dir`.
#[test]
fn store_open_dir_insert_dedup_and_not_found() -> TestResult {
    let dir = TempDir::new("open_dir_basic")?;
    let mut store = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation())?;
    assert!(store.is_empty());
    assert_eq!(store.stats().pack_count, 0);

    let (verts, tris, samples) = cube_mesh(DVec3::new(1.0, 2.0, 3.0), 2.0);
    let id0 = store.insert_mesh(&verts, &tris, 0.0, &samples)?;
    let id0_again = store.insert_mesh(&verts, &tris, -0.0, &samples)?;
    let id1 = store.insert_mesh(&verts, &tris, 0.002, &samples)?;
    assert_eq!(id0, id0_again);
    assert_ne!(id0, id1);
    assert_eq!(store.len(), 2);
    assert_eq!(store.stats().pack_count, 1);

    let mesh = store.get(id1)?;
    assert_eq!(mesh.vertices().len(), verts.len());
    assert_eq!(mesh.chord_error_m().to_bits(), 0.002_f64.to_bits());
    assert!(matches!(
        store.get(BlasId(999)),
        Err(GeoError::BlasNotFound(999))
    ));

    drop(store);
    BlasStore::drop_thread_handles();
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет дисковую персистентность `BlasStore`: `save_index` -> `drop` -> `open_dir` -> `get`.
#[test]
fn store_disk_persistence_reopen_and_dedup() -> TestResult {
    let dir = TempDir::new("disk_persist")?;
    let mut expected_meshes = Vec::new();
    let mut ids = Vec::new();

    {
        let mut store = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation())?;
        for idx in 0u32..5 {
            let (verts, tris, samples) = tetra_mesh(f64::from(idx) * 3.0);
            let chord = f64::from(idx) * 0.001;
            let id = store.insert_mesh(&verts, &tris, chord, &samples)?;
            ids.push(id);
            expected_meshes.push((verts, tris, samples, chord));
        }
        store.save_index()?;
    }
    BlasStore::drop_thread_handles();

    let mut reopened = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation())?;
    assert_eq!(reopened.len(), 5);
    assert_eq!(reopened.stats().total_templates, 5);
    assert_eq!(reopened.stats().pack_count, 1);

    for (idx, &id) in ids.iter().enumerate() {
        let mesh = reopened.get(id)?;
        let (exp_verts, exp_tris, exp_samples, exp_chord) = &expected_meshes[idx];
        assert_eq!(mesh.indices(), exp_tris.as_slice());
        assert_eq!(mesh.chord_error_m().to_bits(), exp_chord.to_bits());
        for (&actual, &expected) in mesh.vertices().iter().zip(exp_verts) {
            assert_vec3_bits_eq(actual, expected);
        }
        for (&actual, &expected) in mesh.component_samples().iter().zip(exp_samples) {
            assert_vec3_bits_eq(actual, expected);
        }
    }

    // Повторная вставка существующего шаблона должна вернуть прежний `BlasId` без роста `len()`.
    let (v2, t2, s2, c2) = &expected_meshes[2];
    let dup_id = reopened.insert_mesh(v2, t2, *c2, s2)?;
    assert_eq!(dup_id, ids[2]);
    assert_eq!(reopened.len(), 5);

    // Новая вставка после переоткрытия продолжает последовательность и сохраняется на диск.
    let (v_new, t_new, s_new) = tetra_mesh(100.0);
    let new_id = reopened.insert_mesh(&v_new, &t_new, 0.01, &s_new)?;
    assert_eq!(new_id, BlasId(5));
    reopened.save_index()?;
    drop(reopened);
    BlasStore::drop_thread_handles();

    let third = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation())?;
    assert_eq!(third.len(), 6);
    assert_eq!(
        third.get(BlasId(5))?.chord_error_m().to_bits(),
        0.01_f64.to_bits()
    );
    drop(third);
    BlasStore::drop_thread_handles();
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет Fail-Closed отказ `BlasStore::open_dir` при повреждённом файле `index.ncidx`.
#[test]
fn store_disk_reopen_rejects_corrupted_index() -> TestResult {
    let dir = TempDir::new("corrupted_idx")?;
    {
        let mut store = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation())?;
        let (verts, tris, samples) = tetra_mesh(0.0);
        store.insert_mesh(&verts, &tris, 0.0, &samples)?;
        store.save_index()?;
    }
    BlasStore::drop_thread_handles();

    let idx_path = dir.path().join("index.ncidx");
    let mut raw = fs::read(&idx_path)?;
    let mid = raw.len() / 2;
    raw[mid] ^= 0xFF;
    fs::write(&idx_path, &raw)?;

    let Err(err) = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation()) else {
        return Err("ожидалась ошибка CorruptedBlas при порче index.ncidx".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет Fail-Closed отказ `BlasStore::open_dir` при усечении файла `pack_0000.ncblas`.
#[test]
fn store_disk_reopen_rejects_truncated_pack() -> TestResult {
    let dir = TempDir::new("truncated_pack")?;
    {
        let mut store = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation())?;
        let (verts, tris, samples) = cube_mesh(DVec3::ZERO, 1.0);
        store.insert_mesh(&verts, &tris, 0.0, &samples)?;
        store.save_index()?;
    }
    BlasStore::drop_thread_handles();

    let pack_path = dir.path().join("pack_0000.ncblas");
    let mut file = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&pack_path)?;
    file.write_all(&[0u8])?;
    drop(file);

    let Err(err) = BlasStore::open_dir(dir.path(), MemoryBudget::default_workstation()) else {
        return Err("ожидалась ошибка CorruptedBlas при усечённом pack-файле".into());
    };
    assert!(matches!(err, GeoError::CorruptedBlas(_)));
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет работу адаптивного LRU-кэша по ограничению `max_entries` (2 шаблона из 10).
#[test]
fn store_lru_eviction_by_max_entries() -> TestResult {
    let budget = MemoryBudget::try_new(64 * 1024 * 1024, 2)?;
    let mut store = BlasStore::in_memory(budget);
    let mut ids = Vec::new();
    for idx in 0u32..10 {
        let (verts, tris, samples) = tetra_mesh(f64::from(idx));
        ids.push(store.insert_mesh(&verts, &tris, 0.0, &samples)?);
    }

    // Первый проход: 10 промахов и 8 вытеснений; в кэше остаются только последние 2.
    for &id in &ids {
        let _mesh = store.get(id)?;
    }
    // Повторное обращение к последним 2 шаблонам гарантированно попадает в кэш.
    let _hit_a = store.get(ids[8])?;
    let _hit_b = store.get(ids[9])?;

    let stats = store.stats();
    assert!(stats.hits >= 2);
    assert_eq!(stats.misses, 10);
    assert_eq!(stats.evictions, 8);
    assert!(stats.cached_entries <= budget.max_entries());
    assert!(stats.cached_bytes <= budget.max_bytes());
    Ok(())
}

/// Проверяет вытеснение LRU строго по лимиту памяти `max_bytes` при большом `max_entries`.
#[test]
fn store_lru_eviction_by_max_bytes() -> TestResult {
    let (probe_v, probe_t, probe_s) = tetra_mesh(0.0);
    let one_bytes = BlasMesh::try_from_parts(0.0, probe_v, probe_t, probe_s)?.estimated_bytes();
    let max_bytes = one_bytes * 2 + 16;
    let budget = MemoryBudget::try_new(max_bytes, 100)?;

    let mut store = BlasStore::in_memory(budget);
    let mut ids = Vec::new();
    for idx in 0u32..10 {
        let (verts, tris, samples) = tetra_mesh(f64::from(idx) * 2.0);
        ids.push(store.insert_mesh(&verts, &tris, 0.0, &samples)?);
    }

    for &id in &ids {
        let _mesh = store.get(id)?;
    }
    let _hit_a = store.get(ids[8])?;
    let _hit_b = store.get(ids[9])?;

    let stats = store.stats();
    assert!(stats.hits >= 2);
    assert_eq!(stats.misses, 10);
    assert_eq!(stats.evictions, 8);
    assert!(stats.cached_entries <= 2);
    assert!(stats.cached_bytes <= max_bytes);
    Ok(())
}

/// Проверяет краевой режим `MemoryBudget::try_new(0, 0)` (без кэширования и без зависания).
#[test]
fn store_lru_zero_budget_bypass() -> TestResult {
    let zero_budget = MemoryBudget::try_new(0, 0)?;
    let (verts, tris, samples) = cube_mesh(DVec3::ZERO, 1.0);

    // Режим в памяти.
    let mut mem_store = BlasStore::in_memory(zero_budget);
    let mem_id = mem_store.insert_mesh(&verts, &tris, 0.0, &samples)?;
    let m1 = mem_store.get(mem_id)?;
    let m2 = mem_store.get(mem_id)?;
    assert_eq!(m1.vertices().len(), verts.len());
    assert_eq!(m2.indices(), tris.as_slice());
    let mem_stats = mem_store.stats();
    assert_eq!(mem_stats.cached_entries, 0);
    assert_eq!(mem_stats.cached_bytes, 0);
    assert_eq!(mem_stats.hits, 0);
    assert_eq!(mem_stats.misses, 2);
    assert_eq!(mem_stats.evictions, 0);

    // Дисковый режим.
    let dir = TempDir::new("zero_budget")?;
    let mut disk_store = BlasStore::open_dir(dir.path(), zero_budget)?;
    let disk_id = disk_store.insert_mesh(&verts, &tris, 0.003, &samples)?;
    let d1 = disk_store.get(disk_id)?;
    assert_eq!(d1.chord_error_m().to_bits(), 0.003_f64.to_bits());
    assert_eq!(disk_store.stats().cached_entries, 0);
    assert_eq!(disk_store.stats().misses, 1);

    drop(disk_store);
    BlasStore::drop_thread_handles();
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет, что меш крупнее `max_bytes` возвращается `get()` без кэширования и вытеснений.
#[test]
fn store_lru_oversized_mesh_bypasses_cache() -> TestResult {
    let tiny_budget = MemoryBudget::try_new(64, 16)?;
    let mut store = BlasStore::in_memory(tiny_budget);
    let (verts, tris, samples) = cube_mesh(DVec3::ZERO, 2.0);
    let id = store.insert_mesh(&verts, &tris, 0.0, &samples)?;

    let mesh = store.get(id)?;
    assert!(mesh.estimated_bytes() > tiny_budget.max_bytes());
    assert_eq!(mesh.vertices().len(), verts.len());

    let stats = store.stats();
    assert_eq!(stats.cached_entries, 0);
    assert_eq!(stats.cached_bytes, 0);
    assert_eq!(stats.hits, 0);
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.evictions, 0);
    Ok(())
}

/// Проверяет, что повторное чтение обновляет LRU-позицию (вытесняется самый давний, а не FIFO).
#[test]
fn store_lru_touch_updates_recency() -> TestResult {
    let budget = MemoryBudget::try_new(16 * 1024 * 1024, 2)?;
    let mut store = BlasStore::in_memory(budget);
    let (v0, t0, s0) = tetra_mesh(0.0);
    let (v1, t1, s1) = tetra_mesh(1.0);
    let (v2, t2, s2) = tetra_mesh(2.0);
    let id0 = store.insert_mesh(&v0, &t0, 0.0, &s0)?;
    let id1 = store.insert_mesh(&v1, &t1, 0.0, &s1)?;
    let id2 = store.insert_mesh(&v2, &t2, 0.0, &s2)?;

    let _m0 = store.get(id0)?; // miss -> [id0]
    let _m1 = store.get(id1)?; // miss -> [id0, id1]
    let _m0_hit = store.get(id0)?; // hit  -> [id1, id0] (id0 стал свежее id1)
    let _m2 = store.get(id2)?; // miss -> вытесняет id1, остаётся [id0, id2]

    let hits_before = store.stats().hits;
    let _m0_still = store.get(id0)?; // обязан быть hit, т.к. id0 остался в кэше!
    assert_eq!(store.stats().hits, hits_before + 1);
    assert_eq!(store.stats().evictions, 1);
    Ok(())
}

/// Многопоточный стресс `rayon::par_iter()` по дисковому `BlasStore` (40 шаблонов, 2 000 чтений)
/// с жёстким LRU-бюджетом и проверкой чистого удаления `TempDir` на Windows.
#[test]
fn store_multithreaded_rayon_disk_stress_and_clean_windows_delete() -> TestResult {
    let dir = TempDir::new("rayon_stress")?;
    let (probe_v, probe_t, probe_s) = tetra_mesh(0.0);
    let one_bytes = BlasMesh::try_from_parts(0.0, probe_v, probe_t, probe_s)?.estimated_bytes();
    let max_entries = 4usize;
    let max_bytes = one_bytes * max_entries + 128;
    let budget = MemoryBudget::try_new(max_bytes, max_entries)?;

    let mut store = BlasStore::open_dir(dir.path(), budget)?;
    let mut expected = Vec::with_capacity(40);
    for idx in 0u32..40 {
        let shift = f64::from(idx) * 1.5;
        let chord = f64::from(idx) * 0.0005;
        let (verts, tris, samples) = tetra_mesh(shift);
        let id = store.insert_mesh(&verts, &tris, chord, &samples)?;
        assert_eq!(id, BlasId(idx));
        expected.push((verts, chord));
    }
    store.save_index()?;

    // Запускаем 2 000 параллельных чтений с горячими и холодными обращениями.
    (0u32..2_000)
        .into_par_iter()
        .try_for_each(|step| -> Result<(), String> {
            let tpl_idx = (step.wrapping_mul(17) + step / 7) % 40;
            let mesh = store
                .get(BlasId(tpl_idx))
                .map_err(|err| format!("ошибка чтения BLAS #{tpl_idx}: {err}"))?;
            let slot = usize::try_from(tpl_idx)
                .map_err(|err| format!("ошибка преобразования индекса: {err}"))?;
            let (exp_verts, exp_chord) = &expected[slot];
            if mesh.chord_error_m().to_bits() != exp_chord.to_bits() {
                return Err(format!("неверный chord_error_m для BLAS #{tpl_idx}"));
            }
            if mesh.vertices().len() != exp_verts.len() {
                return Err(format!("неверное число вершин для BLAS #{tpl_idx}"));
            }
            for (&actual, &exp) in mesh.vertices().iter().zip(exp_verts) {
                if actual.x.to_bits() != exp.x.to_bits()
                    || actual.y.to_bits() != exp.y.to_bits()
                    || actual.z.to_bits() != exp.z.to_bits()
                {
                    return Err(format!("побитовое расхождение вершин BLAS #{tpl_idx}"));
                }
            }
            Ok(())
        })?;

    let stats = store.stats();
    assert_eq!(stats.hits + stats.misses, 2_000);
    assert!(stats.misses > 0);
    assert!(stats.evictions > 0);
    assert!(stats.cached_entries <= max_entries);
    assert!(stats.cached_bytes <= max_bytes);

    drop(store);
    rayon::broadcast(|_| BlasStore::drop_thread_handles());
    BlasStore::drop_thread_handles();
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет `serde_json` round-trip для `MemoryBudget`.
#[test]
fn store_memory_budget_serde_round_trip() -> TestResult {
    for budget in [
        MemoryBudget::try_new(0, 0)?,
        MemoryBudget::try_new(1_048_576, 32)?,
        MemoryBudget::default_workstation(),
    ] {
        let json = serde_json::to_string(&budget)?;
        let decoded: MemoryBudget = serde_json::from_str(&json)?;
        assert_eq!(decoded, budget);
    }
    Ok(())
}

/// Проверяет ротацию pack-файлов по `open_dir_with_pack_limit`, ленивый `flush` `BufWriter`
/// при `get()` до `save_index()`, двойной атомарный `save_index()` на Windows и переоткрытие.
#[test]
fn store_disk_pack_rotation_lazy_flush_atomic_save_and_reopen() -> TestResult {
    let dir = TempDir::new("pack_rotation")?;
    let budget = MemoryBudget::default_workstation();
    let mut store = BlasStore::open_dir_with_pack_limit(dir.path(), budget, 512)?;

    let mut expected = Vec::with_capacity(4);
    let mut ids = Vec::with_capacity(4);
    for idx in 0u32..4 {
        let (verts, tris, samples) = multi_cube_mesh(idx)?;
        let chord = f64::from(idx) * 0.0015;
        let id = store.insert_mesh(&verts, &tris, chord, &samples)?;
        ids.push(id);
        expected.push((verts, tris, samples, chord));
    }

    assert!(store.stats().pack_count >= 2);
    assert!(dir.path().join("pack_0000.ncblas").exists());
    assert!(dir.path().join("pack_0001.ncblas").exists());

    // Чтение последнего меша ДО `save_index()` проверяет ленивый `flush` активного `BufWriter`.
    let &last_id = ids.last().ok_or("список идентификаторов BLAS пуст")?;
    let last_mesh = store.get(last_id)?;
    let (exp_last_verts, exp_last_tris, _exp_last_samples, exp_last_chord) = &expected[3];
    assert_eq!(last_mesh.indices(), exp_last_tris.as_slice());
    assert_eq!(
        last_mesh.chord_error_m().to_bits(),
        exp_last_chord.to_bits()
    );
    for (&actual, &exp) in last_mesh.vertices().iter().zip(exp_last_verts) {
        assert_vec3_bits_eq(actual, exp);
    }

    // Двойной `save_index()` подряд проверяет атомарную замену `index.ncidx.tmp -> index.ncidx`.
    store.save_index()?;
    store.save_index()?;
    assert!(dir.path().join("index.ncidx").exists());
    assert!(!dir.path().join("index.ncidx.tmp").exists());
    drop(store);

    // Переоткрытие штатным `open_dir` обязано прочитать все 4 шаблона из всех pack-файлов.
    let reopened = BlasStore::open_dir(dir.path(), budget)?;
    assert_eq!(reopened.len(), 4);
    assert!(reopened.stats().pack_count >= 2);
    for (slot, &id) in ids.iter().enumerate() {
        let mesh = reopened.get(id)?;
        let (exp_verts, exp_tris, exp_samples, exp_chord) = &expected[slot];
        assert_eq!(mesh.indices(), exp_tris.as_slice());
        assert_eq!(mesh.chord_error_m().to_bits(), exp_chord.to_bits());
        for (&actual, &exp) in mesh.vertices().iter().zip(exp_verts) {
            assert_vec3_bits_eq(actual, exp);
        }
        for (&actual, &exp) in mesh.component_samples().iter().zip(exp_samples) {
            assert_vec3_bits_eq(actual, exp);
        }
    }

    drop(reopened);
    dir.remove_and_verify()?;
    Ok(())
}

/// Проверяет, что `impl Drop for BlasStore` детерминированно закрывает все read-only файловые
/// хэндлы потоков `rayon` на Windows без ручного `rayon::broadcast` и `drop_thread_handles`.
#[test]
fn store_disk_drop_releases_windows_handles_without_manual_broadcast() -> TestResult {
    let dir = TempDir::new("drop_windows_handles")?;
    let dir_path = dir.path().to_path_buf();
    // Нулевой бюджет кэша гарантирует, что каждое параллельное чтение открывает pack-файл с диска.
    let zero_budget = MemoryBudget::try_new(0, 0)?;
    let mut store = BlasStore::open_dir(dir.path(), zero_budget)?;

    let mut expected_chords = Vec::with_capacity(8);
    for idx in 0u32..8 {
        let (verts, tris, samples) = cube_mesh(DVec3::new(f64::from(idx) * 2.0, 0.0, 0.0), 1.0);
        let chord = f64::from(idx) * 0.001;
        let id = store.insert_mesh(&verts, &tris, chord, &samples)?;
        assert_eq!(id, BlasId(idx));
        expected_chords.push(chord);
    }
    store.save_index()?;

    (0u32..200)
        .into_par_iter()
        .try_for_each(|step| -> Result<(), String> {
            let tpl = step % 8;
            let mesh = store
                .get(BlasId(tpl))
                .map_err(|err| format!("ошибка параллельного чтения BLAS #{tpl}: {err}"))?;
            let slot = usize::try_from(tpl)
                .map_err(|err| format!("ошибка преобразования индекса #{tpl}: {err}"))?;
            if mesh.chord_error_m().to_bits() != expected_chords[slot].to_bits() {
                return Err(format!("неверный chord_error_m для BLAS #{tpl}"));
            }
            Ok(())
        })?;

    assert_eq!(store.stats().misses, 200);
    // Освобождаем `BlasStore` БЕЗ ручного `rayon::broadcast(|_| BlasStore::drop_thread_handles())`.
    drop(store);
    dir.remove_and_verify()?;
    assert!(!dir_path.exists());
    Ok(())
}

// ============================================================================
// Раздел 3: Таблица этажей `StoreyTable` и `TlasTable` (9 тестов)
// ============================================================================

/// Проверяет сшивку этажей 2 шардов в пределах `±0.15 м`, разделение вне допуска и сортировку.
#[test]
fn storey_table_merges_within_tolerance_and_sorts() -> TestResult {
    let mut table = StoreyTable::default();
    // Регистрируем этажи Шарда 1 в произвольном порядке (6.00, 0.00, 3.00).
    let s2_a = table.register_or_merge("Этаж 3", 6.00)?;
    let s0_a = table.register_or_merge("Этаж 1", 0.00)?;
    let s1_a = table.register_or_merge("Этаж 2", 3.00)?;

    // Шард 2 с небольшими расхождениями отметок в пределах ±0.15 м.
    let s0_b = table.register_or_merge("AR Этаж 1", 0.10)?;
    let s1_b = table.register_or_merge("AR Этаж 2", 3.05)?;
    let s2_b = table.register_or_merge("AR Этаж 3", 6.00)?;

    assert_eq!(s0_a, s0_b);
    assert_eq!(s1_a, s1_b);
    assert_eq!(s2_a, s2_b);
    assert_eq!(table.storeys().len(), 3);

    // Проверяем строгую сортировку снизу вверх.
    let elevations: Vec<f64> = table.storeys().iter().map(|s| s.elevation_m).collect();
    assert_f64_near(elevations[0], 0.00, 1e-12);
    assert_f64_near(elevations[1], 3.00, 1e-12);
    assert_f64_near(elevations[2], 6.00, 1e-12);

    // Отметка с разницей 0.20 м (> 0.15 м) образует отдельный промежуточный этаж.
    let s_mezz = table.register_or_merge("Антресоль", 0.20)?;
    assert_ne!(s_mezz, s0_a);
    assert_eq!(table.storeys().len(), 4);
    assert_eq!(table.storey_above(s0_a).map(|s| s.id), Some(s_mezz));
    Ok(())
}

/// Проверяет `storey_above`, `z_interval_for` (`-∞..3.0`, `3.0..6.0`, `6.0..+∞`) и `storey_for_z`.
#[test]
fn storey_table_intervals_storey_above_and_storey_for_z() -> TestResult {
    let mut table = StoreyTable::default();
    let s0 = table.register_or_merge("Этаж 1", 0.00)?;
    let s1 = table.register_or_merge("Этаж 2", 3.00)?;
    let s2 = table.register_or_merge("Этаж 3", 6.00)?;

    assert_eq!(table.storey_above(s0).map(|s| s.id), Some(s1));
    assert_eq!(table.storey_above(s1).map(|s| s.id), Some(s2));
    assert_eq!(table.storey_above(s2), None);

    let (z0_min, z0_max) = table.z_interval_for(s0);
    assert_eq!(z0_min.to_bits(), f64::NEG_INFINITY.to_bits());
    assert_f64_near(z0_max, 3.00, 1e-12);

    let (z1_min, z1_max) = table.z_interval_for(s1);
    assert_f64_near(z1_min, 3.00, 1e-12);
    assert_f64_near(z1_max, 6.00, 1e-12);

    let (z2_min, z2_max) = table.z_interval_for(s2);
    assert_f64_near(z2_min, 6.00, 1e-12);
    assert_eq!(z2_max.to_bits(), f64::INFINITY.to_bits());

    // Фундамент, внутренние уровни, границы этажей и кровля.
    assert_eq!(table.storey_for_z(-2.0), s0);
    assert_eq!(table.storey_for_z(0.0), s0);
    assert_eq!(table.storey_for_z(2.999), s0);
    assert_eq!(table.storey_for_z(3.0), s1);
    assert_eq!(table.storey_for_z(5.999), s1);
    assert_eq!(table.storey_for_z(6.0), s2);
    assert_eq!(table.storey_for_z(15.0), s2);
    Ok(())
}

/// Проверяет отказ `StoreyTable::register_or_merge` на `NaN`/`Inf` и поведение пустой таблицы.
#[test]
fn storey_table_rejects_non_finite_and_empty_defaults() {
    let mut table = StoreyTable::default();
    assert_eq!(table.storey_for_z(12.0), StoreyId(0));
    let (z_lo, z_hi) = table.z_interval_for(StoreyId(0));
    assert_eq!(z_lo.to_bits(), f64::NEG_INFINITY.to_bits());
    assert_eq!(z_hi.to_bits(), f64::INFINITY.to_bits());
    assert!(table.get(StoreyId(0)).is_none());

    assert!(matches!(
        table.register_or_merge("bad_nan", f64::NAN),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        table.register_or_merge("bad_inf", f64::INFINITY),
        Err(GeoError::InvalidGeometry(_))
    ));
}

/// Проверяет `TlasTable::push_entry`, индексацию `parts_of` и `refine_source_of_part`.
#[test]
fn tlas_push_entry_parts_and_refine_sources() -> TestResult {
    let mut tlas = TlasTable::new();
    assert!(tlas.is_empty());

    let box_a0 = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 3.0])?;
    let box_a1 = make_aabb([1.0, 0.0, 0.0], [2.0, 1.0, 3.0])?;
    let parts_a = [make_cuboid_part(box_a0)?, make_cuboid_part(box_a1)?];
    let src_a = Arc::new(AnalyticRefineSource::CircularExtrusion {
        radius_m: 0.25,
        height_m: 3.0,
        start_angle: 0.0,
        sweep_angle: std::f64::consts::TAU,
        world_pose: DPose3::IDENTITY,
    });
    tlas.push_entry(
        make_tlas_entry(
            10,
            GeoElementKind::Column,
            box_a0.union(&box_a1),
            StoreyId(0),
            None,
        ),
        &parts_a,
        &[(1, Arc::clone(&src_a))],
    )?;

    let pipe_seg_0 = make_aabb([4.0, 0.0, 0.0], [5.0, 1.0, 1.0])?;
    let pipe_seg_1 = make_aabb([5.0, 0.0, 0.0], [6.0, 1.0, 1.0])?;
    let pipe_seg_2 = make_aabb([6.0, 0.0, 0.0], [7.0, 1.0, 1.0])?;
    let parts_b = [
        make_cuboid_part(pipe_seg_0)?,
        make_cuboid_part(pipe_seg_1)?,
        make_cuboid_part(pipe_seg_2)?,
    ];
    let src_b = Arc::new(AnalyticRefineSource::SweptArc {
        directrix_radius_m: 0.5,
        tube_radius_m: 0.05,
        start_angle: 0.0,
        sweep_angle: std::f64::consts::FRAC_PI_2,
        world_pose: DPose3::IDENTITY,
    });
    tlas.push_entry(
        make_tlas_entry(
            20,
            GeoElementKind::Pipe,
            pipe_seg_0.union(&pipe_seg_2),
            StoreyId(0),
            Some(SystemId(1)),
        ),
        &parts_b,
        &[(2, Arc::clone(&src_b))],
    )?;

    assert_eq!(tlas.len(), 2);
    assert!(!tlas.is_empty());
    assert_eq!(tlas.parts_pool().len(), 5);

    let entry_a = tlas.entry(EntityId(10)).ok_or("не найдена запись #10")?;
    assert_eq!(entry_a.part_offset, 0);
    assert_eq!(entry_a.part_count, 2);
    assert_eq!(tlas.parts_of(entry_a).len(), 2);
    assert!(tlas.refine_source_of_part(entry_a, 0).is_none());
    assert!(matches!(
        tlas.refine_source_of_part(entry_a, 1).map(Arc::as_ref),
        Some(AnalyticRefineSource::CircularExtrusion { .. })
    ));
    assert!(tlas.refine_source_of_part(entry_a, 2).is_none());

    let entry_b = tlas.entry(EntityId(20)).ok_or("не найдена запись #20")?;
    assert_eq!(entry_b.part_offset, 2);
    assert_eq!(entry_b.part_count, 3);
    assert_eq!(tlas.parts_of(entry_b).len(), 3);
    assert!(matches!(
        tlas.refine_source_of_part(entry_b, 2).map(Arc::as_ref),
        Some(AnalyticRefineSource::SweptArc { .. })
    ));
    assert!(tlas.entry(EntityId(999)).is_none());
    Ok(())
}

/// Проверяет отказ `TlasTable::push_entry` на дубликате `EntityId` и индексе `refine_source`.
#[test]
fn tlas_push_entry_rejects_duplicate_and_invalid_refine_idx() -> TestResult {
    let mut tlas = TlasTable::new();
    let aabb = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    let part = make_cuboid_part(aabb)?;
    let entry = make_tlas_entry(1, GeoElementKind::Wall, aabb, StoreyId(0), None);
    tlas.push_entry(entry, &[part], &[])?;

    // Дубликат EntityId(1) должен отклониться без изменения таблицы.
    assert!(matches!(
        tlas.push_entry(entry, &[part], &[]),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert_eq!(tlas.len(), 1);
    assert_eq!(tlas.parts_pool().len(), 1);

    // Невалидный локальный индекс refine_source (>= parts.len()).
    let src = Arc::new(AnalyticRefineSource::CircularExtrusion {
        radius_m: 0.2,
        height_m: 1.0,
        start_angle: 0.0,
        sweep_angle: 1.0,
        world_pose: DPose3::IDENTITY,
    });
    let entry2 = make_tlas_entry(2, GeoElementKind::Wall, aabb, StoreyId(0), None);
    assert!(matches!(
        tlas.push_entry(entry2, &[part], &[(5, src)]),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert_eq!(tlas.len(), 1);
    assert_eq!(tlas.parts_pool().len(), 1);
    Ok(())
}

/// Проверяет `from_shards`: ремаппинг `StoreyId`, сдвиг `part_offset` и ключей `refine_sources`.
#[test]
fn tlas_from_shards_remaps_storeys_offsets_and_refine_sources() -> TestResult {
    // Шард 0: этажи 0.00 и 3.00, 2 элемента, 3 части, refine_source на локальной части #2.
    let mut shard0 = empty_shard(0);
    shard0.storeys = vec![
        StoreyInfo {
            id: StoreyId(10),
            name: "КР-1".to_owned(),
            elevation_m: 0.00,
        },
        StoreyInfo {
            id: StoreyId(20),
            name: "КР-2".to_owned(),
            elevation_m: 3.00,
        },
    ];
    let p0 = make_cuboid_part(make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 3.0])?)?;
    let p1 = make_cuboid_part(make_aabb([1.0, 0.0, 0.0], [2.0, 1.0, 3.0])?)?;
    let p2 = make_cuboid_part(make_aabb([0.0, 0.0, 3.0], [2.0, 2.0, 3.3])?)?;
    shard0.parts = vec![p0, p1, p2];
    let mut e1 = make_tlas_entry(
        1,
        GeoElementKind::Column,
        p0.world_aabb.union(&p1.world_aabb),
        StoreyId(10),
        None,
    );
    e1.part_offset = 0;
    e1.part_count = 2;
    let mut e2 = make_tlas_entry(2, GeoElementKind::Slab, p2.world_aabb, StoreyId(20), None);
    e2.part_offset = 2;
    e2.part_count = 1;
    shard0.entries = vec![e1, e2];
    shard0.refine_sources.insert(
        2,
        Arc::new(AnalyticRefineSource::CircularExtrusion {
            radius_m: 0.3,
            height_m: 0.3,
            start_angle: 0.0,
            sweep_angle: std::f64::consts::PI,
            world_pose: DPose3::IDENTITY,
        }),
    );

    // Шард 1: этажи 0.10 (сшивка с 0.00), 3.05 (сшивка с 3.00) и 6.00 (новый), 2 элемента, 2 части.
    let mut shard1 = empty_shard(1);
    shard1.storeys = vec![
        StoreyInfo {
            id: StoreyId(100),
            name: "ОВ-1".to_owned(),
            elevation_m: 0.10,
        },
        StoreyInfo {
            id: StoreyId(200),
            name: "ОВ-2".to_owned(),
            elevation_m: 3.05,
        },
        StoreyInfo {
            id: StoreyId(300),
            name: "ОВ-3".to_owned(),
            elevation_m: 6.00,
        },
    ];
    let q0 = make_cuboid_part(make_aabb([2.0, 2.0, 0.5], [3.0, 2.5, 1.0])?)?;
    let q1 = make_cuboid_part(make_aabb([2.0, 2.0, 6.2], [3.0, 2.5, 6.7])?)?;
    shard1.parts = vec![q0, q1];
    let mut e3 = make_tlas_entry(
        3,
        GeoElementKind::Pipe,
        q0.world_aabb,
        StoreyId(100),
        Some(SystemId(5)),
    );
    e3.part_offset = 0;
    e3.part_count = 1;
    let mut e4 = make_tlas_entry(
        4,
        GeoElementKind::Pipe,
        q1.world_aabb,
        StoreyId(300),
        Some(SystemId(5)),
    );
    e4.part_offset = 1;
    e4.part_count = 1;
    shard1.entries = vec![e3, e4];
    shard1.refine_sources.insert(
        1,
        Arc::new(AnalyticRefineSource::SweptArc {
            directrix_radius_m: 0.4,
            tube_radius_m: 0.08,
            start_angle: 0.0,
            sweep_angle: std::f64::consts::FRAC_PI_2,
            world_pose: DPose3::IDENTITY,
        }),
    );

    let table = TlasTable::from_shards(vec![shard0, shard1])?;
    assert_eq!(table.len(), 4);
    assert_eq!(table.parts_pool().len(), 5);
    assert_eq!(table.storeys().storeys().len(), 3);

    let ge1 = table.entry(EntityId(1)).ok_or("нет записи #1")?;
    let ge2 = table.entry(EntityId(2)).ok_or("нет записи #2")?;
    let ge3 = table.entry(EntityId(3)).ok_or("нет записи #3")?;
    let ge4 = table.entry(EntityId(4)).ok_or("нет записи #4")?;

    // Шард 1 (0.10) ремаплен на тот же глобальный этаж, что и Шард 0 (0.00).
    assert_eq!(ge3.storey, ge1.storey);
    assert_ne!(ge4.storey, ge1.storey);
    assert_ne!(ge4.storey, ge2.storey);

    // Сдвиг part_offset Шарда 1 равен 3 (числу частей Шарда 0).
    assert_eq!(ge3.part_offset, 3);
    assert_eq!(ge4.part_offset, 4);
    assert_eq!(table.parts_of(ge3).len(), 1);
    assert_aabb_bits_eq(table.parts_of(ge3)[0].world_aabb, q0.world_aabb);
    assert_aabb_bits_eq(table.parts_of(ge4)[0].world_aabb, q1.world_aabb);

    // Ключи refine_sources сдвинулись вместе с parts_pool.
    assert!(matches!(
        table.refine_source_of_part(ge2, 0).map(Arc::as_ref),
        Some(AnalyticRefineSource::CircularExtrusion { .. })
    ));
    assert!(matches!(
        table.refine_source_of_part(ge4, 0).map(Arc::as_ref),
        Some(AnalyticRefineSource::SweptArc { .. })
    ));
    assert!(table.refine_source_of_part(ge3, 0).is_none());
    Ok(())
}

/// Проверяет атомарные отказы `append_shard` при дублях, выходе за `parts` и неконечных этажах.
#[test]
fn tlas_append_shard_rejects_invalid_shards_atomically() -> TestResult {
    let mut table = TlasTable::new();
    let box_ok = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    let part_ok = make_cuboid_part(box_ok)?;
    table.push_entry(
        make_tlas_entry(1, GeoElementKind::Wall, box_ok, StoreyId(0), None),
        &[part_ok],
        &[],
    )?;

    // 1. Дубликат EntityId из уже загруженной таблицы.
    let mut dup_shard = empty_shard(1);
    dup_shard.parts.push(part_ok);
    let mut e_dup = make_tlas_entry(1, GeoElementKind::Wall, box_ok, StoreyId(0), None);
    e_dup.part_count = 1;
    dup_shard.entries.push(e_dup);
    assert!(matches!(
        table.append_shard(dup_shard),
        Err(GeoError::InvalidGeometry(_))
    ));

    // 2. Диапазон частей выходит за `shard.parts`.
    let mut oob_parts = empty_shard(2);
    let mut e_oob = make_tlas_entry(2, GeoElementKind::Wall, box_ok, StoreyId(0), None);
    e_oob.part_offset = 0;
    e_oob.part_count = 3;
    oob_parts.entries.push(e_oob);
    assert!(matches!(
        table.append_shard(oob_parts),
        Err(GeoError::InvalidGeometry(_))
    ));

    // 3. Ключ `refine_sources` выходит за `shard.parts`.
    let mut oob_refine = empty_shard(3);
    oob_refine.parts.push(part_ok);
    oob_refine.refine_sources.insert(
        4,
        Arc::new(AnalyticRefineSource::CircularExtrusion {
            radius_m: 0.1,
            height_m: 1.0,
            start_angle: 0.0,
            sweep_angle: 1.0,
            world_pose: DPose3::IDENTITY,
        }),
    );
    assert!(matches!(
        table.append_shard(oob_refine),
        Err(GeoError::InvalidGeometry(_))
    ));

    // 4. Неконечная отметка этажа.
    let mut bad_storey = empty_shard(4);
    bad_storey.storeys.push(StoreyInfo {
        id: StoreyId(0),
        name: "NaN".to_owned(),
        elevation_m: f64::NAN,
    });
    assert!(matches!(
        table.append_shard(bad_storey),
        Err(GeoError::InvalidGeometry(_))
    ));

    // Таблица осталась в исходном неповреждённом состоянии.
    assert_eq!(table.len(), 1);
    assert_eq!(table.parts_pool().len(), 1);
    Ok(())
}

/// Проверяет валидацию `serde_json` для `PortEndpoint`, `MacroNode` и `MacroEdge`.
fn assert_serde_rejects_invalid_topology_contracts() -> TestResult {
    let valid_ep = PortEndpoint {
        entity_id: EntityId(1),
        position: DVec3::new(1.0, 2.0, 3.0),
        axis: Some(DVec3::X),
        system_id: Some(SystemId(7)),
    };
    assert_eq!(
        serde_json::from_str::<PortEndpoint>(&serde_json::to_string(&valid_ep)?)?,
        valid_ep
    );
    let bad_ep_pos = PortEndpoint {
        position: DVec3::new(f64::NAN, 0.0, 0.0),
        ..valid_ep
    };
    let bad_ep_axis = PortEndpoint {
        axis: Some(DVec3::new(0.0, f64::NAN, 0.0)),
        ..valid_ep
    };
    assert!(serde_json::from_str::<PortEndpoint>(&serde_json::to_string(&bad_ep_pos)?).is_err());
    assert!(serde_json::from_str::<PortEndpoint>(&serde_json::to_string(&bad_ep_axis)?).is_err());

    let valid_node = MacroNode::Door {
        entity_id: EntityId(9),
        storey: StoreyId(0),
        clear_width_m: 0.9,
    };
    assert_eq!(
        serde_json::from_str::<MacroNode>(&serde_json::to_string(&valid_node)?)?,
        valid_node
    );
    let bad_nodes = [
        MacroNode::Storey {
            storey: StoreyId(0),
            elevation_m: f64::NAN,
        },
        MacroNode::Door {
            entity_id: EntityId(10),
            storey: StoreyId(0),
            clear_width_m: 0.0,
        },
        MacroNode::Door {
            entity_id: EntityId(11),
            storey: StoreyId(0),
            clear_width_m: -0.9,
        },
        MacroNode::StairFlight {
            entity_id: EntityId(12),
            from_storey: StoreyId(0),
            to_storey: StoreyId(1),
            slope_length_3d_m: 0.0,
        },
        MacroNode::StairFlight {
            entity_id: EntityId(13),
            from_storey: StoreyId(0),
            to_storey: StoreyId(1),
            slope_length_3d_m: -3.5,
        },
    ];
    for bad_node in bad_nodes {
        assert!(serde_json::from_str::<MacroNode>(&serde_json::to_string(&bad_node)?).is_err());
    }

    let valid_edge = MacroEdge::VerticalOverlap {
        overlap_area_m2: 12.5,
    };
    assert_eq!(
        serde_json::from_str::<MacroEdge>(&serde_json::to_string(&valid_edge)?)?,
        valid_edge
    );
    let bad_edges = [
        MacroEdge::DoorPortal {
            door_entity: EntityId(20),
            clear_width_m: 0.0,
        },
        MacroEdge::DoorPortal {
            door_entity: EntityId(21),
            clear_width_m: -0.5,
        },
        MacroEdge::DoorPortal {
            door_entity: EntityId(22),
            clear_width_m: f64::NAN,
        },
        MacroEdge::StairConnection {
            slope_length_3d_m: 0.0,
        },
        MacroEdge::StairConnection {
            slope_length_3d_m: -1.2,
        },
        MacroEdge::VerticalOverlap {
            overlap_area_m2: 0.0,
        },
        MacroEdge::VerticalOverlap {
            overlap_area_m2: -4.0,
        },
    ];
    for bad_edge in bad_edges {
        assert!(serde_json::from_str::<MacroEdge>(&serde_json::to_string(&bad_edge)?).is_err());
    }
    Ok(())
}

/// Проверяет сшивку к ближайшему этажу в `StoreyTable` и валидацию инвариантов `serde_json`
/// для `StoreyTable`, `PortEndpoint`, `MacroNode` и `MacroEdge`.
#[test]
fn storey_table_merges_nearest_and_serde_validates_invariants() -> TestResult {
    let mut table = StoreyTable::default();
    let storey_zero = table.register_or_merge("Отметка 0.00", 0.0)?;
    let storey_quarter = table.register_or_merge("Отметка 0.25", 0.25)?;
    assert_ne!(storey_zero, storey_quarter);

    // `0.18` и `0.14` ближе к `0.25` (при `0.14` оба этажа в пределах `±0.15 м`), `0.07` и `0.11` — к `0.0`.
    assert_eq!(
        table.register_or_merge("Отметка 0.18", 0.18)?,
        storey_quarter
    );
    assert_eq!(
        table.register_or_merge("Отметка 0.14", 0.14)?,
        storey_quarter
    );
    assert_eq!(table.register_or_merge("Отметка 0.07", 0.07)?, storey_zero);
    assert_eq!(table.register_or_merge("Отметка 0.11", 0.11)?, storey_zero);
    assert_eq!(table.storeys().len(), 2);

    // Валидный `StoreyTable` проходит `serde_json` round-trip.
    let valid_table_json = serde_json::to_string(&table)?;
    let decoded_table: StoreyTable = serde_json::from_str(&valid_table_json)?;
    assert_eq!(decoded_table, table);

    // `StoreyTable` отклоняет неотсортированные этажи, дубликат `StoreyId` и `NaN`.
    let unsorted_json = r#"{"storeys":[{"id":0,"name":"Верх","elevation_m":3.0},{"id":1,"name":"Низ","elevation_m":0.0}]}"#;
    let duplicate_id_json = r#"{"storeys":[{"id":0,"name":"А","elevation_m":0.0},{"id":0,"name":"Б","elevation_m":3.0}]}"#;
    let nan_token_json = r#"{"storeys":[{"id":0,"name":"NaN","elevation_m":NaN}]}"#;
    let nan_null_json = r#"{"storeys":[{"id":0,"name":"Null","elevation_m":null}]}"#;
    for bad_json in [
        unsorted_json,
        duplicate_id_json,
        nan_token_json,
        nan_null_json,
    ] {
        assert!(serde_json::from_str::<StoreyTable>(bad_json).is_err());
    }

    assert_serde_rejects_invalid_topology_contracts()
}

/// Проверяет отказ `TlasTable::push_entry`/`append_shard` на ненормированном кватернионе
/// и отрицательном `chord_error_m`, а также переиспользование буфера `SpatialIndex::query_aabb_into`.
#[test]
fn tlas_rejects_unnormalized_pose_and_negative_chord_error_and_query_into() -> TestResult {
    let mut tlas = TlasTable::new();
    let box_valid = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    let part_valid = make_cuboid_part(box_valid)?;
    tlas.push_entry(
        make_tlas_entry(1, GeoElementKind::Wall, box_valid, StoreyId(0), None),
        &[part_valid],
        &[],
    )?;

    let mut bad_pose = DPose3::IDENTITY;
    bad_pose.rotation = DQuat::from_xyzw(1.0, 2.0, 3.0, 4.0);
    let bad_pose_part = TlasPart {
        world_pose: bad_pose,
        ..part_valid
    };
    let neg_chord_part = TlasPart {
        kind: TlasPartKind::Mesh {
            blas_id: BlasId(0),
            chord_error_m: -0.001,
        },
        world_pose: DPose3::IDENTITY,
        world_aabb: box_valid,
    };

    // `push_entry` отклоняет ненормированный кватернион записи/части и отрицательный `chord_error_m`.
    let mut bad_entry = make_tlas_entry(2, GeoElementKind::Wall, box_valid, StoreyId(0), None);
    bad_entry.pose = bad_pose;
    assert!(matches!(
        tlas.push_entry(bad_entry, &[part_valid], &[]),
        Err(GeoError::InvalidGeometry(_))
    ));
    let ok_entry = make_tlas_entry(3, GeoElementKind::Wall, box_valid, StoreyId(0), None);
    assert!(matches!(
        tlas.push_entry(ok_entry, &[bad_pose_part], &[]),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        tlas.push_entry(ok_entry, &[neg_chord_part], &[]),
        Err(GeoError::InvalidGeometry(_))
    ));

    // `append_shard` атомарно отклоняет те же нарушения без порчи таблицы.
    let mut shard_bad_entry = empty_shard(1);
    shard_bad_entry.parts.push(part_valid);
    bad_entry.part_count = 1;
    shard_bad_entry.entries.push(bad_entry);
    assert!(matches!(
        tlas.append_shard(shard_bad_entry),
        Err(GeoError::InvalidGeometry(_))
    ));

    for (shard_id, bad_part) in [(2u16, bad_pose_part), (3u16, neg_chord_part)] {
        let mut shard = empty_shard(shard_id);
        shard.parts.push(bad_part);
        let mut entry = make_tlas_entry(
            u32::from(shard_id) + 10,
            GeoElementKind::Pipe,
            box_valid,
            StoreyId(0),
            None,
        );
        entry.part_count = 1;
        shard.entries.push(entry);
        assert!(matches!(
            tlas.append_shard(shard),
            Err(GeoError::InvalidGeometry(_))
        ));
    }

    assert_eq!(tlas.len(), 1);
    assert_eq!(tlas.parts_pool().len(), 1);

    // Добавляем второй валидный элемент и проверяем переиспользование буфера `query_aabb_into`.
    let box_far = make_aabb([10.0, 0.0, 0.0], [11.0, 1.0, 1.0])?;
    tlas.push_entry(
        make_tlas_entry(2, GeoElementKind::Column, box_far, StoreyId(0), None),
        &[make_cuboid_part(box_far)?],
        &[],
    )?;
    let index = SpatialIndex::build(&tlas)?;

    let mut reusable = vec![EntityId(999), EntityId(888)];
    index.query_aabb_into(
        &make_aabb([-0.5, -0.5, -0.5], [1.5, 1.5, 1.5])?,
        &mut reusable,
    );
    assert_eq!(reusable, vec![EntityId(1)]);

    index.query_aabb_into(
        &make_aabb([9.5, -0.5, -0.5], [11.5, 1.5, 1.5])?,
        &mut reusable,
    );
    assert_eq!(reusable, vec![EntityId(2)]);

    index.query_aabb_into(
        &make_aabb([50.0, 50.0, 50.0], [51.0, 51.0, 51.0])?,
        &mut reusable,
    );
    assert_eq!(reusable, Vec::<EntityId>::new());
    Ok(())
}

// ============================================================================
// Раздел 4: Пространственный индекс `SpatialIndex` (7 тестов)
// ============================================================================

/// Проверяет нарезку 120-метрового стояка (`segment_count >= 12`) и локальность `query_aabb`.
#[test]
fn spatial_index_splits_120m_riser_and_localizes_queries() -> TestResult {
    let mut tlas = TlasTable::new();
    let riser_box = make_aabb([5.0, 5.0, 0.0], [5.2, 5.2, 120.0])?;
    let riser_part = make_cuboid_part(riser_box)?;
    tlas.push_entry(
        make_tlas_entry(
            42,
            GeoElementKind::Pipe,
            riser_box,
            StoreyId(0),
            Some(SystemId(1)),
        ),
        &[riser_part],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    assert!(index.segment_count() >= 12);

    // Локальный запрос на высоте Z = 30 м находит стояк ровно один раз.
    let hit_30m = index.query_aabb(&make_aabb([4.8, 4.8, 29.5], [5.4, 5.4, 30.5])?);
    assert_eq!(hit_30m, vec![EntityId(42)]);

    // Далёкий по XY запрос на той же высоте Z = 30 м стояк не находит.
    let miss_xy = index.query_aabb(&make_aabb([20.0, 20.0, 29.5], [22.0, 22.0, 30.5])?);
    assert_eq!(miss_xy.len(), 0);

    // Запрос выше кровли стояка (Z = 122..125 м) на тех же XY пуст.
    let miss_z = index.query_aabb(&make_aabb([4.8, 4.8, 122.0], [5.4, 5.4, 125.0])?);
    assert_eq!(miss_z.len(), 0);
    Ok(())
}

/// Проверяет, что `query_tile_with_halo` не фильтрует `entry.storey` и ловит межэтажную коллизию.
#[test]
fn spatial_index_tile_with_halo_catches_cross_storey_column() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let s1 = tlas.storeys_mut().register_or_merge("Этаж 2", 3.0)?;
    let _s2 = tlas.storeys_mut().register_or_merge("Этаж 3", 6.0)?;

    // Колонна числится на этаже 0, но пронизывает плиту и доходит до Z = 4.2 м (этаж 1).
    let col_box = make_aabb([2.0, 2.0, 0.0], [2.4, 2.4, 4.2])?;
    tlas.push_entry(
        make_tlas_entry(1, GeoElementKind::Column, col_box, s0, None),
        &[make_cuboid_part(col_box)?],
        &[],
    )?;
    // Плита этажа 1 на Z = 3.0..3.3 м.
    let slab_box = make_aabb([0.0, 0.0, 3.0], [8.0, 8.0, 3.3])?;
    tlas.push_entry(
        make_tlas_entry(2, GeoElementKind::Slab, slab_box, s1, None),
        &[make_cuboid_part(slab_box)?],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    let tile_s1 = TileCoord {
        storey: s1,
        tx: 0,
        ty: 0,
    };
    let found = index.query_tile_with_halo(tile_s1, 10.0, 0.1, tlas.storeys())?;
    assert_eq!(found, vec![EntityId(1), EntityId(2)]);
    Ok(())
}

/// Проверяет, что `query_tile_with_halo` ловит фундамент (`z = -1.5 м`) и кровлю (`z = 15 м`).
#[test]
fn spatial_index_tile_with_halo_catches_sub_ground_and_roof_elements() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let s1 = tlas.storeys_mut().register_or_merge("Этаж 2", 3.0)?;
    let s2 = tlas.storeys_mut().register_or_merge("Этаж 3", 6.0)?;

    let foundation_box = make_aabb([1.0, 1.0, -2.0], [3.0, 3.0, -1.5])?;
    tlas.push_entry(
        make_tlas_entry(10, GeoElementKind::Slab, foundation_box, s0, None),
        &[make_cuboid_part(foundation_box)?],
        &[],
    )?;
    let roof_box = make_aabb([1.0, 1.0, 14.5], [3.0, 3.0, 15.5])?;
    tlas.push_entry(
        make_tlas_entry(20, GeoElementKind::Slab, roof_box, s2, None),
        &[make_cuboid_part(roof_box)?],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    let hit_s0 = index.query_tile_with_halo(
        TileCoord {
            storey: s0,
            tx: 0,
            ty: 0,
        },
        10.0,
        0.0,
        tlas.storeys(),
    )?;
    assert_eq!(hit_s0, vec![EntityId(10)]);

    let hit_s1 = index.query_tile_with_halo(
        TileCoord {
            storey: s1,
            tx: 0,
            ty: 0,
        },
        10.0,
        0.0,
        tlas.storeys(),
    )?;
    assert_eq!(hit_s1.len(), 0);

    let hit_s2 = index.query_tile_with_halo(
        TileCoord {
            storey: s2,
            tx: 0,
            ty: 0,
        },
        10.0,
        0.0,
        tlas.storeys(),
    )?;
    assert_eq!(hit_s2, vec![EntityId(20)]);
    Ok(())
}

/// Проверяет влияние ширины охранной полосы `halo_m` на захват элемента за границей тайла.
#[test]
fn spatial_index_tile_with_halo_respects_halo_margin() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let border_box = make_aabb([10.3, 2.0, 0.5], [10.6, 2.5, 1.5])?;
    tlas.push_entry(
        make_tlas_entry(7, GeoElementKind::Wall, border_box, s0, None),
        &[make_cuboid_part(border_box)?],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    let tile = TileCoord {
        storey: s0,
        tx: 0,
        ty: 0,
    };
    let narrow = index.query_tile_with_halo(tile, 10.0, 0.1, tlas.storeys())?;
    assert_eq!(narrow.len(), 0);

    let wide = index.query_tile_with_halo(tile, 10.0, 0.5, tlas.storeys())?;
    assert_eq!(wide, vec![EntityId(7)]);
    Ok(())
}

/// Проверяет детерминизм, сортировку и дедупликацию `EntityId` при многочастных элементах.
#[test]
fn spatial_index_deterministic_sorted_deduplicated_multi_part() -> TestResult {
    let mut tlas = TlasTable::new();
    let b1 = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    let b2 = make_aabb([1.0, 0.0, 0.0], [2.0, 1.0, 1.0])?;
    let b3 = make_aabb([2.0, 0.0, 0.0], [3.0, 1.0, 1.0])?;
    // Вставляем ID в обратном порядке (30, 10, 20), причём у #30 три части и у #20 длинный профиль.
    tlas.push_entry(
        make_tlas_entry(30, GeoElementKind::Wall, b1.union(&b3), StoreyId(0), None),
        &[
            make_cuboid_part(b1)?,
            make_cuboid_part(b2)?,
            make_cuboid_part(b3)?,
        ],
        &[],
    )?;
    let pipe_box = make_aabb([0.0, 0.2, 0.2], [35.0, 0.4, 0.4])?;
    tlas.push_entry(
        make_tlas_entry(20, GeoElementKind::Pipe, pipe_box, StoreyId(0), None),
        &[make_cuboid_part(pipe_box)?],
        &[],
    )?;
    tlas.push_entry(
        make_tlas_entry(10, GeoElementKind::Column, b1, StoreyId(0), None),
        &[make_cuboid_part(b1)?],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    let query = make_aabb([-1.0, -1.0, -1.0], [40.0, 5.0, 5.0])?;
    let first = index.query_aabb(&query);
    let second = index.query_aabb(&query);

    assert_eq!(first, vec![EntityId(10), EntityId(20), EntityId(30)]);
    assert_eq!(first, second);
    Ok(())
}

/// Проверяет валидацию некорректных параметров `tile_size_m` и `halo_m` в `query_tile_with_halo`.
#[test]
fn spatial_index_validates_tile_and_halo_parameters() -> TestResult {
    let tlas = TlasTable::new();
    let index = SpatialIndex::build(&tlas)?;
    let tile = TileCoord {
        storey: StoreyId(0),
        tx: 0,
        ty: 0,
    };

    for bad_tile in [0.0, -10.0, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            index.query_tile_with_halo(tile, bad_tile, 0.1, tlas.storeys()),
            Err(GeoError::InvalidGeometry(_))
        ));
    }
    for bad_halo in [-0.1, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            index.query_tile_with_halo(tile, 10.0, bad_halo, tlas.storeys()),
            Err(GeoError::InvalidGeometry(_))
        ));
    }
    Ok(())
}

/// Проверяет, что `Failed`-элемент без частей (`part_count == 0`) индексируется по `entry.aabb`.
#[test]
fn spatial_index_indexes_zero_part_failed_entry() -> TestResult {
    let mut tlas = TlasTable::new();
    let failed_box = make_aabb([3.0, 3.0, 1.0], [4.0, 4.0, 2.0])?;
    let mut entry = make_tlas_entry(55, GeoElementKind::Other, failed_box, StoreyId(0), None);
    entry.quality = GeometryQuality::Failed;
    tlas.push_entry(entry, &[], &[])?;

    let index = SpatialIndex::build(&tlas)?;
    assert_eq!(index.segment_count(), 1);
    let hits = index.query_aabb(&make_aabb([3.5, 3.5, 1.2], [3.8, 3.8, 1.8])?);
    assert_eq!(hits, vec![EntityId(55)]);
    Ok(())
}

// ============================================================================
// Раздел 5: Матрица проверок `ClashMatrix` и `SelectionSet` (12 тестов)
// ============================================================================

/// Проверяет все теоретико-множественные операции и запросы `SelectionSet`.
#[test]
fn selection_set_boolean_operations_and_queries() {
    let mut empty = SelectionSet::new();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert!(empty.insert(EntityId(5)));
    assert!(!empty.insert(EntityId(5)));
    assert!(empty.contains(EntityId(5)));
    assert_eq!(empty.len(), 1);

    let set_a = SelectionSet::from_entities([EntityId(1), EntityId(2), EntityId(3)]);
    let mut raw_bm = RoaringBitmap::new();
    raw_bm.insert(2);
    raw_bm.insert(3);
    raw_bm.insert(4);
    let set_b = SelectionSet::from_bitmap(raw_bm);

    let uni = set_a.union(&set_b);
    assert_eq!(uni.len(), 4);
    for id in [1, 2, 3, 4] {
        assert!(uni.contains(EntityId(id)));
    }

    let inter = set_a.intersect(&set_b);
    assert_eq!(inter.len(), 2);
    assert!(inter.contains(EntityId(2)));
    assert!(inter.contains(EntityId(3)));
    assert!(!inter.contains(EntityId(1)));

    let diff = set_a.difference(&set_b);
    assert_eq!(diff.len(), 1);
    assert!(diff.contains(EntityId(1)));
    assert!(!diff.contains(EntityId(2)));
}

/// Проверяет инвариант «ровно 1 раз на пару» на границах тайлов для `expansion_m == 0.0`.
#[test]
fn clash_matrix_exact_once_across_tile_boundaries_zero_expansion() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let _s1 = tlas.storeys_mut().register_or_merge("Этаж 2", 3.0)?;

    // Пара (1, 2) охватывает стык 4 тайлов вокруг (10.0, 10.0) и границу этажей Z = 3.0.
    let box_1 = make_aabb([8.0, 8.0, 2.0], [12.0, 12.0, 4.0])?;
    let box_2 = make_aabb([9.0, 9.0, 2.5], [11.0, 11.0, 3.5])?;
    // Пара (3, 4) пересекается прямо вдоль границы X = 10.0.
    let box_3 = make_aabb([9.5, 1.0, 0.5], [10.5, 2.0, 1.5])?;
    let box_4 = make_aabb([9.8, 1.2, 0.8], [10.8, 1.8, 1.2])?;

    for (id, aabb) in [(1, box_1), (2, box_2), (3, box_3), (4, box_4)] {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Wall, aabb, s0, None),
            &[make_cuboid_part(aabb)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let mut matrix = ClashMatrix::new(10.0)?;
    let set_a = SelectionSet::from_entities([EntityId(1), EntityId(3)]);
    let set_b = SelectionSet::from_entities([EntityId(2), EntityId(4)]);
    matrix.add_rule(make_clash_rule("нулевой_допуск", set_a, set_b))?;

    let mut counts: HashMap<(EntityId, EntityId), usize> = HashMap::new();
    matrix.for_each_tile_candidate_pairs(&tlas, &index, &topology, |_tile, pairs| {
        for &pair in pairs {
            assert!(pair.0 < pair.1);
            *counts.entry(pair).or_insert(0) += 1;
        }
    })?;

    assert_eq!(counts.len(), 2);
    assert_eq!(counts.get(&(EntityId(1), EntityId(2))), Some(&1));
    assert_eq!(counts.get(&(EntityId(3), EntityId(4))), Some(&1));
    Ok(())
}

/// Проверяет инвариант «ровно 1 раз на пару» при `expansion_m == 0.50 м` для разнесённых `AABB`.
#[test]
fn clash_matrix_exact_once_with_positive_expansion_across_tile_border() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    // Элементы #1 и #2 разнесены на 0.30 м по разные стороны границы X = 10.0:
    // сырые AABB не пересекаются, но расширенные на 0.25 м пересекаются на [9.90, 10.10].
    let a_box = make_aabb([9.35, 2.0, 0.5], [9.85, 3.0, 1.5])?;
    let b_box = make_aabb([10.15, 2.0, 0.5], [10.65, 3.0, 1.5])?;
    assert!(!a_box.intersects(&b_box));

    // Элемент #3 отстоит от #1 на 0.60 м (> 0.50 м) — не должен попасть.
    let far_box = make_aabb([10.45, 2.0, 0.5], [11.0, 3.0, 1.5])?;

    // Элементы #4 и #5 разнесены на 0.45 м через границу Y = 10.0.
    let c_box = make_aabb([3.0, 9.20, 0.5], [4.0, 9.75, 1.5])?;
    let d_box = make_aabb([3.0, 10.20, 0.5], [4.0, 10.80, 1.5])?;
    assert!(!c_box.intersects(&d_box));

    for (id, aabb) in [(1, a_box), (2, b_box), (3, far_box), (4, c_box), (5, d_box)] {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Pipe, aabb, s0, None),
            &[make_cuboid_part(aabb)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let mut matrix = ClashMatrix::new(10.0)?;
    let mut rule = make_clash_rule(
        "зазор_500мм",
        SelectionSet::from_entities([EntityId(1), EntityId(4)]),
        SelectionSet::from_entities([EntityId(2), EntityId(3), EntityId(5)]),
    );
    rule.expansion_m = 0.50;
    matrix.add_rule(rule)?;

    let mut counts: HashMap<(EntityId, EntityId), usize> = HashMap::new();
    matrix.for_each_tile_candidate_pairs(&tlas, &index, &topology, |_tile, pairs| {
        for &pair in pairs {
            *counts.entry(pair).or_insert(0) += 1;
        }
    })?;

    assert_eq!(counts.len(), 2);
    assert_eq!(counts.get(&(EntityId(1), EntityId(2))), Some(&1));
    assert_eq!(counts.get(&(EntityId(4), EntityId(5))), Some(&1));
    assert!(!counts.contains_key(&(EntityId(1), EntityId(3))));
    Ok(())
}

/// Проверяет суммирование допусков `expansion_m + finish_allowance_m`.
#[test]
fn clash_matrix_finish_allowance_combines_with_expansion() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    let a_box = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    let near_box = make_aabb([1.30, 0.0, 0.0], [2.0, 1.0, 1.0])?; // зазор 0.30 м <= 0.35 м
    let far_box = make_aabb([1.40, 0.0, 0.0], [2.0, 1.0, 1.0])?; // зазор 0.40 м > 0.35 м
    for (id, aabb) in [(1, a_box), (2, near_box), (3, far_box)] {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Wall, aabb, s0, None),
            &[make_cuboid_part(aabb)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let mut matrix = ClashMatrix::new(10.0)?;
    let mut rule = make_clash_rule(
        "отделка",
        SelectionSet::from_entities([EntityId(1)]),
        SelectionSet::from_entities([EntityId(2), EntityId(3)]),
    );
    rule.expansion_m = 0.20;
    rule.finish_allowance_m = 0.15;
    matrix.add_rule(rule)?;

    let pairs = matrix.collect_candidate_pairs(&tlas, &index, &topology)?;
    assert_eq!(pairs, vec![(EntityId(1), EntityId(2))]);
    Ok(())
}

/// Проверяет симметричность `(set_a, set_b)` и `(set_b, set_a)` в `ClashMatrix`.
#[test]
fn clash_matrix_symmetry_and_sorted_unique_collect() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    let boxes = [
        (10, make_aabb([9.5, 1.0, 0.0], [10.2, 2.0, 1.0])?),
        (2, make_aabb([10.4, 1.0, 0.0], [11.0, 2.0, 1.0])?),
        (7, make_aabb([9.8, 1.5, 0.0], [10.5, 2.5, 1.0])?),
        (4, make_aabb([10.0, 1.2, 0.0], [10.8, 1.8, 1.0])?),
    ];
    for (id, aabb) in boxes {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Beam, aabb, s0, None),
            &[make_cuboid_part(aabb)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let set_a = SelectionSet::from_entities([EntityId(10), EntityId(7)]);
    let set_b = SelectionSet::from_entities([EntityId(2), EntityId(7), EntityId(4)]);

    let mut matrix_fwd = ClashMatrix::new(10.0)?;
    let mut rule_fwd = make_clash_rule("ab", set_a.clone(), set_b.clone());
    rule_fwd.expansion_m = 0.50;
    matrix_fwd.add_rule(rule_fwd)?;

    let mut matrix_rev = ClashMatrix::new(10.0)?;
    let mut rule_rev = make_clash_rule("ba", set_b, set_a);
    rule_rev.expansion_m = 0.50;
    matrix_rev.add_rule(rule_rev)?;

    let mut tiles_fwd: BTreeMap<TileCoord, Vec<(EntityId, EntityId)>> = BTreeMap::new();
    matrix_fwd.for_each_tile_candidate_pairs(&tlas, &index, &topology, |tile, pairs| {
        tiles_fwd.insert(tile, pairs.to_vec());
    })?;

    let mut tiles_rev: BTreeMap<TileCoord, Vec<(EntityId, EntityId)>> = BTreeMap::new();
    matrix_rev.for_each_tile_candidate_pairs(&tlas, &index, &topology, |tile, pairs| {
        tiles_rev.insert(tile, pairs.to_vec());
    })?;

    assert_eq!(tiles_fwd, tiles_rev);

    let collected_fwd = matrix_fwd.collect_candidate_pairs(&tlas, &index, &topology)?;
    let collected_rev = matrix_rev.collect_candidate_pairs(&tlas, &index, &topology)?;
    assert_eq!(collected_fwd, collected_rev);
    assert_ne!(collected_fwd.len(), 0);
    // Проверяем строгую отсортированность и уникальность.
    for win in collected_fwd.windows(2) {
        assert!(win[0] < win[1]);
    }
    Ok(())
}

/// Проверяет самопересечение `set_a == set_b`: 0 петель `(x, x)` и ровно `C(5, 2) = 10` пар.
#[test]
fn clash_matrix_self_clash_no_self_pairs() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let shared = make_aabb([0.0, 0.0, 0.0], [2.0, 2.0, 2.0])?;
    let ids = [
        EntityId(1),
        EntityId(2),
        EntityId(3),
        EntityId(4),
        EntityId(5),
    ];
    for id in ids {
        tlas.push_entry(
            make_tlas_entry(id.0, GeoElementKind::Duct, shared, s0, None),
            &[make_cuboid_part(shared)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let all = SelectionSet::from_entities(ids);
    let mut matrix = ClashMatrix::new(10.0)?;
    matrix.add_rule(make_clash_rule("самопроверка", all.clone(), all))?;

    let pairs = matrix.collect_candidate_pairs(&tlas, &index, &topology)?;
    assert_eq!(pairs.len(), 10);
    for &(a, b) in &pairs {
        assert!(a < b);
    }
    Ok(())
}

/// Проверяет фильтрацию агрегированных пар `ignore_aggregates` из `IfcRelAggregates`.
#[test]
fn clash_matrix_ignores_aggregates_when_enabled() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let box_all = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    for id in [1, 2, 3] {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Stair, box_all, s0, None),
            &[make_cuboid_part(box_all)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let mut topology = PortTopology::default();
    topology.add_aggregate_pair(EntityId(1), EntityId(2));

    let set_a = SelectionSet::from_entities([EntityId(1)]);
    let set_b = SelectionSet::from_entities([EntityId(2), EntityId(3)]);

    let mut m_keep = ClashMatrix::new(10.0)?;
    m_keep.add_rule(make_clash_rule("keep", set_a.clone(), set_b.clone()))?;
    assert_eq!(
        m_keep.collect_candidate_pairs(&tlas, &index, &topology)?,
        vec![(EntityId(1), EntityId(2)), (EntityId(1), EntityId(3))]
    );

    let mut m_ignore = ClashMatrix::new(10.0)?;
    let mut rule = make_clash_rule("ignore", set_a, set_b);
    rule.ignore_aggregates = true;
    m_ignore.add_rule(rule)?;
    assert_eq!(
        m_ignore.collect_candidate_pairs(&tlas, &index, &topology)?,
        vec![(EntityId(1), EntityId(3))]
    );
    Ok(())
}

/// Проверяет `ignore_connected_ports` для явных и геометрических стыков одной системы.
#[test]
fn clash_matrix_ignores_connected_ports_explicit_and_geometric() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let overlap = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    // #1-#2: явный стык; #3-#4: геометрический стык одной системы; #5-#6: чужие трубы.
    let specs = [
        (1, Some(SystemId(1))),
        (2, Some(SystemId(1))),
        (3, Some(SystemId(2))),
        (4, Some(SystemId(2))),
        (5, Some(SystemId(3))),
        (6, Some(SystemId(4))),
    ];
    for (id, sys) in specs {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Pipe, overlap, s0, sys),
            &[make_cuboid_part(overlap)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let mut topology = PortTopology::new(0.02)?;
    topology.add_explicit_connection(EntityId(1), EntityId(2));
    topology.build_endpoint_index(vec![
        PortEndpoint {
            entity_id: EntityId(3),
            position: DVec3::new(0.5, 0.5, 0.5),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(2)),
        },
        PortEndpoint {
            entity_id: EntityId(4),
            position: DVec3::new(0.505, 0.5, 0.5),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(2)),
        },
        PortEndpoint {
            entity_id: EntityId(5),
            position: DVec3::new(0.5, 0.5, 0.5),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(3)),
        },
        PortEndpoint {
            entity_id: EntityId(6),
            position: DVec3::new(0.5, 0.5, 0.5),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(4)),
        },
    ])?;

    let set_a = SelectionSet::from_entities([EntityId(1), EntityId(3), EntityId(5)]);
    let set_b = SelectionSet::from_entities([EntityId(2), EntityId(4), EntityId(6)]);

    let mut matrix = ClashMatrix::new(10.0)?;
    let mut rule = make_clash_rule("порты", set_a, set_b);
    rule.ignore_connected_ports = true;
    matrix.add_rule(rule)?;

    let pairs = matrix.collect_candidate_pairs(&tlas, &index, &topology)?;
    assert!(!pairs.contains(&(EntityId(1), EntityId(2))));
    assert!(!pairs.contains(&(EntityId(3), EntityId(4))));
    assert!(pairs.contains(&(EntityId(5), EntityId(6))));
    Ok(())
}

/// Проверяет `same_system_only` (только пары с одинаковым `Some(SystemId)`, `None` исключён).
#[test]
fn clash_matrix_same_system_only_filtering() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let overlap = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    for (id, sys) in [
        (1, Some(SystemId(10))),
        (2, Some(SystemId(10))),
        (3, Some(SystemId(20))),
        (4, None),
        (5, None),
    ] {
        tlas.push_entry(
            make_tlas_entry(id, GeoElementKind::Pipe, overlap, s0, sys),
            &[make_cuboid_part(overlap)?],
            &[],
        )?;
    }

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let all = SelectionSet::from_entities([
        EntityId(1),
        EntityId(2),
        EntityId(3),
        EntityId(4),
        EntityId(5),
    ]);

    let mut matrix = ClashMatrix::new(10.0)?;
    let mut rule = make_clash_rule("одна_система", all.clone(), all);
    rule.same_system_only = true;
    matrix.add_rule(rule)?;

    let pairs = matrix.collect_candidate_pairs(&tlas, &index, &topology)?;
    assert_eq!(pairs, vec![(EntityId(1), EntityId(2))]);
    Ok(())
}

/// Проверяет дедупликацию одной и той же пары между несколькими правилами `ClashMatrix`.
#[test]
fn clash_matrix_deduplicates_pairs_across_multiple_rules() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let box_a = make_aabb([0.0, 0.0, 0.0], [1.0, 1.0, 1.0])?;
    let box_b = make_aabb([0.5, 0.5, 0.5], [1.5, 1.5, 1.5])?;
    tlas.push_entry(
        make_tlas_entry(1, GeoElementKind::Wall, box_a, s0, None),
        &[make_cuboid_part(box_a)?],
        &[],
    )?;
    tlas.push_entry(
        make_tlas_entry(2, GeoElementKind::Pipe, box_b, s0, None),
        &[make_cuboid_part(box_b)?],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let set_a = SelectionSet::from_entities([EntityId(1)]);
    let set_b = SelectionSet::from_entities([EntityId(2)]);

    let mut matrix = ClashMatrix::new(10.0)?;
    matrix.add_rule(make_clash_rule("rule_1", set_a.clone(), set_b.clone()))?;
    matrix.add_rule(make_clash_rule("rule_2", set_a, set_b))?;

    let mut emitted = 0usize;
    matrix.for_each_tile_candidate_pairs(&tlas, &index, &topology, |_tile, pairs| {
        emitted += pairs.len();
    })?;
    assert_eq!(emitted, 1);
    Ok(())
}

/// Проверяет валидацию некорректного `tile_size_m` и отрицательных/неконечных допусков `ClashRule`.
#[test]
fn clash_matrix_rejects_invalid_tile_size_and_rule_margins() -> TestResult {
    for bad_size in [0.0, -5.0, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            ClashMatrix::new(bad_size),
            Err(GeoError::InvalidGeometry(_))
        ));
    }

    let mut matrix = ClashMatrix::new(10.0)?;
    let empty = SelectionSet::new();

    let mut bad_exp = make_clash_rule("neg_exp", empty.clone(), empty.clone());
    bad_exp.expansion_m = -0.1;
    assert!(matches!(
        matrix.add_rule(bad_exp),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut nan_exp = make_clash_rule("nan_exp", empty.clone(), empty.clone());
    nan_exp.expansion_m = f64::NAN;
    assert!(matches!(
        matrix.add_rule(nan_exp),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut bad_fin = make_clash_rule("neg_fin", empty.clone(), empty.clone());
    bad_fin.finish_allowance_m = -0.01;
    assert!(matches!(
        matrix.add_rule(bad_fin),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut inf_fin = make_clash_rule("inf_fin", empty.clone(), empty);
    inf_fin.finish_allowance_m = f64::INFINITY;
    assert!(matches!(
        matrix.add_rule(inf_fin),
        Err(GeoError::InvalidGeometry(_))
    ));
    Ok(())
}

/// Проверяет точный расчёт отрицательных координат тайла `(tx = -2, ty = -3)` в `ClashMatrix`.
#[test]
fn clash_matrix_negative_tile_coordinates_handled_cleanly() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let box_a = make_aabb([-15.5, -25.5, 0.0], [-14.5, -24.5, 1.0])?;
    let box_b = make_aabb([-15.2, -25.2, 0.2], [-14.8, -24.8, 0.8])?;
    tlas.push_entry(
        make_tlas_entry(1, GeoElementKind::Beam, box_a, s0, None),
        &[make_cuboid_part(box_a)?],
        &[],
    )?;
    tlas.push_entry(
        make_tlas_entry(2, GeoElementKind::Pipe, box_b, s0, None),
        &[make_cuboid_part(box_b)?],
        &[],
    )?;

    let index = SpatialIndex::build(&tlas)?;
    let topology = PortTopology::default();
    let mut matrix = ClashMatrix::new(10.0)?;
    matrix.add_rule(make_clash_rule(
        "отрицательные_тайлы",
        SelectionSet::from_entities([EntityId(1)]),
        SelectionSet::from_entities([EntityId(2)]),
    ))?;

    let mut owner_tiles = Vec::new();
    matrix.for_each_tile_candidate_pairs(&tlas, &index, &topology, |tile, pairs| {
        assert_eq!(pairs, &[(EntityId(1), EntityId(2))]);
        owner_tiles.push(tile);
    })?;

    assert_eq!(
        owner_tiles,
        vec![TileCoord {
            storey: s0,
            tx: -2,
            ty: -3,
        }]
    );
    Ok(())
}

// ============================================================================
// Раздел 6: Топология `PortTopology` и `MacroTopologyGraph` (12 тестов)
// ============================================================================

/// Проверяет явные стыки `add_explicit_connection`, дедупликацию и отсортированный `neighbors`.
#[test]
fn port_topology_explicit_connections_and_sorted_neighbors() {
    let mut topo = PortTopology::default();
    topo.add_explicit_connection(EntityId(10), EntityId(5));
    topo.add_explicit_connection(EntityId(10), EntityId(2));
    topo.add_explicit_connection(EntityId(10), EntityId(8));
    topo.add_explicit_connection(EntityId(5), EntityId(10)); // дубликат в обратном порядке
    topo.add_explicit_connection(EntityId(10), EntityId(10)); // самосоединение игнорируется

    assert!(topo.are_connected(EntityId(5), EntityId(10)));
    assert!(topo.are_connected(EntityId(10), EntityId(5)));
    assert!(!topo.are_connected(EntityId(10), EntityId(10)));
    assert!(!topo.are_connected(EntityId(2), EntityId(8)));
    assert_eq!(
        topo.neighbors(EntityId(10)),
        &[EntityId(2), EntityId(5), EntityId(8)]
    );
    assert_eq!(topo.neighbors(EntityId(999)).len(), 0);
}

/// Проверяет геометрический fallback одной `system_id` и строгую изоляцию разных `system_id`.
#[test]
fn port_topology_geometric_fallback_same_system_vs_different_systems() -> TestResult {
    let mut topo = PortTopology::new(0.02)?;
    topo.build_endpoint_index(vec![
        PortEndpoint {
            entity_id: EntityId(1),
            position: DVec3::new(1.0, 2.0, 3.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(1)),
        },
        PortEndpoint {
            entity_id: EntityId(2),
            position: DVec3::new(1.015, 2.0, 3.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(1)),
        },
        // Совпадающая точка, но другая инженерная система — НЕ должна соединяться!
        PortEndpoint {
            entity_id: EntityId(3),
            position: DVec3::new(1.0, 2.0, 3.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(2)),
        },
        // Совпадающая точка, но `system_id: None` — НЕ должна соединяться!
        PortEndpoint {
            entity_id: EntityId(4),
            position: DVec3::new(1.0, 2.0, 3.0),
            axis: Some(DVec3::X),
            system_id: None,
        },
        // Та же система, но дистанция 0.05 м > 0.02 м — НЕ должна соединяться!
        PortEndpoint {
            entity_id: EntityId(5),
            position: DVec3::new(1.05, 2.0, 3.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(1)),
        },
    ])?;

    assert!(topo.are_connected(EntityId(1), EntityId(2)));
    assert!(!topo.are_connected(EntityId(1), EntityId(3)));
    assert!(!topo.are_connected(EntityId(2), EntityId(3)));
    assert!(!topo.are_connected(EntityId(1), EntityId(4)));
    assert!(!topo.are_connected(EntityId(1), EntityId(5)));
    Ok(())
}

/// Проверяет соосность на внешнем кольце (`0.5 * tol < d <= tol`) и тройники (`d <= 0.5 * tol`).
#[test]
fn port_topology_axis_alignment_rule_for_elbows_and_tees() -> TestResult {
    let mut topo = PortTopology::new(0.02)?;
    topo.build_endpoint_index(vec![
        // Перпендикулярные оси на расстоянии 0.015 м (> 0.01 м) — не соединяются.
        PortEndpoint {
            entity_id: EntityId(10),
            position: DVec3::new(0.0, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(1)),
        },
        PortEndpoint {
            entity_id: EntityId(11),
            position: DVec3::new(0.015, 0.0, 0.0),
            axis: Some(DVec3::Y),
            system_id: Some(SystemId(1)),
        },
        // Перпендикулярные оси на расстоянии 0.005 м (<= 0.01 м, тройник/колено) — соединяются!
        PortEndpoint {
            entity_id: EntityId(20),
            position: DVec3::new(5.0, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(1)),
        },
        PortEndpoint {
            entity_id: EntityId(21),
            position: DVec3::new(5.005, 0.0, 0.0),
            axis: Some(DVec3::Y),
            system_id: Some(SystemId(1)),
        },
    ])?;

    assert!(!topo.are_connected(EntityId(10), EntityId(11)));
    assert!(topo.are_connected(EntityId(20), EntityId(21)));
    Ok(())
}

/// Проверяет `build_endpoint_index` через `rstar` на 500 торцах (250 последовательных труб).
#[test]
fn port_topology_500_endpoints_rstar_chain_scalability() -> TestResult {
    let pipe_count = 250u32;
    let mut endpoints = Vec::with_capacity(500);
    for idx in 0u32..pipe_count {
        let x_start = f64::from(idx);
        let x_end = x_start + 1.0;
        endpoints.push(PortEndpoint {
            entity_id: EntityId(idx),
            position: DVec3::new(x_start, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(7)),
        });
        endpoints.push(PortEndpoint {
            entity_id: EntityId(idx),
            position: DVec3::new(x_end, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(7)),
        });
    }
    assert_eq!(endpoints.len(), 500);

    let mut topo = PortTopology::new(0.02)?;
    topo.build_endpoint_index(endpoints)?;

    assert!(topo.are_connected(EntityId(0), EntityId(1)));
    assert!(topo.are_connected(EntityId(124), EntityId(125)));
    assert!(topo.are_connected(EntityId(248), EntityId(249)));
    assert!(!topo.are_connected(EntityId(0), EntityId(2)));

    let mut tail_target = RoaringBitmap::new();
    tail_target.insert(pipe_count - 1);
    assert!(topo.is_connected_to_any(EntityId(0), &tail_target, 250));
    assert!(!topo.is_connected_to_any(EntityId(0), &tail_target, 100));
    Ok(())
}

/// Проверяет `BFS`-поиск `is_connected_to_any` через 3 колена, `max_hops` и обход циклов.
#[test]
fn port_topology_bfs_is_connected_to_any_with_max_hops_and_cycle() -> TestResult {
    let mut topo = PortTopology::new(0.02)?;
    // Цепочка: источник(1) -> колено1(2) -> колено2(3) -> колено3(4) -> терминал(5).
    topo.add_explicit_connection(EntityId(1), EntityId(2));
    topo.add_explicit_connection(EntityId(2), EntityId(3));
    // Кольцевой отвод 2 -> 6 -> 1 (цикл не должен зацикливать BFS).
    topo.add_explicit_connection(EntityId(2), EntityId(6));
    topo.add_explicit_connection(EntityId(6), EntityId(1));
    // Последние два стыка делаем геометрическими (через `build_endpoint_index`).
    topo.build_endpoint_index(vec![
        PortEndpoint {
            entity_id: EntityId(3),
            position: DVec3::new(3.0, 0.0, 0.0),
            axis: None,
            system_id: Some(SystemId(1)),
        },
        PortEndpoint {
            entity_id: EntityId(4),
            position: DVec3::new(3.005, 0.0, 0.0),
            axis: None,
            system_id: Some(SystemId(1)),
        },
        PortEndpoint {
            entity_id: EntityId(4),
            position: DVec3::new(4.0, 0.0, 0.0),
            axis: None,
            system_id: Some(SystemId(1)),
        },
        PortEndpoint {
            entity_id: EntityId(5),
            position: DVec3::new(4.005, 0.0, 0.0),
            axis: None,
            system_id: Some(SystemId(1)),
        },
    ])?;

    let mut targets = RoaringBitmap::new();
    targets.insert(5);

    assert!(!topo.is_connected_to_any(EntityId(1), &targets, 1));
    assert!(!topo.is_connected_to_any(EntityId(1), &targets, 3));
    assert!(topo.is_connected_to_any(EntityId(1), &targets, 4));
    assert!(topo.is_connected_to_any(EntityId(5), &targets, 0));

    let mut unreachable = RoaringBitmap::new();
    unreachable.insert(99);
    assert!(!topo.is_connected_to_any(EntityId(1), &unreachable, 20));
    Ok(())
}

/// Проверяет валидацию `PortTopology` и пошардовое накопление через `ingest_shard_topology`.
#[test]
fn port_topology_ingest_shard_and_validation_errors() -> TestResult {
    assert!(matches!(
        PortTopology::new(-0.01),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        PortTopology::new(f64::NAN),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut topo = PortTopology::new(0.02)?;
    assert!(matches!(
        topo.build_endpoint_index(vec![PortEndpoint {
            entity_id: EntityId(1),
            position: DVec3::new(f64::NAN, 0.0, 0.0),
            axis: None,
            system_id: Some(SystemId(1)),
        }]),
        Err(GeoError::InvalidGeometry(_))
    ));

    // Шард 0 и Шард 1 стыкуются на границе X = 10.0 через геометрический порт.
    topo.ingest_shard_topology(
        &[(EntityId(1), EntityId(2))],
        &[(EntityId(100), EntityId(101))],
        vec![PortEndpoint {
            entity_id: EntityId(2),
            position: DVec3::new(10.0, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(9)),
        }],
    )?;
    topo.ingest_shard_topology(
        &[],
        &[],
        vec![PortEndpoint {
            entity_id: EntityId(3),
            position: DVec3::new(10.01, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(9)),
        }],
    )?;

    assert!(topo.are_connected(EntityId(1), EntityId(2)));
    assert!(topo.are_connected(EntityId(2), EntityId(3)));
    assert!(topo.is_aggregate_pair(EntityId(100), EntityId(101)));
    assert!(topo.is_aggregate_pair(EntityId(101), EntityId(100)));
    Ok(())
}

/// Проверяет пакетное накопление `push_shard_topology` + `finalize_endpoint_index` на 2 шардах
/// и защиту от взрыва клики `K_500` при 500 совпадающих торцах в одной точке `(0, 0, 0)`.
#[test]
fn port_topology_batch_ingest_and_anti_clique_500_coincident_endpoints() -> TestResult {
    // 1. Пакетное накопление 2 шардов без промежуточной перестройки `RTree`.
    let mut batch = PortTopology::new(0.02)?;
    batch.push_shard_topology(
        &[(EntityId(1), EntityId(2))],
        &[(EntityId(100), EntityId(101))],
        vec![PortEndpoint {
            entity_id: EntityId(2),
            position: DVec3::new(10.0, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(3)),
        }],
    )?;
    batch.push_shard_topology(
        &[(EntityId(3), EntityId(4))],
        &[(EntityId(200), EntityId(201))],
        vec![PortEndpoint {
            entity_id: EntityId(3),
            position: DVec3::new(10.01, 0.0, 0.0),
            axis: Some(DVec3::X),
            system_id: Some(SystemId(3)),
        }],
    )?;

    // До `finalize_endpoint_index` явные стыки и агрегаты активны, а геометрический стык ещё нет.
    assert!(batch.are_connected(EntityId(1), EntityId(2)));
    assert!(batch.are_connected(EntityId(3), EntityId(4)));
    assert!(batch.is_aggregate_pair(EntityId(100), EntityId(101)));
    assert!(batch.is_aggregate_pair(EntityId(200), EntityId(201)));
    assert!(!batch.are_connected(EntityId(2), EntityId(3)));

    batch.finalize_endpoint_index();
    assert!(batch.are_connected(EntityId(2), EntityId(3)));
    let mut target_four = RoaringBitmap::new();
    target_four.insert(4);
    assert!(batch.is_connected_to_any(EntityId(1), &target_four, 3));

    // 2. Стресс-тест анти-клики: 500 торцов одной системы в точке `(0.0, 0.0, 0.0)`.
    let total_nodes = 500usize;
    let endpoints: Vec<PortEndpoint> = (0u32..500)
        .map(|idx| PortEndpoint {
            entity_id: EntityId(idx),
            position: DVec3::ZERO,
            axis: Some(DVec3::X),
            system_id: Some(SystemId(1)),
        })
        .collect();

    let mut clique_guard = PortTopology::new(0.02)?;
    clique_guard.build_endpoint_index(endpoints)?;

    let degree_sum: usize = (0u32..500)
        .map(|idx| clique_guard.neighbors(EntityId(idx)).len())
        .sum();
    assert!(degree_sum.is_multiple_of(2));
    let total_edges = degree_sum / 2;
    let full_clique_edges = total_nodes * (total_nodes - 1) / 2;
    assert!(total_edges > 0);
    assert!(total_edges <= total_nodes * MAX_PORT_NEIGHBORS_PER_ENDPOINT);
    assert!(total_edges < full_clique_edges / 3);

    // Подавляющее большинство вершин имеют степень не выше `MAX_PORT_NEIGHBORS_PER_ENDPOINT`.
    let bounded_count = (0u32..500)
        .filter(|&idx| {
            clique_guard.neighbors(EntityId(idx)).len() <= MAX_PORT_NEIGHBORS_PER_ENDPOINT
        })
        .count();
    assert!(bounded_count >= total_nodes - MAX_PORT_NEIGHBORS_PER_ENDPOINT - 1);
    Ok(())
}

/// Проверяет `populate_from_boundaries`: общая стена (`AdjacentSpace`) и дверь (`DoorPortal`).
#[test]
fn macro_topology_populate_from_boundaries_wall_and_door() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    let room_a = EntityId(10);
    let room_b = EntityId(20);
    let wall = EntityId(30);
    let ext_wall = EntityId(31);
    let door = EntityId(40);
    let opening = EntityId(41);

    let box_a = make_aabb([0.0, 0.0, 0.0], [4.0, 4.0, 3.0])?;
    let box_wall = make_aabb([4.0, 0.0, 0.0], [4.2, 4.0, 3.0])?;
    let box_b = make_aabb([4.2, 0.0, 0.0], [8.2, 4.0, 3.0])?;
    let box_door = make_aabb([4.0, 1.55, 0.0], [4.2, 2.45, 2.1])?;

    tlas.push_entry(
        make_tlas_entry(room_a.0, GeoElementKind::Space, box_a, s0, None),
        &[make_cuboid_part(box_a)?],
        &[],
    )?;
    tlas.push_entry(
        make_tlas_entry(room_b.0, GeoElementKind::Space, box_b, s0, None),
        &[make_cuboid_part(box_b)?],
        &[],
    )?;
    tlas.push_entry(
        make_tlas_entry(wall.0, GeoElementKind::Wall, box_wall, s0, None),
        &[make_cuboid_part(box_wall)?],
        &[],
    )?;
    tlas.push_entry(
        make_tlas_entry(door.0, GeoElementKind::Door, box_door, s0, None),
        &[make_cuboid_part(box_door)?],
        &[],
    )?;

    let boundaries = vec![
        SpaceBoundaryLink {
            space_id: room_a,
            element_id: wall,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_b,
            element_id: wall,
            is_external: false,
        },
        // Наружная стена должна игнорироваться при построении внутренних смежностей.
        SpaceBoundaryLink {
            space_id: room_a,
            element_id: ext_wall,
            is_external: true,
        },
        SpaceBoundaryLink {
            space_id: room_b,
            element_id: ext_wall,
            is_external: true,
        },
    ];
    let fillings = vec![DoorFillingLink {
        filling_id: door,
        opening_id: opening,
        host_id: wall,
    }];

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(&tlas, &boundaries, &fillings);

    assert_eq!(graph.node_count(), 4); // 1 этаж + 2 помещения + 1 дверь
    assert_eq!(graph.edge_count(), 2); // AdjacentSpace + DoorPortal
    assert_eq!(graph.adjacent_spaces(room_a), vec![(room_b, wall)]);
    assert_eq!(graph.adjacent_spaces(room_b), vec![(room_a, wall)]);

    let door_edges: Vec<(EntityId, f64)> = graph
        .inner()
        .edge_references()
        .filter_map(|e| match *e.weight() {
            MacroEdge::DoorPortal {
                door_entity,
                clear_width_m,
            } => Some((door_entity, clear_width_m)),
            _ => None,
        })
        .collect();
    assert_eq!(door_edges.len(), 1);
    assert_eq!(door_edges[0].0, door);
    assert_f64_near(door_edges[0].1, 0.90, 1e-12);
    Ok(())
}

/// Проверяет прямое `DoorPortal` по `SpaceBoundaryLink` и игнорирование далёкой двери в стене.
#[test]
fn macro_topology_direct_door_boundary_and_distant_door_ignored() -> TestResult {
    let mut tlas = TlasTable::new();
    let s0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    let room_a = EntityId(1);
    let room_b = EntityId(2);
    let long_wall = EntityId(3);
    let direct_door = EntityId(4);
    let far_door = EntityId(5);

    let box_a = make_aabb([0.0, 0.0, 0.0], [4.0, 4.0, 3.0])?;
    let box_b = make_aabb([4.2, 0.0, 0.0], [8.0, 4.0, 3.0])?;
    let box_wall = make_aabb([4.0, 0.0, 0.0], [4.2, 20.0, 3.0])?;
    let box_direct = make_aabb([4.0, 1.0, 0.0], [4.2, 2.2, 2.1])?;
    let box_far = make_aabb([4.0, 15.0, 0.0], [4.2, 16.0, 2.1])?;

    for (id, kind, aabb) in [
        (room_a.0, GeoElementKind::Space, box_a),
        (room_b.0, GeoElementKind::Space, box_b),
        (long_wall.0, GeoElementKind::Wall, box_wall),
        (direct_door.0, GeoElementKind::Door, box_direct),
        (far_door.0, GeoElementKind::Door, box_far),
    ] {
        tlas.push_entry(
            make_tlas_entry(id, kind, aabb, s0, None),
            &[make_cuboid_part(aabb)?],
            &[],
        )?;
    }

    let boundaries = vec![
        SpaceBoundaryLink {
            space_id: room_a,
            element_id: long_wall,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_b,
            element_id: long_wall,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_a,
            element_id: direct_door,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_b,
            element_id: direct_door,
            is_external: false,
        },
    ];
    let fillings = vec![DoorFillingLink {
        filling_id: far_door,
        opening_id: EntityId(99),
        host_id: long_wall,
    }];

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(&tlas, &boundaries, &fillings);

    let portal_ids: Vec<EntityId> = graph
        .inner()
        .edge_references()
        .filter_map(|e| match *e.weight() {
            MacroEdge::DoorPortal { door_entity, .. } => Some(door_entity),
            _ => None,
        })
        .collect();
    assert_eq!(portal_ids, vec![direct_door]);
    Ok(())
}

/// Проверяет `add_stair_flight` с половинными весами полурёбер `0.5 * slope_length_3d_m`,
/// обновление целевого этажа `to_storey` с удалением старого ребра и отказ при `<= 0` / `NaN`.
#[test]
fn macro_topology_stair_flight_valid_and_invalid_slope() -> TestResult {
    let mut graph = MacroTopologyGraph::new();
    graph.add_storey(StoreyId(0), 0.0);
    graph.add_storey(StoreyId(1), 3.0);
    graph.add_storey(StoreyId(2), 6.0);

    let stair_id = EntityId(77);
    let node_idx = graph.add_stair_flight(stair_id, StoreyId(0), StoreyId(1), 5.40)?;
    assert_eq!(graph.edge_count(), 2);
    assert!(matches!(
        graph.inner().node_weight(node_idx),
        Some(MacroNode::StairFlight {
            entity_id,
            from_storey: StoreyId(0),
            to_storey: StoreyId(1),
            ..
        }) if *entity_id == stair_id
    ));

    // Повторное обновление длины уклона не создаёт дублирующих рёбер; каждое полуребро = `0.5 * 5.85`.
    let updated_idx = graph.add_stair_flight(stair_id, StoreyId(0), StoreyId(1), 5.85)?;
    assert_eq!(node_idx, updated_idx);
    assert_eq!(graph.edge_count(), 2);
    let mut half_sum = 0.0_f64;
    let mut edge_total = 0usize;
    for edge in graph.inner().edge_references() {
        let MacroEdge::StairConnection { slope_length_3d_m } = *edge.weight() else {
            return Err("ожидалось ребро MacroEdge::StairConnection".into());
        };
        assert_f64_near(slope_length_3d_m, 2.925, 1e-12);
        half_sum += slope_length_3d_m;
        edge_total += 1;
    }
    assert_eq!(edge_total, 2);
    assert_f64_near(half_sum, 5.85, 1e-12);

    // Повторный вызов с новым `to_storey` удаляет старое ребро к `StoreyId(1)` и оставляет ровно 2.
    let relinked_idx = graph.add_stair_flight(stair_id, StoreyId(0), StoreyId(2), 6.40)?;
    assert_eq!(node_idx, relinked_idx);
    assert_eq!(graph.edge_count(), 2);
    let mut relinked_sum = 0.0_f64;
    let mut linked_storeys = Vec::new();
    for edge in graph.inner().edge_references() {
        let MacroEdge::StairConnection { slope_length_3d_m } = *edge.weight() else {
            return Err("ожидалось ребро MacroEdge::StairConnection после смены этажа".into());
        };
        assert_f64_near(slope_length_3d_m, 3.20, 1e-12);
        relinked_sum += slope_length_3d_m;
        let other = if edge.source() == node_idx {
            edge.target()
        } else {
            edge.source()
        };
        if let Some(&MacroNode::Storey { storey, .. }) = graph.inner().node_weight(other) {
            linked_storeys.push(storey);
        }
    }
    linked_storeys.sort_unstable();
    assert_eq!(linked_storeys, vec![StoreyId(0), StoreyId(2)]);
    assert_f64_near(relinked_sum, 6.40, 1e-12);

    // Некорректные значения длины уклона отклоняются.
    for bad_slope in [0.0, -2.5, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            graph.add_stair_flight(EntityId(78), StoreyId(0), StoreyId(1), bad_slope),
            Err(GeoError::InvalidGeometry(_))
        ));
    }
    Ok(())
}

/// Проверяет `connect_vertical_overlap` и детерминированный отсортированный `adjacent_spaces`.
#[test]
fn macro_topology_vertical_overlap_and_deterministic_adjacent_spaces() {
    let mut graph = MacroTopologyGraph::new();
    let lower = EntityId(10);
    let upper = EntityId(20);
    let side_high = EntityId(35);
    let side_low = EntityId(15);
    let wall_a = EntityId(201);
    let wall_b = EntityId(202);

    graph.add_space(lower, StoreyId(0));
    graph.add_space(upper, StoreyId(1));
    graph.add_space(side_high, StoreyId(0));
    graph.add_space(side_low, StoreyId(0));

    assert!(graph.connect_vertical_overlap(lower, upper, 14.25));
    // Повторное добавление вертикального перекрытия отклоняется (без дублирования рёбер).
    assert!(!graph.connect_vertical_overlap(lower, upper, 14.25));
    // Некорректные площади и несуществующие/совпадающие узлы отклоняются.
    assert!(!graph.connect_vertical_overlap(lower, upper, 0.0));
    assert!(!graph.connect_vertical_overlap(lower, upper, -1.0));
    assert!(!graph.connect_vertical_overlap(lower, upper, f64::NAN));
    assert!(!graph.connect_vertical_overlap(lower, lower, 5.0));
    assert!(!graph.connect_vertical_overlap(lower, EntityId(999), 5.0));

    // Добавляем смежные помещения в обратном порядке и проверяем сортировку `adjacent_spaces`.
    assert!(graph.connect_adjacent_spaces(lower, side_high, wall_b));
    assert!(graph.connect_adjacent_spaces(lower, side_low, wall_a));
    assert!(!graph.connect_adjacent_spaces(lower, side_low, wall_a)); // дубликат

    assert_eq!(
        graph.adjacent_spaces(lower),
        vec![(side_low, wall_a), (side_high, wall_b)]
    );
    assert_eq!(graph.adjacent_spaces(EntityId(888)).len(), 0);

    let overlaps: Vec<f64> = graph
        .inner()
        .edge_references()
        .filter_map(|e| match *e.weight() {
            MacroEdge::VerticalOverlap { overlap_area_m2 } => Some(overlap_area_m2),
            _ => None,
        })
        .collect();
    assert_eq!(overlaps.len(), 1);
    assert_f64_near(overlaps[0], 14.25, 1e-12);
}

/// Проверяет отсутствие одноэтажной клики на общей плите `IfcSlab` (40 помещений на 2 этажах).
fn verify_slab_no_same_storey_clique() -> TestResult {
    let mut tlas = TlasTable::new();
    let lower_storey = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
    let upper_storey = tlas.storeys_mut().register_or_merge("Этаж 2", 3.2)?;

    let slab_id = EntityId(900);
    let slab_box = make_aabb([0.0, 0.0, 3.0], [80.0, 4.0, 3.2])?;
    tlas.push_entry(
        make_tlas_entry(
            slab_id.0,
            GeoElementKind::Slab,
            slab_box,
            upper_storey,
            None,
        ),
        &[make_cuboid_part(slab_box)?],
        &[],
    )?;

    let mut boundaries = Vec::with_capacity(40);
    for idx in 0u32..20 {
        let x_lo = f64::from(idx) * 4.0;
        let x_hi = x_lo + 3.8;
        let low_id = EntityId(100 + idx);
        let high_id = EntityId(200 + idx);
        let low_box = make_aabb([x_lo, 0.0, 0.0], [x_hi, 4.0, 3.0])?;
        let high_box = make_aabb([x_lo, 0.0, 3.2], [x_hi, 4.0, 6.2])?;
        tlas.push_entry(
            make_tlas_entry(low_id.0, GeoElementKind::Space, low_box, lower_storey, None),
            &[make_cuboid_part(low_box)?],
            &[],
        )?;
        tlas.push_entry(
            make_tlas_entry(
                high_id.0,
                GeoElementKind::Space,
                high_box,
                upper_storey,
                None,
            ),
            &[make_cuboid_part(high_box)?],
            &[],
        )?;
        boundaries.push(SpaceBoundaryLink {
            space_id: low_id,
            element_id: slab_id,
            is_external: false,
        });
        boundaries.push(SpaceBoundaryLink {
            space_id: high_id,
            element_id: slab_id,
            is_external: false,
        });
    }

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(&tlas, &boundaries, &[]);

    assert_eq!(graph.edge_count(), 20);
    for idx in 0u32..20 {
        let low_id = EntityId(100 + idx);
        let high_id = EntityId(200 + idx);
        assert_eq!(graph.adjacent_spaces(low_id), vec![(high_id, slab_id)]);
        assert_eq!(graph.adjacent_spaces(high_id), vec![(low_id, slab_id)]);
    }
    Ok(())
}

/// Проверяет локальность смежностей вдоль 60-метровой коридорной стены (20 комнат).
fn verify_long_corridor_wall_locality() -> TestResult {
    let mut tlas = TlasTable::new();
    let storey = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    let wall_id = EntityId(500);
    let wall_box = make_aabb([0.0, 4.0, 0.0], [60.0, 4.2, 3.0])?;
    tlas.push_entry(
        make_tlas_entry(wall_id.0, GeoElementKind::Wall, wall_box, storey, None),
        &[make_cuboid_part(wall_box)?],
        &[],
    )?;

    let mut boundaries = Vec::with_capacity(20);
    for idx in 0u32..20 {
        let x_lo = f64::from(idx) * 3.0;
        let room_id = EntityId(1_000 + idx);
        let room_box = make_aabb([x_lo, 0.0, 0.0], [x_lo + 2.8, 4.0, 3.0])?;
        tlas.push_entry(
            make_tlas_entry(room_id.0, GeoElementKind::Space, room_box, storey, None),
            &[make_cuboid_part(room_box)?],
            &[],
        )?;
        boundaries.push(SpaceBoundaryLink {
            space_id: room_id,
            element_id: wall_id,
            is_external: false,
        });
    }

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(&tlas, &boundaries, &[]);

    assert_eq!(graph.edge_count(), 19);
    for idx in 0u32..19 {
        let current = EntityId(1_000 + idx);
        let next = EntityId(1_000 + idx + 1);
        assert!(graph.adjacent_spaces(current).contains(&(next, wall_id)));
    }
    // Далёкие комнаты на расстоянии `>= 10 м` не соединены через общую коридорную стену.
    assert!(
        !graph
            .adjacent_spaces(EntityId(1_000))
            .contains(&(EntityId(1_005), wall_id))
    );
    assert!(
        !graph
            .adjacent_spaces(EntityId(1_000))
            .contains(&(EntityId(1_019), wall_id))
    );
    Ok(())
}

/// Проверяет отсутствие ложного `DoorPortal` между `A` и `B` для двери в коридор в `0.25 м` от `B`.
fn verify_corridor_door_near_partition_no_false_portal() -> TestResult {
    let mut tlas = TlasTable::new();
    let storey = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    let room_left = EntityId(1);
    let room_right = EntityId(2);
    let corridor = EntityId(3);
    let partition = EntityId(10);
    let corridor_wall = EntityId(11);
    let door = EntityId(20);

    let items = [
        (
            room_left,
            GeoElementKind::Space,
            make_aabb([0.0, 0.0, 0.0], [4.0, 4.0, 3.0])?,
        ),
        (
            partition,
            GeoElementKind::Wall,
            make_aabb([4.0, 0.0, 0.0], [4.15, 4.0, 3.0])?,
        ),
        (
            room_right,
            GeoElementKind::Space,
            make_aabb([4.15, 0.0, 0.0], [8.15, 4.0, 3.0])?,
        ),
        (
            corridor_wall,
            GeoElementKind::Wall,
            make_aabb([0.0, 4.0, 0.0], [8.15, 4.15, 3.0])?,
        ),
        (
            corridor,
            GeoElementKind::Space,
            make_aabb([0.0, 4.15, 0.0], [8.15, 6.15, 3.0])?,
        ),
        // Правый край двери `x = 3.90` отстоит ровно на `0.25 м` от `room_right` (`x = 4.15`).
        (
            door,
            GeoElementKind::Door,
            make_aabb([3.00, 4.0, 0.0], [3.90, 4.15, 2.1])?,
        ),
    ];
    for (id, kind, aabb) in items {
        tlas.push_entry(
            make_tlas_entry(id.0, kind, aabb, storey, None),
            &[make_cuboid_part(aabb)?],
            &[],
        )?;
    }

    let boundaries = vec![
        SpaceBoundaryLink {
            space_id: room_left,
            element_id: corridor_wall,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_right,
            element_id: corridor_wall,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: corridor,
            element_id: corridor_wall,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_left,
            element_id: partition,
            is_external: false,
        },
        SpaceBoundaryLink {
            space_id: room_right,
            element_id: partition,
            is_external: false,
        },
    ];
    let fillings = vec![DoorFillingLink {
        filling_id: door,
        opening_id: EntityId(21),
        host_id: corridor_wall,
    }];

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(&tlas, &boundaries, &fillings);

    let mut portal_pairs = Vec::new();
    for edge in graph.inner().edge_references() {
        if let MacroEdge::DoorPortal { door_entity, .. } = *edge.weight() {
            assert_eq!(door_entity, door);
            let Some(&MacroNode::Space { entity_id: src, .. }) =
                graph.inner().node_weight(edge.source())
            else {
                return Err("ожидался узел помещения на начале DoorPortal".into());
            };
            let Some(&MacroNode::Space { entity_id: dst, .. }) =
                graph.inner().node_weight(edge.target())
            else {
                return Err("ожидался узел помещения на конце DoorPortal".into());
            };
            portal_pairs.push((src.min(dst), src.max(dst)));
        }
    }
    assert_eq!(portal_pairs, vec![(room_left, corridor)]);
    Ok(())
}

/// Проверяет расчёт `clear_width_m >= 0.85` для двери `0.90 × 0.05 × 2.10 м`, повёрнутой на `45°`
/// (`TriMesh` и `Analytic(Cuboid)` с вертикальной осью `Y`).
fn verify_rotated_45_deg_doors_clear_width() -> TestResult {
    let mut tlas = TlasTable::new();
    let storey = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;

    // 1. Дверь `TriMesh` (`0.90 × 0.05 × 2.10 м`), повёрнутая вокруг мировой `+Z` на `45°`.
    let mesh_door = EntityId(30);
    let pose_mesh = DPose3::from_parts(
        DVec3::new(2.0, 2.0, 1.05),
        DQuat::from_rotation_z(FRAC_PI_4),
    );
    let aabb_mesh =
        AnalyticPrimitive::try_cuboid(DVec3::new(0.45, 0.025, 1.05))?.world_aabb(&pose_mesh)?;
    assert!(aabb_mesh.extents().x < 0.70);
    let mut mesh_entry =
        make_tlas_entry(mesh_door.0, GeoElementKind::Door, aabb_mesh, storey, None);
    mesh_entry.pose = pose_mesh;
    let mesh_part = TlasPart {
        kind: TlasPartKind::Mesh {
            blas_id: BlasId(0),
            chord_error_m: 0.0,
        },
        world_pose: pose_mesh,
        world_aabb: aabb_mesh,
    };
    tlas.push_entry(mesh_entry, &[mesh_part], &[])?;

    // 2. Дверь `Analytic(Cuboid)` с вертикальной локальной осью `Y` (`hy = 1.05`), повёрнутой на `45°`.
    let cuboid_door = EntityId(31);
    let rot_yup_45 = DQuat::from_rotation_z(FRAC_PI_4) * DQuat::from_rotation_x(FRAC_PI_2);
    let pose_cuboid = DPose3::from_parts(DVec3::new(6.0, 2.0, 1.05), rot_yup_45);
    let prim_cuboid = AnalyticPrimitive::try_cuboid(DVec3::new(0.45, 1.05, 0.025))?;
    let aabb_cuboid = prim_cuboid.world_aabb(&pose_cuboid)?;
    assert!(aabb_cuboid.extents().x < 0.70);
    assert_f64_near(aabb_cuboid.extents().z, 2.10, 1e-12);
    let mut cuboid_entry = make_tlas_entry(
        cuboid_door.0,
        GeoElementKind::Door,
        aabb_cuboid,
        storey,
        None,
    );
    cuboid_entry.pose = pose_cuboid;
    let cuboid_part = TlasPart {
        kind: TlasPartKind::Analytic(prim_cuboid),
        world_pose: pose_cuboid,
        world_aabb: aabb_cuboid,
    };
    tlas.push_entry(cuboid_entry, &[cuboid_part], &[])?;

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(&tlas, &[], &[]);

    let mut door_widths = HashMap::new();
    for node in graph.inner().node_weights() {
        if let MacroNode::Door {
            entity_id,
            clear_width_m,
            ..
        } = *node
        {
            door_widths.insert(entity_id, clear_width_m);
        }
    }

    let &mesh_width = door_widths
        .get(&mesh_door)
        .ok_or("в графе не найден узел двери TriMesh под 45°")?;
    assert!((0.85..=1.0).contains(&mesh_width));

    let &cuboid_width = door_widths
        .get(&cuboid_door)
        .ok_or("в графе не найден узел двери Cuboid под 45°")?;
    assert!(cuboid_width >= 0.85);
    assert_f64_near(cuboid_width, 0.90, 1e-12);
    Ok(())
}

/// Проверяет пространственную фильтрацию `MacroTopologyGraph`: отсутствие одноэтажных клик на
/// плите `IfcSlab`, локальность 60-метровой стены, точность `DoorPortal` у перегородки (`0.25 м`)
/// и неискажённую ширину двери под `45°` (`TriMesh` и `Analytic(Cuboid)` с вертикальной осью `Y`).
#[test]
fn macro_topology_slab_no_same_storey_clique_long_wall_and_door_45_deg() -> TestResult {
    verify_slab_no_same_storey_clique()?;
    verify_long_corridor_wall_locality()?;
    verify_corridor_door_near_partition_no_false_portal()?;
    verify_rotated_45_deg_doors_clear_width()
}

/// Проверяет `door_near` в толстой несущей/противопожарной стене `0.45 м` (дверь `0.08 м` заподлицо
/// с одной гранью, как при наличии `IfcOpeningElement`, так и без него) и потокобезопасность
/// конкурентного `BlasStore::save_index(&self)` из нескольких потоков `rayon`.
#[test]
fn macro_topology_thick_wall_door_near_and_concurrent_save_index() -> TestResult {
    // 1. Толстая стена `0.45 м` между `room_a` `[0, 4]` и `room_b` `[4.45, 8.45]`, дверь `[4.0, 4.08]`.
    for with_opening in [true, false] {
        let mut tlas = TlasTable::new();
        let st0 = tlas.storeys_mut().register_or_merge("Этаж 1", 0.0)?;
        let (room_a, room_b, wall, door, opening) = (
            EntityId(1),
            EntityId(2),
            EntityId(3),
            EntityId(4),
            EntityId(5),
        );
        tlas.push_entry(
            make_tlas_entry(
                room_a.0,
                GeoElementKind::Space,
                make_aabb([0.0, 0.0, 0.0], [4.0, 4.0, 3.0])?,
                st0,
                None,
            ),
            &[],
            &[],
        )?;
        tlas.push_entry(
            make_tlas_entry(
                room_b.0,
                GeoElementKind::Space,
                make_aabb([4.45, 0.0, 0.0], [8.45, 4.0, 3.0])?,
                st0,
                None,
            ),
            &[],
            &[],
        )?;
        tlas.push_entry(
            make_tlas_entry(
                wall.0,
                GeoElementKind::Wall,
                make_aabb([4.0, 0.0, 0.0], [4.45, 4.0, 3.0])?,
                st0,
                None,
            ),
            &[],
            &[],
        )?;
        tlas.push_entry(
            make_tlas_entry(
                door.0,
                GeoElementKind::Door,
                make_aabb([4.0, 1.5, 0.0], [4.08, 2.4, 2.1])?,
                st0,
                None,
            ),
            &[],
            &[],
        )?;
        if with_opening {
            tlas.push_entry(
                make_tlas_entry(
                    opening.0,
                    GeoElementKind::Opening,
                    make_aabb([4.0, 1.5, 0.0], [4.45, 2.4, 2.1])?,
                    st0,
                    None,
                ),
                &[],
                &[],
            )?;
        }
        let boundaries = [
            SpaceBoundaryLink {
                space_id: room_a,
                element_id: wall,
                is_external: false,
            },
            SpaceBoundaryLink {
                space_id: room_b,
                element_id: wall,
                is_external: false,
            },
        ];
        let fillings = [DoorFillingLink {
            filling_id: door,
            opening_id: opening,
            host_id: wall,
        }];
        let mut graph = MacroTopologyGraph::new();
        graph.populate_from_boundaries(&tlas, &boundaries, &fillings);
        let portals = graph
            .inner()
            .edge_weights()
            .filter(
                |e| matches!(e, MacroEdge::DoorPortal { door_entity, .. } if *door_entity == door),
            )
            .count();
        assert_eq!(portals, 1);
    }

    // 2. Конкурентный вызов `BlasStore::save_index(&self)` из 32 параллельных задач `rayon`.
    let dir = TempDir::new("concurrent_save")?;
    let budget = MemoryBudget::try_new(1024 * 1024, 64)?;
    let mut store = BlasStore::open_dir(dir.path(), budget)?;
    let (verts, indices, samples) = cube_mesh(DVec3::ZERO, 1.0);
    let id = store.insert_mesh(&verts, &indices, 0.0, &samples)?;
    let results: Vec<Result<(), GeoError>> = (0..32u32)
        .into_par_iter()
        .map(|_| store.save_index())
        .collect();
    for res in results {
        res?;
    }
    drop(store);
    let reopened = BlasStore::open_dir(dir.path(), budget)?;
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened.get(id)?.vertices(), verts.as_slice());
    drop(reopened);
    dir.remove_and_verify()?;
    Ok(())
}
