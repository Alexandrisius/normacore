//! 100% safe бинарный кодек шаблонов `BLAS` (`NCBL`) и индекса (`NCIX`) без `unsafe` и `rkyv`.
//!
//! Использует `to_le_bytes`/`from_le_bytes`, нормализацию `-0.0`, сжатие `zstd`,
//! потоковую защиту от `zstd`-бомб и контроль целостности `XxHash3`.

use std::io::Read;

use glam::DVec3;
use twox_hash::{XxHash3_64, XxHash3_128};

use crate::model::BlasMesh;
use crate::types::GeoError::{
    self, BlasDecompressLimit, BudgetExceeded, CorruptedBlas, InvalidGeometry,
    MeshTooManyComponents,
};
use crate::types::{
    MAX_BLAS_COMPRESSED_BYTES, MAX_BLAS_UNCOMPRESSED_BYTES, MAX_COMPONENTS_PER_MESH,
    MAX_INDEX_BYTES, MAX_INDEX_ENTRIES,
};

/// Сигнатура бинарного блока геометрии `BLAS`.
pub const BLAS_MAGIC: [u8; 4] = *b"NCBL";
/// Текущая версия бинарного формата блока `BLAS`.
pub const BLAS_FORMAT_VERSION: u16 = 1;
/// Сигнатура бинарного файла индекса `BlasStore`.
pub const INDEX_MAGIC: [u8; 4] = *b"NCIX";
/// Текущая версия бинарного формата индекса `BlasStore`.
pub const INDEX_FORMAT_VERSION: u16 = 1;

// Размеры заголовков/записей форматов, параметры `zstd` и битовый образ `-0.0`.
const BLAS_HEADER_LEN: usize = 4 + 2 + 8 + 4 + 4 + 4;
const INDEX_HEADER_LEN: usize = 4 + 2 + 4;
const INDEX_ENTRY_LEN: usize = 4 + 8 + 4 + 8 + 16;
const INDEX_CHECKSUM_LEN: usize = 8;
const ZSTD_LEVEL: i32 = 3;
const ZSTD_WINDOW_LOG_MAX: u32 = 26;
const NEG_ZERO_BITS: u64 = (-0.0_f64).to_bits();

/// Закодированный и сжатый шаблон `BLAS` с контрольной суммой и ключом дедупликации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedBlas {
    /// Сжатый `zstd`-блок канонического формата `NCBL`.
    pub compressed: Vec<u8>,
    /// Контрольная сумма `XxHash3_64` несжатого буфера `NCBL`.
    pub raw_xxh3_64: u64,
    /// 128-битный ключ дедупликации `XxHash3_128` по полному нормализованному буферу.
    pub dedup_key_128: u128,
}

/// Запись индекса `BlasStore`, связывающая `BlasId` с блоком в pack-файле.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackIndexEntry {
    /// Номер pack-файла (`pack_0000.ncblas`, `pack_0001.ncblas`, ...).
    pub pack_id: u32,
    /// Смещение начала сжатого блока от начала pack-файла в байтах.
    pub offset: u64,
    /// Длина сжатого блока в байтах.
    pub len: u32,
    /// Контрольная сумма `XxHash3_64` несжатого буфера `BLAS`.
    pub xxh3_64: u64,
    /// 128-битный ключ дедупликации `XxHash3_128` содержимого `BLAS`.
    pub dedup_key_128: u128,
}

/// Нормализует `-0.0` в `+0.0` для канонического бинарного представления.
#[inline]
const fn norm_f64(v: f64) -> f64 {
    if v.to_bits() == NEG_ZERO_BITS { 0.0 } else { v }
}

/// Вычисляет точную длину несжатого буфера `NCBL` с защитой от переполнения.
fn checked_blas_raw_len(verts: usize, tris: usize, samples: usize) -> Option<usize> {
    BLAS_HEADER_LEN
        .checked_add(verts.checked_mul(24)?)?
        .checked_add(tris.checked_mul(12)?)?
        .checked_add(samples.checked_mul(24)?)
}

/// Считывает `N` байт из начала среза и сдвигает курсор без паник и `unsafe`.
fn read_bytes<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], GeoError> {
    let Some((head, tail)) = rest.split_first_chunk::<N>() else {
        return Err(CorruptedBlas("обрыв бинарного буфера BLAS"));
    };
    *rest = tail;
    Ok(*head)
}

/// Считывает 3D-вектор `DVec3` из трёх `f64` (`little-endian`).
fn read_vec3(rest: &mut &[u8]) -> Result<DVec3, GeoError> {
    Ok(DVec3::new(
        f64::from_le_bytes(read_bytes(rest)?),
        f64::from_le_bytes(read_bytes(rest)?),
        f64::from_le_bytes(read_bytes(rest)?),
    ))
}

/// Безопасно конвертирует счётчик `u32` из заголовка в `usize`.
fn count_to_usize(v: u32) -> Result<usize, GeoError> {
    usize::try_from(v).map_err(|_| CorruptedBlas("счётчик BLAS превышает usize"))
}

/// Записывает нормализованный `DVec3` в конец буфера (`little-endian`).
fn push_norm_dvec3(buf: &mut Vec<u8>, v: DVec3) {
    buf.extend_from_slice(&norm_f64(v.x).to_le_bytes());
    buf.extend_from_slice(&norm_f64(v.y).to_le_bytes());
    buf.extend_from_slice(&norm_f64(v.z).to_le_bytes());
}

/// Валидирует меш, кодирует в формат `NCBL`, вычисляет `XxHash3` и сжимает `zstd`.
pub fn encode_blas(
    vertices: &[DVec3],
    indices: &[[u32; 3]],
    chord_error_m: f64,
    component_samples: &[DVec3],
) -> Result<EncodedBlas, GeoError> {
    if !chord_error_m.is_finite() || chord_error_m < 0.0 {
        return Err(InvalidGeometry("некорректный chord_error_m"));
    }
    if vertices.is_empty() || indices.is_empty() {
        return Err(InvalidGeometry("пустые вершины или треугольники"));
    }
    if component_samples.is_empty() || component_samples.len() > MAX_COMPONENTS_PER_MESH {
        return Err(MeshTooManyComponents {
            actual: component_samples.len(),
            max: MAX_COMPONENTS_PER_MESH,
        });
    }
    if vertices
        .iter()
        .chain(component_samples)
        .any(|p| !p.is_finite())
    {
        return Err(InvalidGeometry("неконечные координаты в меше"));
    }
    let v_len = vertices.len();
    let bad_idx = indices
        .iter()
        .flatten()
        .any(|&i| usize::try_from(i).ok().is_none_or(|u| u >= v_len));
    if bad_idx {
        return Err(InvalidGeometry("выход индекса треугольника"));
    }

    let (Ok(verts_n), Ok(tris_n), Ok(samples_n)) = (
        u32::try_from(vertices.len()),
        u32::try_from(indices.len()),
        u32::try_from(component_samples.len()),
    ) else {
        return Err(BudgetExceeded("размер геометрии BLAS превышает u32"));
    };
    let raw_len = checked_blas_raw_len(vertices.len(), indices.len(), component_samples.len())
        .ok_or(BudgetExceeded("переполнение размера блока BLAS"))?;
    if raw_len > MAX_BLAS_UNCOMPRESSED_BYTES {
        return Err(BudgetExceeded("превышен несжатый лимит BLAS"));
    }

    // Формируем канонический несжатый буфер `NCBL` с нормализацией `-0.0 -> +0.0`.
    let mut raw = Vec::with_capacity(raw_len);
    raw.extend_from_slice(&BLAS_MAGIC);
    raw.extend_from_slice(&BLAS_FORMAT_VERSION.to_le_bytes());
    raw.extend_from_slice(&norm_f64(chord_error_m).to_le_bytes());
    raw.extend_from_slice(&verts_n.to_le_bytes());
    raw.extend_from_slice(&tris_n.to_le_bytes());
    raw.extend_from_slice(&samples_n.to_le_bytes());
    for &v in vertices {
        push_norm_dvec3(&mut raw, v);
    }
    for &idx in indices.iter().flatten() {
        raw.extend_from_slice(&idx.to_le_bytes());
    }
    for &sample in component_samples {
        push_norm_dvec3(&mut raw, sample);
    }

    let raw_xxh3_64 = XxHash3_64::oneshot(&raw);
    let dedup_key_128 = XxHash3_128::oneshot(&raw);
    let compressed = zstd::bulk::compress(&raw, ZSTD_LEVEL)?;
    if compressed.len() > MAX_BLAS_COMPRESSED_BYTES {
        return Err(BudgetExceeded("превышен сжатый лимит BLAS"));
    }
    Ok(EncodedBlas {
        compressed,
        raw_xxh3_64,
        dedup_key_128,
    })
}

/// Безопасно распаковывает `zstd` с защитой от бомб, проверяет `XxHash3_64` и строит `BlasMesh`.
pub fn decode_blas(compressed: &[u8], expected_xxh3_64: u64) -> Result<BlasMesh, GeoError> {
    if compressed.len() > MAX_BLAS_COMPRESSED_BYTES {
        return Err(BudgetExceeded("сжатый блок BLAS превышает лимит"));
    }
    // Ограничиваем окно словаря `zstd` (64 МБ) и читаем чанками по 8 КБ до записи в `Vec`,
    // чтобы исключить удвоение буфера сверх `MAX_BLAS_UNCOMPRESSED_BYTES`.
    let mut decoder = zstd::stream::read::Decoder::new(compressed)
        .map_err(|_| CorruptedBlas("ошибка создания zstd-декодера"))?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(|_| CorruptedBlas("ошибка установки лимита окна zstd"))?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8_192];
    loop {
        let n = match decoder.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(CorruptedBlas("ошибка потоковой распаковки zstd")),
        };
        if raw.len().saturating_add(n) > MAX_BLAS_UNCOMPRESSED_BYTES {
            return Err(BlasDecompressLimit {
                max_bytes: MAX_BLAS_UNCOMPRESSED_BYTES,
            });
        }
        if raw.capacity() - raw.len() < n {
            let rem = MAX_BLAS_UNCOMPRESSED_BYTES - raw.len();
            raw.reserve_exact(raw.len().max(8_192).min(rem).max(n));
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    if XxHash3_64::oneshot(&raw) != expected_xxh3_64 {
        return Err(CorruptedBlas("несовпадение контрольной суммы xxh3"));
    }

    let mut rest = raw.as_slice();
    if read_bytes::<4>(&mut rest)? != BLAS_MAGIC {
        return Err(CorruptedBlas("неверная сигнатура BLAS"));
    }
    if u16::from_le_bytes(read_bytes(&mut rest)?) != BLAS_FORMAT_VERSION {
        return Err(CorruptedBlas("неподдерживаемая версия BLAS"));
    }
    let chord_error_m = f64::from_le_bytes(read_bytes(&mut rest)?);
    let verts_n = count_to_usize(u32::from_le_bytes(read_bytes(&mut rest)?))?;
    let tris_n = count_to_usize(u32::from_le_bytes(read_bytes(&mut rest)?))?;
    let samples_n = count_to_usize(u32::from_le_bytes(read_bytes(&mut rest)?))?;
    if verts_n == 0 || tris_n == 0 {
        return Err(CorruptedBlas("пустая геометрия BLAS"));
    }
    if !(1..=MAX_COMPONENTS_PER_MESH).contains(&samples_n) {
        return Err(CorruptedBlas("некорректное число сэмплов BLAS"));
    }
    if checked_blas_raw_len(verts_n, tris_n, samples_n) != Some(raw.len()) {
        return Err(CorruptedBlas("несоответствие длины буфера BLAS"));
    }

    let mut vertices = Vec::with_capacity(verts_n);
    for _ in 0..verts_n {
        vertices.push(read_vec3(&mut rest)?);
    }
    let mut indices = Vec::with_capacity(tris_n);
    for _ in 0..tris_n {
        indices.push([
            u32::from_le_bytes(read_bytes(&mut rest)?),
            u32::from_le_bytes(read_bytes(&mut rest)?),
            u32::from_le_bytes(read_bytes(&mut rest)?),
        ]);
    }
    let mut samples = Vec::with_capacity(samples_n);
    for _ in 0..samples_n {
        samples.push(read_vec3(&mut rest)?);
    }
    BlasMesh::try_from_parts(chord_error_m, vertices, indices, samples)
}

/// Кодирует записи `PackIndexEntry` в бинарный формат `NCIX` с хвостовым `XxHash3_64`.
pub fn encode_index(entries: &[PackIndexEntry]) -> Result<Vec<u8>, GeoError> {
    if entries.len() > MAX_INDEX_ENTRIES {
        return Err(BudgetExceeded("число записей индекса превышает лимит"));
    }
    let entry_count =
        u32::try_from(entries.len()).map_err(|_| BudgetExceeded("число записей индекса > u32"))?;
    let total_len = entries
        .len()
        .checked_mul(INDEX_ENTRY_LEN)
        .and_then(|n| INDEX_HEADER_LEN.checked_add(n))
        .and_then(|n| n.checked_add(INDEX_CHECKSUM_LEN))
        .ok_or(BudgetExceeded("переполнение размера индекса"))?;
    if total_len > MAX_INDEX_BYTES {
        return Err(BudgetExceeded("размер индекса BLAS превышает лимит"));
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&INDEX_MAGIC);
    out.extend_from_slice(&INDEX_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    for entry in entries {
        out.extend_from_slice(&entry.pack_id.to_le_bytes());
        out.extend_from_slice(&entry.offset.to_le_bytes());
        out.extend_from_slice(&entry.len.to_le_bytes());
        out.extend_from_slice(&entry.xxh3_64.to_le_bytes());
        out.extend_from_slice(&entry.dedup_key_128.to_le_bytes());
    }
    out.extend_from_slice(&XxHash3_64::oneshot(&out).to_le_bytes());
    Ok(out)
}

/// Проверяет контрольную сумму `XxHash3_64`, заголовок и точную длину индекса `NCIX`.
pub fn decode_index(bytes: &[u8]) -> Result<Vec<PackIndexEntry>, GeoError> {
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(BudgetExceeded("размер индекса BLAS превышает лимит"));
    }
    let Some((body, tail)) = bytes.split_last_chunk::<INDEX_CHECKSUM_LEN>() else {
        return Err(CorruptedBlas("слишком короткий индекс BLAS"));
    };
    if body.len() < INDEX_HEADER_LEN {
        return Err(CorruptedBlas("индекс BLAS короче заголовка"));
    }
    if XxHash3_64::oneshot(body) != u64::from_le_bytes(*tail) {
        return Err(CorruptedBlas("несовпадение xxh3 индекса BLAS"));
    }

    let mut rest = body;
    if read_bytes::<4>(&mut rest)? != INDEX_MAGIC {
        return Err(CorruptedBlas("неверная сигнатура индекса BLAS"));
    }
    if u16::from_le_bytes(read_bytes(&mut rest)?) != INDEX_FORMAT_VERSION {
        return Err(CorruptedBlas("неподдерживаемая версия индекса"));
    }
    let count = count_to_usize(u32::from_le_bytes(read_bytes(&mut rest)?))?;
    if count > MAX_INDEX_ENTRIES {
        return Err(BudgetExceeded("число записей индекса BLAS превышает лимит"));
    }
    let expected = count
        .checked_mul(INDEX_ENTRY_LEN)
        .and_then(|n| INDEX_HEADER_LEN.checked_add(n));
    if expected != Some(body.len()) {
        return Err(CorruptedBlas("несоответствие длины индекса BLAS"));
    }

    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(PackIndexEntry {
            pack_id: u32::from_le_bytes(read_bytes(&mut rest)?),
            offset: u64::from_le_bytes(read_bytes(&mut rest)?),
            len: u32::from_le_bytes(read_bytes(&mut rest)?),
            xxh3_64: u64::from_le_bytes(read_bytes(&mut rest)?),
            dedup_key_128: u128::from_le_bytes(read_bytes(&mut rest)?),
        });
    }
    Ok(entries)
}
