//! Таблица верхнеуровневой геометрии (`TlasTable` в плоском `CSR`-формате)
//! и пространственный индекс `SpatialIndex` на `rstar::RTree` с нарезкой длинных `1D`-элементов.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::DVec3;
use normacore_core::EntityId;
use rstar::{AABB, RTree, RTreeObject};

use crate::ingest_types::{ShardIngestOutput, StoreyTable};
use crate::model::{AnalyticRefineSource, TlasEntry, TlasPart};
use crate::types::{
    Aabb3, GeoError, MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY, StoreyId, TileCoord,
};

/// Конечная заглушка для бесконечных вертикальных границ крайних этажей `StoreyTable` (метры).
const FINITE_Z_BOUND_M: f64 = 1.0e9;

/// Складывает два `u32` с возвратом `GeoError::BudgetExceeded` при переполнении.
fn checked_add_u32(a: u32, b: u32, msg: &'static str) -> Result<u32, GeoError> {
    a.checked_add(b).ok_or(GeoError::BudgetExceeded(msg))
}

/// Плоская `CSR`-таблица всех элементов федерации `TLAS` (0 отдельных `Vec`-аллокаций на элемент).
#[derive(Debug, Clone, Default)]
pub struct TlasTable {
    /// Плоский массив записей элементов федерации.
    entries: Vec<TlasEntry>,
    /// Общий `CSR`-пул геометрических частей всех элементов.
    parts_pool: Vec<TlasPart>,
    /// Источники уточнения `Tier C` по глобальному индексу части в `parts_pool`.
    refine_sources: HashMap<u32, Arc<AnalyticRefineSource>>,
    /// Нормализованная таблица этажей федерации со сшивкой отметок Z.
    storeys: StoreyTable,
    /// Индекс быстрого `O(1)` поиска позиции элемента в `entries` по `EntityId` (`SipHash`).
    entity_index: HashMap<EntityId, usize>,
}

impl TlasTable {
    /// Создаёт пустую таблицу `TlasTable`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Добавляет элемент `entry`, его части `parts` и источники уточнения `Tier C`.
    ///
    /// Проверяет уникальность `entry.entity_id`, границы `refine_sources`
    /// и отсутствие переполнения `u32` (`part_offset`) и `u16` (`part_count`).
    pub fn push_entry(
        &mut self,
        mut entry: TlasEntry,
        parts: &[TlasPart],
        refine_sources: &[(usize, Arc<AnalyticRefineSource>)],
    ) -> Result<(), GeoError> {
        if self.entity_index.contains_key(&entry.entity_id) {
            return Err(GeoError::InvalidGeometry(
                "дублирующийся EntityId в TlasTable",
            ));
        }
        // Проверяем лимиты `CSR`-адресации до мутаций состояния.
        let base_offset = u32::try_from(self.parts_pool.len())
            .map_err(|_| GeoError::BudgetExceeded("переполнение part_offset (u32)"))?;
        let part_count = u16::try_from(parts.len())
            .map_err(|_| GeoError::BudgetExceeded("переполнение part_count (u16)"))?;
        checked_add_u32(
            base_offset,
            u32::from(part_count),
            "переполнение parts_pool",
        )?;

        let mut resolved = Vec::with_capacity(refine_sources.len());
        for (local_idx, src) in refine_sources {
            if *local_idx >= parts.len() {
                return Err(GeoError::InvalidGeometry("индекс refine_source вне частей"));
            }
            let local_u32 = u32::try_from(*local_idx)
                .map_err(|_| GeoError::BudgetExceeded("переполнение индекса refine_source"))?;
            let key = checked_add_u32(base_offset, local_u32, "переполнение refine_source")?;
            resolved.push((key, Arc::clone(src)));
        }

        self.parts_pool.extend_from_slice(parts);
        for (key, src) in resolved {
            self.refine_sources.insert(key, src);
        }
        entry.part_offset = base_offset;
        entry.part_count = part_count;
        let entry_idx = self.entries.len();
        self.entries.push(entry);
        self.entity_index.insert(entry.entity_id, entry_idx);
        Ok(())
    }

    /// Вливает результат пошардового инжеста `ShardIngestOutput` в `TlasTable`.
    ///
    /// Сшивает этажи `shard.storeys` в `self.storeys`, сдвигает `part_offset`
    /// и ключи `refine_sources` на `base_part_offset = parts_pool.len()`.
    pub fn append_shard(&mut self, shard: ShardIngestOutput) -> Result<(), GeoError> {
        let base_offset = u32::try_from(self.parts_pool.len())
            .map_err(|_| GeoError::BudgetExceeded("переполнение part_offset (u32)"))?;
        let shard_parts_len = u32::try_from(shard.parts.len())
            .map_err(|_| GeoError::BudgetExceeded("число частей шарда переполняет u32"))?;
        checked_add_u32(
            base_offset,
            shard_parts_len,
            "переполнение parts_pool (u32)",
        )?;

        // Валидируем этажи, уникальность `EntityId` и границы частей до мутаций.
        if shard.storeys.iter().any(|s| !s.elevation_m.is_finite()) {
            return Err(GeoError::InvalidGeometry(
                "неконечная отметка этажа в шарде",
            ));
        }
        let mut seen_ids = HashSet::with_capacity(shard.entries.len());
        for entry in &shard.entries {
            if self.entity_index.contains_key(&entry.entity_id) || !seen_ids.insert(entry.entity_id)
            {
                return Err(GeoError::InvalidGeometry("дублирующийся EntityId в шарде"));
            }
            let end = entry
                .part_offset
                .checked_add(u32::from(entry.part_count))
                .ok_or(GeoError::InvalidGeometry(
                    "переполнение диапазона частей шарда",
                ))?;
            if end > shard_parts_len {
                return Err(GeoError::InvalidGeometry(
                    "части записи выходят за shard.parts",
                ));
            }
        }
        for &local_key in shard.refine_sources.keys() {
            if local_key >= shard_parts_len {
                return Err(GeoError::InvalidGeometry(
                    "ключ refine_source вне shard.parts",
                ));
            }
            checked_add_u32(base_offset, local_key, "переполнение ключа refine_source")?;
        }

        // Регистрируем/сшиваем этажи шарда и строим ремаппинг `local -> global`.
        let mut storey_remap: HashMap<StoreyId, StoreyId> =
            HashMap::with_capacity(shard.storeys.len());
        for info in shard.storeys {
            let global_id = self
                .storeys
                .register_or_merge(info.name, info.elevation_m)?;
            storey_remap.insert(info.id, global_id);
        }

        self.parts_pool.extend(shard.parts);
        for (local_key, src) in shard.refine_sources {
            let key = checked_add_u32(base_offset, local_key, "переполнение refine_source")?;
            self.refine_sources.insert(key, src);
        }

        self.entries.reserve(shard.entries.len());
        self.entity_index.reserve(shard.entries.len());
        for mut entry in shard.entries {
            entry.storey = storey_remap
                .get(&entry.storey)
                .copied()
                .unwrap_or(entry.storey);
            entry.part_offset =
                checked_add_u32(base_offset, entry.part_offset, "переполнение part_offset")?;
            let idx = self.entries.len();
            self.entity_index.insert(entry.entity_id, idx);
            self.entries.push(entry);
        }
        Ok(())
    }

    /// Собирает единую таблицу `TlasTable` из последовательности результатов инжеста шардов.
    pub fn from_shards(shards: Vec<ShardIngestOutput>) -> Result<Self, GeoError> {
        let mut table = Self::new();
        for shard in shards {
            table.append_shard(shard)?;
        }
        Ok(table)
    }

    /// Возвращает срез всех записей `TlasEntry` в таблице.
    #[must_use]
    pub fn entries(&self) -> &[TlasEntry] {
        &self.entries
    }

    /// Возвращает общий `CSR`-пул геометрических частей `TlasPart`.
    #[must_use]
    pub fn parts_pool(&self) -> &[TlasPart] {
        &self.parts_pool
    }

    /// Возвращает неизменяемую ссылку на таблицу этажей `StoreyTable`.
    #[must_use]
    pub const fn storeys(&self) -> &StoreyTable {
        &self.storeys
    }

    /// Возвращает изменяемую ссылку на таблицу этажей `StoreyTable`.
    pub fn storeys_mut(&mut self) -> &mut StoreyTable {
        &mut self.storeys
    }

    /// Выполняет `O(1)` поиск записи `TlasEntry` по сквозному `EntityId`.
    #[must_use]
    pub fn entry(&self, id: EntityId) -> Option<&TlasEntry> {
        self.entity_index
            .get(&id)
            .and_then(|&idx| self.entries.get(idx))
    }

    /// Возвращает срез геометрических частей `TlasPart`, принадлежащих элементу `entry`.
    #[must_use]
    pub fn parts_of(&self, entry: &TlasEntry) -> &[TlasPart] {
        let Ok(start) = usize::try_from(entry.part_offset) else {
            return &[];
        };
        let Some(end) = start.checked_add(usize::from(entry.part_count)) else {
            return &[];
        };
        self.parts_pool.get(start..end).unwrap_or(&[])
    }

    /// Возвращает источник уточнения `Tier C` для локальной части `local_part_idx`.
    #[must_use]
    pub fn refine_source_of_part(
        &self,
        entry: &TlasEntry,
        local_part_idx: usize,
    ) -> Option<&Arc<AnalyticRefineSource>> {
        if local_part_idx >= usize::from(entry.part_count) {
            return None;
        }
        let local_u32 = u32::try_from(local_part_idx).ok()?;
        let global_key = entry.part_offset.checked_add(local_u32)?;
        self.refine_sources.get(&global_key)
    }

    /// Возвращает число элементов, зарегистрированных в `TlasTable`.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Возвращает `true`, если таблица `TlasTable` пуста.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Запись сегмента `AABB` одного элемента внутри `rstar::RTree`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct IndexedAabb {
    /// Сквозной идентификатор элемента-владельца сегмента.
    entity_id: EntityId,
    /// `3D`-оболочка сегмента в формате `rstar::AABB`.
    envelope: AABB<[f64; 3]>,
}

impl RTreeObject for IndexedAabb {
    type Envelope = AABB<[f64; 3]>;

    fn envelope(&self) -> Self::Envelope {
        self.envelope
    }
}

/// Преобразует валидированный `Aabb3` в оболочку `rstar::AABB<[f64; 3]>`.
fn aabb_to_rstar(aabb: &Aabb3) -> AABB<[f64; 3]> {
    AABB::from_corners(aabb.min().to_array(), aabb.max().to_array())
}

/// Трёхмерный пространственный индекс `rstar::RTree` для `Tile + Halo` и `AABB`-запросов.
#[derive(Debug, Clone, Default)]
pub struct SpatialIndex {
    /// Построенное методом `bulk_load` трёхмерное `R*-дерево` сегментов.
    tree: RTree<IndexedAabb>,
}

impl SpatialIndex {
    /// Строит `SpatialIndex` по таблице `TlasTable` через `rstar::RTree::bulk_load`.
    ///
    /// Индексирует `TlasPart::world_aabb` всех частей (или `entry.aabb`, если частей нет),
    /// нарезая длинные оси по `MAX_SEGMENT_LEN_M`.
    pub fn build(tlas: &TlasTable) -> Result<Self, GeoError> {
        let mut items = Vec::with_capacity(tlas.parts_pool().len().max(tlas.len()));
        for entry in tlas.entries() {
            let parts = tlas.parts_of(entry);
            if parts.is_empty() {
                push_split_segments(&mut items, entry.entity_id, &entry.aabb)?;
            } else {
                for part in parts {
                    push_split_segments(&mut items, entry.entity_id, &part.world_aabb)?;
                }
            }
        }
        Ok(Self {
            tree: RTree::bulk_load(items),
        })
    }

    /// Возвращает детерминированный отсортированный список уникальных `EntityId` в `aabb`.
    #[must_use]
    pub fn query_aabb(&self, aabb: &Aabb3) -> Vec<EntityId> {
        let mut ids: Vec<EntityId> = self
            .tree
            .locate_in_envelope_intersecting(aabb_to_rstar(aabb))
            .map(|item| item.entity_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Выполняет строго `3D` `AABB`-запрос для тайла `tile` с `halo_m` **без** фильтра по `entry.storey`.
    pub fn query_tile_with_halo(
        &self,
        tile: TileCoord,
        tile_size_m: f64,
        halo_m: f64,
        storeys: &StoreyTable,
    ) -> Result<Vec<EntityId>, GeoError> {
        if !tile_size_m.is_finite() || tile_size_m <= 0.0 {
            return Err(GeoError::InvalidGeometry(
                "tile_size_m обязан быть конечным и > 0",
            ));
        }
        if !halo_m.is_finite() || halo_m < 0.0 {
            return Err(GeoError::InvalidGeometry(
                "halo_m обязан быть конечным и >= 0",
            ));
        }

        // Все `i32` представимы в `f64` точно; `+ 1.0` выполняется в `f64` без переполнения.
        let x_lo = f64::from(tile.tx) * tile_size_m - halo_m;
        let x_hi = (f64::from(tile.tx) + 1.0) * tile_size_m + halo_m;
        let y_lo = f64::from(tile.ty) * tile_size_m - halo_m;
        let y_hi = (f64::from(tile.ty) + 1.0) * tile_size_m + halo_m;

        // Заменяем бесконечные границы крайних этажей на `±1e9` м для конечного `Aabb3`.
        let (raw_z_min, raw_z_max) = storeys.z_interval_for(tile.storey);
        let z_lo = if raw_z_min.is_finite() {
            raw_z_min
        } else {
            -FINITE_Z_BOUND_M
        } - halo_m;
        let z_hi = if raw_z_max.is_finite() {
            raw_z_max
        } else {
            FINITE_Z_BOUND_M
        } + halo_m;

        let query_box = Aabb3::try_new(DVec3::new(x_lo, y_lo, z_lo), DVec3::new(x_hi, y_hi, z_hi))?;
        Ok(self.query_aabb(&query_box))
    }

    /// Возвращает суммарное число `AABB`-сегментов в `R*-дереве`.
    #[must_use]
    pub fn segment_count(&self) -> usize {
        self.tree.size()
    }
}

/// Нарезает `aabb` по длинной оси и добавляет результирующие сегменты в буфер для `bulk_load`.
fn push_split_segments(
    items: &mut Vec<IndexedAabb>,
    entity_id: EntityId,
    aabb: &Aabb3,
) -> Result<(), GeoError> {
    for seg in aabb.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)? {
        items.push(IndexedAabb {
            entity_id,
            envelope: aabb_to_rstar(&seg),
        });
    }
    Ok(())
}
