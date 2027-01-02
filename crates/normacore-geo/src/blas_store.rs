//! 100% safe out-of-core хранилище `BLAS` с LRU-кэшем без `unsafe`/`rkyv`/`mmap` (`<= 256 МБ`).

use crate::blas_codec::{PackIndexEntry, decode_blas, decode_index, encode_blas, encode_index};
use crate::model::BlasMesh;
use crate::types::GeoError::{self, BlasNotFound, BudgetExceeded, CorruptedBlas, InvalidGeometry};
use crate::types::{BlasId, MAX_BLAS_COMPRESSED_BYTES as MAX_BLK, MAX_INDEX_BYTES, MemoryBudget};
use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

// Имя файла индекса и per-thread кэш read-only хэндлов Windows для `BlasStore`.
const INDEX_FILE: &str = "index.ncidx";
#[cfg(windows)]
type WinBucket = Mutex<HashMap<u32, File>>;
#[cfg(windows)]
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
#[cfg(windows)]
thread_local! {
    static THREAD_HANDLES: std::cell::RefCell<Vec<(u64, Arc<WinBucket>)>> = const { std::cell::RefCell::new(Vec::new()) };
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
/// Адаптивный `O(log N)` LRU-кэш: слоты `(mesh, bytes, tick)`, порядок `BTreeMap`, байты, тик и счётчики `s`.
#[derive(Default)]
struct LruCache {
    m: HashMap<BlasId, (Arc<BlasMesh>, usize, u64)>,
    q: BTreeMap<u64, BlasId>,
    used: usize,
    clock: u64,
    s: BlasCacheStats,
}
impl LruCache {
    /// Обновляет LRU-позицию элемента и при `hit` увеличивает счётчик попаданий.
    fn touch(&mut self, id: BlasId, hit: bool) -> Option<Arc<BlasMesh>> {
        let (mesh, _, tick) = self.m.get_mut(&id)?;
        let (old, now) = (std::mem::replace(tick, self.clock), self.clock);
        self.clock = now.wrapping_add(1);
        self.s.hits = self.s.hits.saturating_add(u64::from(hit));
        self.q.remove(&old);
        self.q.insert(now, id);
        Some(Arc::clone(mesh))
    }
    /// Фиксирует промах и кэширует `mesh` в рамках `b` (гиганты не кэшируются).
    fn insert_miss(&mut self, id: BlasId, mesh: Arc<BlasMesh>, b: MemoryBudget) -> Arc<BlasMesh> {
        self.s.misses = self.s.misses.saturating_add(1);
        let bytes = mesh.estimated_bytes();
        if b.max_entries() == 0 || bytes > b.max_bytes() {
            return mesh;
        }
        if let Some(hit) = self.touch(id, false) {
            return hit;
        }
        while (self.m.len() >= b.max_entries() || self.used.saturating_add(bytes) > b.max_bytes())
            && let Some((_, vb, _)) = self.q.pop_first().and_then(|(_, i)| self.m.remove(&i))
        {
            self.used = self.used.saturating_sub(vb);
            self.s.evictions = self.s.evictions.saturating_add(1);
        }
        let now = self.clock;
        (self.clock, self.used) = (now.wrapping_add(1), self.used.saturating_add(bytes));
        self.q.insert(now, id);
        self.m.insert(id, (Arc::clone(&mesh), bytes, now));
        mesh
    }
}
/// Состояние дискового бэкенда `BlasStore`: каталог, активный pack-файл, ленивый `flush` и читатели.
struct DiskState {
    dir: PathBuf,
    pack_id: u32,
    writer: Option<Mutex<BufWriter<File>>>,
    len: u64,
    flushed: AtomicU64,
    save_lock: Mutex<()>,
    #[cfg(unix)]
    readers: Mutex<HashMap<u32, Arc<File>>>,
    #[cfg(windows)]
    gid: u64,
    #[cfg(windows)]
    buckets: Mutex<Vec<std::sync::Weak<WinBucket>>>,
}
impl DiskState {
    /// Сбрасывает `BufWriter` на диск, если `flushed < len`, и обновляет `flushed`.
    fn flush_active(&self) -> Result<(), GeoError> {
        if let Some(mtx) = &self.writer {
            let mut w = lock_unpoison(mtx);
            if self.flushed.load(Ordering::Acquire) < self.len {
                w.flush()?;
                self.flushed.store(self.len, Ordering::Release);
            }
        }
        Ok(())
    }
    /// Дописывает сжатый блок `data` длиной `n` в активный pack-файл с ротацией по `limit`.
    fn append(&mut self, data: &[u8], n: u64, limit: u64) -> Result<(u32, u64), GeoError> {
        if self.writer.is_none() {
            let cur = regular_len_opt(&pack(&self.dir, self.pack_id))?.unwrap_or(0);
            (self.len, *self.flushed.get_mut()) = (cur, cur);
        }
        while self.len > 0 && self.len.saturating_add(n) > limit {
            let next = self.pack_id.checked_add(1).ok_or(BudgetExceeded("pack"))?;
            let nl = regular_len_opt(&pack(&self.dir, next))?.unwrap_or(0);
            self.flush_active()?;
            self.writer = None;
            (self.pack_id, self.len, *self.flushed.get_mut()) = (next, nl, nl);
        }
        let end = self.len.checked_add(n).ok_or(BudgetExceeded("pack len"))?;
        let mtx = if let Some(existing) = &mut self.writer {
            existing
        } else {
            let path = pack(&self.dir, self.pack_id);
            let file = open_file(&path, |o| o.create(true).append(true))?;
            self.writer.insert(Mutex::new(BufWriter::new(file)))
        };
        let res = lock_unpoison(mtx).write_all(data);
        res.inspect_err(|_| self.writer = None)?;
        Ok((self.pack_id, std::mem::replace(&mut self.len, end)))
    }
    /// Читает `len` байт блока `e` на Unix через разделяемый пул `Arc<File>` и `read_at`.
    #[cfg(unix)]
    fn read_block(&self, e: PackIndexEntry, len: usize) -> Result<Vec<u8>, GeoError> {
        let file = if let Some(f) = lock_unpoison(&self.readers).get(&e.pack_id).cloned() {
            f
        } else {
            let f = Arc::new(open_pack_ro(&self.dir, e.pack_id)?);
            Arc::clone(lock_unpoison(&self.readers).entry(e.pack_id).or_insert(f))
        };
        read_at_file(&file, e.offset, len).map_err(GeoError::from)
    }
    /// Читает `len` байт блока `e` на Windows через per-thread бакет, очищаемый в `Drop`.
    #[cfg(windows)]
    fn read_block(&self, e: PackIndexEntry, len: usize) -> Result<Vec<u8>, GeoError> {
        let bucket = THREAD_HANDLES.with(|cell| {
            let mut list = cell.borrow_mut();
            if let Some(pos) = list.iter().position(|(gid, _)| *gid == self.gid) {
                list[pos..].rotate_left(1);
                return Arc::clone(&list[list.len() - 1].1);
            }
            if list.len() >= 32 {
                list.remove(0); // Лимит per-thread бакетов хэндлов в потоке (32).
            }
            let bk = Arc::new(WinBucket::default());
            let mut bs = lock_unpoison(&self.buckets);
            bs.retain(|weak| weak.strong_count() > 0);
            bs.push(Arc::downgrade(&bk));
            list.push((self.gid, Arc::clone(&bk)));
            bk
        });
        let mut map = lock_unpoison(&bucket);
        let file = match map.entry(e.pack_id) {
            Entry::Occupied(occ) => occ.into_mut(),
            Entry::Vacant(vac) => vac.insert(open_pack_ro(&self.dir, e.pack_id)?),
        };
        read_at_file(file, e.offset, len).map_err(GeoError::from)
    }
}
#[cfg(windows)]
impl Drop for DiskState {
    fn drop(&mut self) {
        let ws = std::mem::take(&mut *lock_unpoison(&self.buckets));
        for bk in ws.into_iter().filter_map(|w| w.upgrade()) {
            lock_unpoison(&bk).clear();
        }
    }
}
/// Бэкенд хранения сжатых блоков `BLAS`: в памяти или на диске (`pack_XXXX.ncblas`).
enum StoreBackend {
    InMemory(Vec<Vec<u8>>),
    Disk(DiskState),
}
/// Потокобезопасное 100% safe хранилище дедуплицированных шаблонов `BLAS` (`Send + Sync`).
pub struct BlasStore {
    entries: Vec<PackIndexEntry>,
    dedup: HashMap<u128, BlasId>,
    backend: StoreBackend,
    budget: MemoryBudget,
    max_pack_bytes: u64,
    cache: Mutex<LruCache>,
}
impl BlasStore {
    /// Создаёт `BlasStore` в памяти с заданным бюджетом LRU-кэша `budget`.
    #[must_use]
    pub fn in_memory(budget: MemoryBudget) -> Self {
        Self {
            entries: Vec::new(),
            dedup: HashMap::new(),
            backend: StoreBackend::InMemory(Vec::new()),
            budget,
            max_pack_bytes: crate::types::MAX_PACK_BYTES,
            cache: Mutex::default(),
        }
    }
    /// Открывает или создаёт дисковое хранилище `BlasStore` в каталоге `dir` с лимитом `256 МБ`.
    pub fn open_dir(dir: impl AsRef<Path>, budget: MemoryBudget) -> Result<Self, GeoError> {
        Self::open_dir_with_pack_limit(dir, budget, crate::types::MAX_PACK_BYTES)
    }
    /// Открывает или создаёт дисковое хранилище `BlasStore` с настраиваемым лимитом pack-файла.
    pub fn open_dir_with_pack_limit(
        dir: impl AsRef<Path>,
        budget: MemoryBudget,
        max_pack_bytes: u64,
    ) -> Result<Self, GeoError> {
        if max_pack_bytes == 0 {
            return Err(InvalidGeometry("лимит размера pack-файла должен быть > 0"));
        }
        let (dir, mut s) = (dir.as_ref().to_path_buf(), Self::in_memory(budget));
        fs::create_dir_all(&dir)?;
        let (idx_p, mut pack_id, mut len) = (dir.join(INDEX_FILE), 0u32, 0);
        s.max_pack_bytes = max_pack_bytes;
        if let Some(sz) = regular_len_opt(&idx_p)? {
            let lim = u64::try_from(MAX_INDEX_BYTES).unwrap_or(u64::MAX);
            let mut raw = Vec::new();
            if sz <= lim {
                let f = open_file(&idx_p, |o| o.read(true))?;
                f.take(lim.saturating_add(1)).read_to_end(&mut raw)?;
            }
            if sz > lim || raw.len() > MAX_INDEX_BYTES {
                return Err(BudgetExceeded("файл индекса превышает лимит"));
            }
            s.entries = decode_index(&raw)?;
            s.dedup.reserve(s.entries.len());
            let mut sizes = HashMap::new();
            for (idx, e) in s.entries.iter().enumerate() {
                let ok = usize::try_from(e.len).is_ok_and(|l| l > 0 && l <= MAX_BLK);
                let (end, pid) = (e.offset.checked_add(u64::from(e.len)), e.pack_id);
                let fsize = match sizes.entry(pid) {
                    Entry::Occupied(occ) => *occ.get(),
                    Entry::Vacant(vac) => *vac.insert(ensure_regular_file(&pack(&dir, pid))?),
                };
                if !ok || end.is_none_or(|x| x > fsize) {
                    return Err(CorruptedBlas("индекс выходит за границы pack"));
                }
                let id = BlasId(u32::try_from(idx).map_err(|_| BudgetExceeded("индекс"))?);
                s.dedup.entry(e.dedup_key_128).or_insert(id);
                pack_id = pack_id.max(pid);
            }
            len = sizes.get(&pack_id).copied().unwrap_or(0);
        }
        s.backend = StoreBackend::Disk(DiskState {
            dir,
            pack_id,
            writer: None,
            len,
            flushed: AtomicU64::new(len),
            save_lock: Mutex::new(()),
            #[cfg(unix)]
            readers: Mutex::default(),
            #[cfg(windows)]
            gid: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            #[cfg(windows)]
            buckets: Mutex::default(),
        });
        Ok(s)
    }
    /// Дедуплицирует, сжимает и сохраняет меш-шаблон, возвращая плотный `BlasId`.
    pub fn insert_mesh(
        &mut self,
        vertices: &[glam::DVec3],
        indices: &[[u32; 3]],
        chord_error_m: f64,
        component_samples: &[glam::DVec3],
    ) -> Result<BlasId, GeoError> {
        let enc = encode_blas(vertices, indices, chord_error_m, component_samples)?;
        if let Some(&id) = self.dedup.get(&enc.dedup_key_128) {
            return Ok(id);
        }
        if self.entries.len() >= crate::types::MAX_INDEX_ENTRIES {
            return Err(BudgetExceeded("превышен лимит MAX_INDEX_ENTRIES"));
        }
        let id = BlasId(u32::try_from(self.entries.len()).map_err(|_| BudgetExceeded("BLAS"))?);
        let len = u32::try_from(enc.compressed.len()).map_err(|_| BudgetExceeded("блок"))?;
        let n = u64::from(len);
        let (pack_id, offset) = match &mut self.backend {
            StoreBackend::InMemory(ps) => {
                let cur = u64::try_from(ps.last().map_or(0, Vec::len)).unwrap_or(u64::MAX);
                if ps.is_empty() || (cur > 0 && cur.saturating_add(n) > self.max_pack_bytes) {
                    ps.push(Vec::new());
                }
                let pack = ps.last_mut().ok_or(CorruptedBlas("нет pack"))?;
                let off = u64::try_from(pack.len()).map_err(|_| BudgetExceeded("offset"))?;
                pack.extend_from_slice(&enc.compressed);
                let pid = u32::try_from(ps.len() - 1).map_err(|_| BudgetExceeded("pack"))?;
                (pid, off)
            }
            StoreBackend::Disk(d) => d.append(&enc.compressed, n, self.max_pack_bytes)?,
        };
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
    /// Атомарно и потокобезопасно сохраняет индекс `index.ncidx` на диск.
    pub fn save_index(&self) -> Result<(), GeoError> {
        if let StoreBackend::Disk(d) = &self.backend {
            let _save_guard = lock_unpoison(&d.save_lock);
            d.flush_active()?;
            let encoded = encode_index(&self.entries)?;
            let (tmp, idx) = (d.dir.join("index.ncidx.tmp"), d.dir.join(INDEX_FILE));
            regular_len_opt(&tmp).and_then(|_| regular_len_opt(&idx))?;
            let mut f = open_file(&tmp, |o| o.create(true).write(true).truncate(true))?;
            f.write_all(&encoded).and_then(|()| f.sync_all())?;
            drop(f);
            fs::rename(&tmp, &idx)?;
        }
        Ok(())
    }
    /// Возвращает `Arc<BlasMesh>` по идентификатору `id` через LRU-кэш или безопасный `pread`.
    pub fn get(&self, id: BlasId) -> Result<Arc<BlasMesh>, GeoError> {
        let idx = usize::try_from(id.0).map_err(|_| BlasNotFound(id.0))?;
        let &e = self.entries.get(idx).ok_or(BlasNotFound(id.0))?;
        if let Some(hit) = lock_unpoison(&self.cache).touch(id, true) {
            return Ok(hit);
        }
        let blk = usize::try_from(e.len).unwrap_or(0);
        let len = (blk > 0 && blk <= MAX_BLK).then_some(blk);
        let len = len.ok_or(CorruptedBlas("недопустимая длина блока BLAS"))?;
        let mesh = match &self.backend {
            StoreBackend::InMemory(ps) => {
                let pid = usize::try_from(e.pack_id).unwrap_or(usize::MAX);
                let s = usize::try_from(e.offset).unwrap_or(usize::MAX);
                let raw = ps.get(pid).and_then(|p| p.get(s..s.checked_add(len)?));
                decode_blas(raw.ok_or(CorruptedBlas("pack"))?, e.xxh3_64)?
            }
            StoreBackend::Disk(d) => {
                let end = e.offset.saturating_add(u64::from(e.len));
                if e.pack_id == d.pack_id && end > d.flushed.load(Ordering::Acquire) {
                    d.flush_active()?;
                }
                decode_blas(&d.read_block(e, len)?, e.xxh3_64)?
            }
        };
        Ok(lock_unpoison(&self.cache).insert_miss(id, Arc::new(mesh), self.budget))
    }
    /// Очищает per-thread кэш read-only файловых хэндлов текущего потока (на Unix — no-op).
    pub fn drop_thread_handles() {
        #[cfg(windows)]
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
        let mut out = c.s;
        (out.cached_entries, out.cached_bytes) = (c.m.len(), c.used);
        out.total_templates = self.entries.len();
        out.pack_count = match &self.backend {
            StoreBackend::InMemory(ps) => ps.len(),
            StoreBackend::Disk(d) if self.is_empty() && d.len == 0 && d.writer.is_none() => 0,
            StoreBackend::Disk(d) => d.pack_id.saturating_add(1).try_into().unwrap_or(usize::MAX),
        };
        out
    }
}
/// Захватывает `Mutex`, безопасно восстанавливаясь при poisoning без паники.
fn lock_unpoison<T>(mtx: &Mutex<T>) -> MutexGuard<'_, T> {
    mtx.lock().unwrap_or_else(PoisonError::into_inner)
}
/// Формирует путь к pack-файлу `pack_XXXX.ncblas` в каталоге `dir`.
fn pack(dir: &Path, pack_id: u32) -> PathBuf {
    dir.join(format!("pack_{pack_id:04}.ncblas"))
}
/// Проверяет, что путь — обычный файл (не симлинк и не спецфайл), и возвращает размер.
fn ensure_regular_file(path: &Path) -> Result<u64, GeoError> {
    let meta = fs::symlink_metadata(path)?;
    let (ok, len) = (meta.file_type().is_file(), meta.len());
    ok.then_some(len).ok_or(CorruptedBlas("не обычный файл"))
}
/// Возвращает размер обычного файла или `None`, если путь не существует (симлинк отклоняется).
fn regular_len_opt(path: &Path) -> Result<Option<u64>, GeoError> {
    match ensure_regular_file(path) {
        Ok(len) => Ok(Some(len)),
        Err(GeoError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}
/// Проверяет регулярность pack-файла до и после открытия и открывает его только на чтение.
fn open_pack_ro(dir: &Path, pack_id: u32) -> Result<File, GeoError> {
    let p = pack(dir, pack_id);
    ensure_regular_file(&p)?;
    let file = open_file(&p, |o| o.read(true))?;
    if !file.metadata()?.file_type().is_file() {
        return Err(CorruptedBlas("не обычный файл"));
    }
    Ok(file)
}
/// Открывает файл с опциями `f` и совместным доступом (`share_mode(0x7)` на Windows).
fn open_file(p: &Path, f: impl FnOnce(&mut OpenOptions) -> &mut OpenOptions) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut opts, 0x7); // совместный доступ чтения, записи и удаления
    f(&mut opts).open(p)
}
/// Выполняет полный цикл позиционного чтения `len` байт из `file` со смещения `off` без `unsafe`.
fn read_at_file(file: &File, off: u64, len: usize) -> io::Result<Vec<u8>> {
    let (mut buf, mut done) = (vec![0u8; len], 0usize);
    while done < len {
        let delta = u64::try_from(done).map_err(|_| io::ErrorKind::InvalidInput)?;
        let pos = off.checked_add(delta).ok_or(io::ErrorKind::InvalidInput)?;
        #[cfg(unix)]
        let step = std::os::unix::fs::FileExt::read_at(file, &mut buf[done..], pos);
        #[cfg(windows)]
        let step = std::os::windows::fs::FileExt::seek_read(file, &mut buf[done..], pos);
        match step {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => done = done.saturating_add(read),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(buf)
}
/// Статическая проверка потокобезопасности `BlasStore: Send + Sync`.
const fn assert_send_sync<T: Send + Sync>() {}
const _: () = assert_send_sync::<BlasStore>();
