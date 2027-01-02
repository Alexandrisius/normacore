//! 100% safe out-of-core хранилище дедуплицированных шаблонов `BLAS` с адаптивным LRU-кэшем.
//!
//! Без `unsafe`, `rkyv` и `memmap2` (`ADR-0002`): сжатые `zstd`-блоки в памяти или pack-файлах
//! `<= 256 МБ`, чтение через безопасный `pread` (`read_at` / `seek_read`) и лимит `MemoryBudget`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use glam::DVec3;

use crate::blas_codec::{PackIndexEntry, decode_blas, decode_index, encode_blas, encode_index};
use crate::model::BlasMesh;
use crate::types::GeoError::{self, BlasNotFound, BudgetExceeded, CorruptedBlas};
use crate::types::{BlasId, MAX_BLAS_COMPRESSED_BYTES, MAX_PACK_BYTES, MemoryBudget};

// Константы дискового хранилища: имя индекса, лимит хэндлов потока и Windows `share_mode`.
const INDEX_FILE_NAME: &str = "index.ncidx";
const MAX_THREAD_HANDLES: usize = 32;
#[cfg(windows)]
const WIN_SHARE_ALL: u32 = 0x7;

/// Монотонный счётчик поколений `BlasStore` для изоляции thread-local кэша хэндлов.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    // Per-thread LRU-кэш read-only хэндлов `(generation, pack_id) -> File`.
    static THREAD_HANDLES: RefCell<Vec<((u64, u32), File)>> = const { RefCell::new(Vec::new()) };
}

/// Снимок метрик оперативного LRU-кэша и pack-хранилища `BlasStore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlasCacheStats {
    /// Число попаданий в оперативный LRU-кэш.
    pub hits: u64,
    /// Число промахов кэша (чтений и декодирований из хранилища).
    pub misses: u64,
    /// Число вытеснений шаблонов из кэша по `MemoryBudget`.
    pub evictions: u64,
    /// Текущее число шаблонов в оперативном LRU-кэше.
    pub cached_entries: usize,
    /// Текущая оценка памяти кэшированных шаблонов в байтах.
    pub cached_bytes: usize,
    /// Общее число уникальных шаблонов `BLAS` в хранилище.
    pub total_templates: usize,
    /// Число pack-файлов (или буферов в памяти) в хранилище.
    pub pack_count: usize,
}

/// Слот LRU-кэша: `Arc<BlasMesh>`, оценка памяти в байтах и логический тик обращения.
struct CacheSlot {
    mesh: Arc<BlasMesh>,
    bytes: usize,
    tick: u64,
}

/// Адаптивный `O(log N)` LRU-кэш: `SipHash`-слоты, порядок `BTreeMap` и счётчики метрик.
#[derive(Default)]
struct LruCache {
    slots: HashMap<BlasId, CacheSlot>,
    order: BTreeMap<u64, BlasId>,
    used_bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl LruCache {
    /// Обновляет LRU-позицию существующего элемента и при `count_hit` увеличивает `hits`.
    fn touch(&mut self, id: BlasId, count_hit: bool) -> Option<Arc<BlasMesh>> {
        let slot = self.slots.get_mut(&id)?;
        let old_tick = std::mem::replace(&mut slot.tick, self.clock);
        self.clock = self.clock.wrapping_add(1);
        self.order.remove(&old_tick);
        self.order.insert(slot.tick, id);
        if count_hit {
            self.hits = self.hits.saturating_add(1);
        }
        Some(Arc::clone(&slot.mesh))
    }

    /// Фиксирует промах и кэширует `mesh` в рамках `b` (гиганты возвращаются без кэширования).
    fn insert_miss(&mut self, id: BlasId, mesh: Arc<BlasMesh>, b: MemoryBudget) -> Arc<BlasMesh> {
        self.misses = self.misses.saturating_add(1);
        let bytes = mesh.estimated_bytes();
        if b.max_entries() == 0 || bytes > b.max_bytes() {
            return mesh;
        }
        // Параллельный поток мог успеть вставить `id` во время нашего чтения вне замка.
        if let Some(existing) = self.touch(id, false) {
            return existing;
        }
        while self.slots.len() >= b.max_entries()
            || self.used_bytes.saturating_add(bytes) > b.max_bytes()
        {
            let Some(v) = self
                .order
                .pop_first()
                .and_then(|(_, vid)| self.slots.remove(&vid))
            else {
                break;
            };
            self.used_bytes = self.used_bytes.saturating_sub(v.bytes);
            self.evictions = self.evictions.saturating_add(1);
        }
        let tick = self.clock;
        self.clock = self.clock.wrapping_add(1);
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        self.order.insert(tick, id);
        self.slots.insert(
            id,
            CacheSlot {
                mesh: Arc::clone(&mesh),
                bytes,
                tick,
            },
        );
        mesh
    }
}

/// Бэкенд хранения сжатых блоков `BLAS`: в памяти (`packs`) или на диске (`pack_XXXX.ncblas`).
enum StoreBackend {
    InMemory {
        packs: Vec<Vec<u8>>,
    },
    Disk {
        dir: PathBuf,
        generation: u64,
        active_pack_id: u32,
        active_writer: Option<Mutex<BufWriter<File>>>,
        active_len: u64,
    },
}

/// Потокобезопасное 100% safe хранилище дедуплицированных шаблонов `BLAS` (`Send + Sync`).
pub struct BlasStore {
    entries: Vec<PackIndexEntry>,
    dedup: HashMap<u128, BlasId>,
    backend: StoreBackend,
    budget: MemoryBudget,
    cache: Mutex<LruCache>,
}

impl BlasStore {
    /// Создаёт `BlasStore` в памяти с заданным бюджетом LRU-кэша `budget`.
    #[must_use]
    pub fn in_memory(budget: MemoryBudget) -> Self {
        Self {
            entries: Vec::new(),
            dedup: HashMap::new(),
            backend: StoreBackend::InMemory { packs: Vec::new() },
            budget,
            cache: Mutex::default(),
        }
    }

    /// Открывает или создаёт дисковое хранилище `BlasStore` в каталоге `dir`.
    pub fn open_dir(dir: impl AsRef<Path>, budget: MemoryBudget) -> Result<Self, GeoError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        let idx_path = dir.join(INDEX_FILE_NAME);
        let (mut entries, mut dedup, mut active_pack_id, mut active_len) =
            (Vec::new(), HashMap::new(), 0u32, 0u64);

        if idx_path.exists() {
            let mut raw = Vec::new();
            open_file(&idx_path, |o| o.read(true))?.read_to_end(&mut raw)?;
            entries = decode_index(&raw)?;
            dedup.reserve(entries.len());
            let mut pack_sizes = HashMap::new();
            for (idx, e) in entries.iter().enumerate() {
                if !usize::try_from(e.len).is_ok_and(|l| l > 0 && l <= MAX_BLAS_COMPRESSED_BYTES) {
                    return Err(CorruptedBlas("недопустимая длина записи индекса"));
                }
                let end = e
                    .offset
                    .checked_add(u64::from(e.len))
                    .ok_or(CorruptedBlas("offset"))?;
                let fsize = match pack_sizes.entry(e.pack_id) {
                    Entry::Occupied(o) => *o.get(),
                    Entry::Vacant(v) => {
                        let p = dir.join(format!("pack_{:04}.ncblas", e.pack_id));
                        *v.insert(fs::metadata(p)?.len())
                    }
                };
                if end > fsize {
                    return Err(CorruptedBlas("индекс выходит за границы pack"));
                }
                let id = BlasId(u32::try_from(idx).map_err(|_| BudgetExceeded("индекс > u32"))?);
                dedup.entry(e.dedup_key_128).or_insert(id);
                active_pack_id = active_pack_id.max(e.pack_id);
            }
            active_len = pack_sizes.get(&active_pack_id).copied().unwrap_or(0);
        }
        Ok(Self {
            entries,
            dedup,
            backend: StoreBackend::Disk {
                dir,
                generation,
                active_pack_id,
                active_writer: None,
                active_len,
            },
            budget,
            cache: Mutex::default(),
        })
    }

    /// Дедуплицирует, сжимает и сохраняет меш-шаблон, возвращая плотный `BlasId`.
    pub fn insert_mesh(
        &mut self,
        vertices: &[DVec3],
        indices: &[[u32; 3]],
        chord_error_m: f64,
        component_samples: &[DVec3],
    ) -> Result<BlasId, GeoError> {
        let enc = encode_blas(vertices, indices, chord_error_m, component_samples)?;
        if let Some(&existing_id) = self.dedup.get(&enc.dedup_key_128) {
            return Ok(existing_id);
        }
        let next_id =
            u32::try_from(self.entries.len()).map_err(|_| BudgetExceeded("BLAS > u32"))?;
        let len = u32::try_from(enc.compressed.len()).map_err(|_| BudgetExceeded("блок > u32"))?;
        let len_u64 = u64::from(len);
        let (pack_id, offset) = match &mut self.backend {
            StoreBackend::InMemory { packs } => {
                let cur = u64::try_from(packs.last().map_or(0, Vec::len)).unwrap_or(u64::MAX);
                if packs.is_empty() || (cur > 0 && cur.saturating_add(len_u64) > MAX_PACK_BYTES) {
                    packs.push(Vec::new());
                }
                let pid = u32::try_from(packs.len().saturating_sub(1))
                    .map_err(|_| BudgetExceeded("pack > u32"))?;
                let pack = packs
                    .last_mut()
                    .ok_or(CorruptedBlas("нет активного pack"))?;
                let off = u64::try_from(pack.len()).map_err(|_| BudgetExceeded("смещение pack"))?;
                pack.extend_from_slice(&enc.compressed);
                (pid, off)
            }
            StoreBackend::Disk {
                dir,
                active_pack_id,
                active_writer,
                active_len,
                ..
            } => {
                if *active_len > 0 && active_len.saturating_add(len_u64) > MAX_PACK_BYTES {
                    if let Some(mtx) = active_writer.take() {
                        lock_unpoison(&mtx).flush()?;
                    }
                    *active_pack_id = active_pack_id
                        .checked_add(1)
                        .ok_or(BudgetExceeded("pack > u32"))?;
                    *active_len = 0;
                }
                let mtx = if let Some(m) = active_writer {
                    m
                } else {
                    let p = dir.join(format!("pack_{active_pack_id:04}.ncblas"));
                    let f = open_file(&p, |o| o.create(true).append(true))?;
                    *active_len = f.metadata()?.len();
                    active_writer.insert(Mutex::new(BufWriter::new(f)))
                };
                let off = *active_len;
                let mut w = lock_unpoison(mtx);
                let write_res = w.write_all(&enc.compressed).and_then(|()| w.flush());
                drop(w);
                if let Err(err) = write_res {
                    *active_writer = None;
                    return Err(err.into());
                }
                *active_len = active_len
                    .checked_add(len_u64)
                    .ok_or(BudgetExceeded("pack len"))?;
                (*active_pack_id, off)
            }
        };
        let id = BlasId(next_id);
        self.entries.push(PackIndexEntry {
            pack_id,
            offset,
            len,
            xxh3_64: enc.raw_xxh3_64,
            dedup_key_128: enc.dedup_key_128,
        });
        self.dedup.insert(enc.dedup_key_128, id);
        Ok(id)
    }

    /// Сохраняет индекс `index.ncidx` на диск (для `InMemory` является пустой операцией).
    pub fn save_index(&self) -> Result<(), GeoError> {
        let StoreBackend::Disk {
            dir, active_writer, ..
        } = &self.backend
        else {
            return Ok(());
        };
        if let Some(mtx) = active_writer.as_ref() {
            lock_unpoison(mtx).flush()?;
        }
        let encoded = encode_index(&self.entries)?;
        let mut f = open_file(&dir.join(INDEX_FILE_NAME), |o| {
            o.create(true).write(true).truncate(true)
        })?;
        f.write_all(&encoded)?;
        f.flush()?;
        Ok(())
    }

    /// Возвращает `Arc<BlasMesh>` по идентификатору `id` через LRU-кэш или безопасный `pread`.
    pub fn get(&self, id: BlasId) -> Result<Arc<BlasMesh>, GeoError> {
        let idx = usize::try_from(id.0).map_err(|_| BlasNotFound(id.0))?;
        let &entry = self.entries.get(idx).ok_or(BlasNotFound(id.0))?;
        // Шаг 1: короткий поиск в LRU-кэше (мьютекс освобождается до I/O и распаковки).
        if let Some(hit) = lock_unpoison(&self.cache).touch(id, true) {
            return Ok(hit);
        }
        // Шаг 2: чтение сжатого блока и распаковка ВНЕ блокировки кэша.
        let len = usize::try_from(entry.len).map_err(|_| CorruptedBlas("len > usize"))?;
        let mesh = match &self.backend {
            StoreBackend::InMemory { packs } => {
                let pid = usize::try_from(entry.pack_id).map_err(|_| CorruptedBlas("pack_id"))?;
                let start = usize::try_from(entry.offset).map_err(|_| CorruptedBlas("offset"))?;
                let end = start
                    .checked_add(len)
                    .ok_or(CorruptedBlas("переполнение диапазона"))?;
                let slice = packs.get(pid).and_then(|p| p.get(start..end));
                decode_blas(
                    slice.ok_or(CorruptedBlas("выход за границы pack"))?,
                    entry.xxh3_64,
                )?
            }
            StoreBackend::Disk {
                dir, generation, ..
            } => {
                if len == 0 || len > MAX_BLAS_COMPRESSED_BYTES {
                    return Err(CorruptedBlas("недопустимая длина блока BLAS"));
                }
                let block = read_disk(dir, *generation, entry, len)?;
                decode_blas(&block, entry.xxh3_64)?
            }
        };
        // Шаг 3: короткая фиксация промаха и вставка в LRU-кэш с учётом `MemoryBudget`.
        Ok(lock_unpoison(&self.cache).insert_miss(id, Arc::new(mesh), self.budget))
    }

    /// Очищает per-thread LRU-кэш read-only файловых хэндлов текущего потока.
    pub fn drop_thread_handles() {
        THREAD_HANDLES.with(|cell| cell.borrow_mut().clear());
    }

    /// Возвращает число уникальных шаблонов `BLAS` в хранилище.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Возвращает `true`, если в хранилище нет ни одного шаблона `BLAS`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Возвращает снимок метрик LRU-кэша и pack-хранилища.
    #[must_use]
    pub fn stats(&self) -> BlasCacheStats {
        let c = lock_unpoison(&self.cache);
        let pack_count = match &self.backend {
            StoreBackend::InMemory { packs } => packs.len(),
            StoreBackend::Disk {
                active_pack_id,
                active_writer,
                active_len,
                ..
            } => {
                if self.entries.is_empty() && *active_len == 0 && active_writer.is_none() {
                    0
                } else {
                    usize::try_from(*active_pack_id).map_or(usize::MAX, |n| n.saturating_add(1))
                }
            }
        };
        BlasCacheStats {
            hits: c.hits,
            misses: c.misses,
            evictions: c.evictions,
            cached_entries: c.slots.len(),
            cached_bytes: c.used_bytes,
            total_templates: self.entries.len(),
            pack_count,
        }
    }
}

/// Захватывает `Mutex`, безопасно восстанавливаясь при poisoning без паники.
fn lock_unpoison<T>(mtx: &Mutex<T>) -> MutexGuard<'_, T> {
    mtx.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Открывает файл с опциями `f` и совместным доступом (`share_mode(0x7)` на Windows).
fn open_file(p: &Path, f: impl FnOnce(&mut OpenOptions) -> &mut OpenOptions) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    f(&mut opts);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(WIN_SHARE_ALL);
    }
    opts.open(p)
}

/// Читает `len` байт блока `e` из pack-файла через per-thread кэш хэндлов и цикл `pread`.
fn read_disk(dir: &Path, gid: u64, e: PackIndexEntry, len: usize) -> Result<Vec<u8>, GeoError> {
    #[cfg(unix)]
    use std::os::unix::fs::FileExt;
    #[cfg(windows)]
    use std::os::windows::fs::FileExt;

    let mut buf = vec![0u8; len];
    THREAD_HANDLES.with(|cell| -> io::Result<()> {
        let mut handles = cell.borrow_mut();
        let key = (gid, e.pack_id);
        if let Some(idx) = handles.iter().position(|(k, _)| *k == key) {
            let item = handles.remove(idx);
            handles.push(item);
        } else {
            let p = dir.join(format!("pack_{:04}.ncblas", e.pack_id));
            let f = open_file(&p, |o| o.read(true))?;
            if handles.len() >= MAX_THREAD_HANDLES {
                handles.remove(0);
            }
            handles.push((key, f));
        }
        let (_, file) = handles
            .last()
            .ok_or_else(|| io::Error::other("нет хэндла pack"))?;
        let mut done = 0usize;
        while done < buf.len() {
            let delta = u64::try_from(done).map_err(|_| io::ErrorKind::InvalidInput)?;
            let pos = e
                .offset
                .checked_add(delta)
                .ok_or(io::ErrorKind::InvalidInput)?;
            #[cfg(unix)]
            let step = file.read_at(&mut buf[done..], pos);
            #[cfg(windows)]
            let step = file.seek_read(&mut buf[done..], pos);
            match step {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => done = done.saturating_add(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    })?;
    Ok(buf)
}

/// Проверка на этапе компиляции, что `BlasStore` реализует `Send + Sync`.
/// Статическая проверка потокобезопасности `BlasStore: Send + Sync`.
const fn assert_send_sync<T: Send + Sync>() {}
const _: () = assert_send_sync::<BlasStore>();
