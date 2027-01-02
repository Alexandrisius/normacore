//! Матрица геометрических проверок `ClashMatrix` (`SelectionSet A × SelectionSet B` на `RoaringBitmap`)
//! с каноническим симметричным владением межтайловых пар без перебора `O(N²)`.

use std::collections::{BTreeMap, HashSet};

use normacore_core::EntityId;
use roaring::RoaringBitmap;

use crate::ingest_types::StoreyTable;
use crate::tlas::{SpatialIndex, TlasTable};
use crate::topology::PortTopology;
use crate::types::{Aabb3, GeoError, TileCoord};

/// Множество выбранных элементов федерации поверх сжатого битового набора `RoaringBitmap`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelectionSet(RoaringBitmap);

impl SelectionSet {
    /// Создаёт пустое множество `SelectionSet`.
    #[must_use]
    pub fn new() -> Self {
        Self(RoaringBitmap::new())
    }

    /// Оборачивает готовый `RoaringBitmap` в `SelectionSet`.
    #[must_use]
    pub const fn from_bitmap(bitmap: RoaringBitmap) -> Self {
        Self(bitmap)
    }

    /// Строит `SelectionSet` из произвольного итератора `EntityId`.
    #[must_use]
    pub fn from_entities(entities: impl IntoIterator<Item = EntityId>) -> Self {
        let mut bitmap = RoaringBitmap::new();
        for id in entities {
            bitmap.insert(id.0);
        }
        Self(bitmap)
    }

    /// Добавляет элемент `id` в множество; возвращает `true`, если его раньше не было.
    pub fn insert(&mut self, id: EntityId) -> bool {
        self.0.insert(id.0)
    }

    /// Проверяет принадлежность элемента `id` данному множеству.
    #[must_use]
    pub fn contains(&self, id: EntityId) -> bool {
        self.0.contains(id.0)
    }

    /// Возвращает количество элементов в множестве.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.0.len()
    }

    /// Возвращает `true`, если множество пусто.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Возвращает неизменяемую ссылку на внутренний `RoaringBitmap`.
    #[must_use]
    pub const fn bitmap(&self) -> &RoaringBitmap {
        &self.0
    }

    /// Возвращает объединение двух множеств (`self ∪ other`).
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self(&self.0 | &other.0)
    }

    /// Возвращает пересечение двух множеств (`self ∩ other`).
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        Self(&self.0 & &other.0)
    }

    /// Возвращает разность двух множеств (`self \ other`).
    #[must_use]
    pub fn difference(&self, other: &Self) -> Self {
        Self(&self.0 - &other.0)
    }
}

/// Одно параметрическое правило матрицы проверок (`SelectionSet A × SelectionSet B`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClashRule {
    /// Человекочитаемое имя правила (например, «ОВ × КР балки»).
    pub name: String,
    /// Первое множество проверяемых элементов.
    pub set_a: SelectionSet,
    /// Второе множество проверяемых элементов.
    pub set_b: SelectionSet,
    /// Расширение зоны поиска для зазоров и мягких коллизий (`>= 0.0`, метры).
    pub expansion_m: f64,
    /// Допуск на несмоделированную отделку стадии «П» (`>= 0.0`, метры).
    pub finish_allowance_m: f64,
    /// Игнорировать ли пары элементов, состыкованных в `PortTopology`.
    pub ignore_connected_ports: bool,
    /// Игнорировать ли пары «родитель–часть» из `IfcRelAggregates`.
    pub ignore_aggregates: bool,
    /// Проверять ли только пары внутри одной инженерной системы (`Some(SystemId)`).
    pub same_system_only: bool,
}

/// Матрица правил геометрического сопоставления пар с детерминированным потайловым обходом.
#[derive(Debug, Clone, PartialEq)]
pub struct ClashMatrix {
    /// Зарегистрированные правила отбора пар.
    pub rules: Vec<ClashRule>,
    /// Размер квадратного пространственного тайла в плане по осям X и Y (метры, `> 0.0`).
    pub tile_size_m: f64,
}

impl ClashMatrix {
    /// Создаёт пустую матрицу `ClashMatrix` с валидированным размером тайла `tile_size_m > 0`.
    pub fn new(tile_size_m: f64) -> Result<Self, GeoError> {
        validate_tile_size(tile_size_m)?;
        Ok(Self {
            rules: Vec::new(),
            tile_size_m,
        })
    }

    /// Валидирует допуски правила и добавляет `rule` в матрицу `ClashMatrix`.
    pub fn add_rule(&mut self, rule: ClashRule) -> Result<(), GeoError> {
        validate_rule_margin(&rule)?;
        self.rules.push(rule);
        Ok(())
    }

    /// Выполняет детерминированный потайловый обход всех кандидатных пар матрицы.
    ///
    /// Обходит меньшее из `(set_a, set_b)` и запрашивает соседей в `SpatialIndex` (без `O(N²)`).
    /// Каждой паре `(a, b)` (`a < b`) назначается симметричный канонический тайл-владелец
    /// по центру пересечения расширенных на `0.5 * (expansion_m + finish_allowance_m)` боксов.
    pub fn for_each_tile_candidate_pairs(
        &self,
        tlas: &TlasTable,
        index: &SpatialIndex,
        topology: &PortTopology,
        mut on_tile: impl FnMut(TileCoord, &[(EntityId, EntityId)]),
    ) -> Result<(), GeoError> {
        validate_tile_size(self.tile_size_m)?;
        let mut tile_buckets: BTreeMap<TileCoord, Vec<(EntityId, EntityId)>> = BTreeMap::new();
        let dedup_across_rules = self.rules.len() > 1;
        let mut seen_pairs: HashSet<(EntityId, EntityId)> = HashSet::new();

        for rule in &self.rules {
            let total_margin = validate_rule_margin(rule)?;
            if rule.set_a.is_empty() || rule.set_b.is_empty() {
                continue;
            }
            let (outer_set, inner_set) = if rule.set_a.len() <= rule.set_b.len() {
                (&rule.set_a, &rule.set_b)
            } else {
                (&rule.set_b, &rule.set_a)
            };
            let half_margin = 0.5 * total_margin;

            for raw_outer in outer_set.bitmap() {
                let outer_id = EntityId(raw_outer);
                let Some(outer_entry) = tlas.entry(outer_id) else {
                    continue;
                };
                let query_box = outer_entry.aabb.expanded(total_margin)?;
                for inner_id in index.query_aabb(&query_box) {
                    if inner_id == outer_id || !inner_set.contains(inner_id) {
                        continue;
                    }
                    // В пересечении `set_a ∩ set_b` берём пару ровно один раз (`outer_id < inner_id`).
                    if outer_id > inner_id
                        && outer_set.contains(inner_id)
                        && inner_set.contains(outer_id)
                    {
                        continue;
                    }
                    let Some(inner_entry) = tlas.entry(inner_id) else {
                        continue;
                    };
                    if outer_entry.aabb.min_distance_to(&inner_entry.aabb) > total_margin {
                        continue;
                    }

                    let pair = if outer_id < inner_id {
                        (outer_id, inner_id)
                    } else {
                        (inner_id, outer_id)
                    };
                    let same_sys_mismatch = rule.same_system_only
                        && (outer_entry.system_id != inner_entry.system_id
                            || outer_entry.system_id.is_none());
                    let filtered = (rule.ignore_aggregates
                        && topology.is_aggregate_pair(pair.0, pair.1))
                        || (rule.ignore_connected_ports && topology.are_connected(pair.0, pair.1))
                        || same_sys_mismatch;
                    if filtered || (dedup_across_rules && !seen_pairs.insert(pair)) {
                        continue;
                    }

                    let owner = canonical_owner_tile(
                        &outer_entry.aabb,
                        &inner_entry.aabb,
                        half_margin,
                        self.tile_size_m,
                        tlas.storeys(),
                    )?;
                    tile_buckets.entry(owner).or_default().push(pair);
                }
            }
        }

        for (tile, mut pairs) in tile_buckets {
            pairs.sort_unstable();
            pairs.dedup();
            if !pairs.is_empty() {
                on_tile(tile, &pairs);
            }
        }
        Ok(())
    }

    /// Собирает детерминированный отсортированный список уникальных кандидатных пар.
    pub fn collect_candidate_pairs(
        &self,
        tlas: &TlasTable,
        index: &SpatialIndex,
        topology: &PortTopology,
    ) -> Result<Vec<(EntityId, EntityId)>, GeoError> {
        let mut all_pairs = Vec::new();
        self.for_each_tile_candidate_pairs(tlas, index, topology, |_tile, pairs| {
            all_pairs.extend_from_slice(pairs);
        })?;
        all_pairs.sort_unstable();
        all_pairs.dedup();
        Ok(all_pairs)
    }
}

/// Проверяет корректность размера тайла (`> 0.0` и конечность).
fn validate_tile_size(tile_size_m: f64) -> Result<(), GeoError> {
    if !tile_size_m.is_finite() || tile_size_m <= 0.0 {
        return Err(GeoError::InvalidGeometry(
            "размер тайла обязан быть конечным и > 0",
        ));
    }
    Ok(())
}

/// Проверяет неотрицательность и конечность допусков правила, возвращая `total_margin`.
fn validate_rule_margin(rule: &ClashRule) -> Result<f64, GeoError> {
    if !rule.expansion_m.is_finite() || rule.expansion_m < 0.0 {
        return Err(GeoError::InvalidGeometry(
            "expansion_m обязан быть конечным и >= 0",
        ));
    }
    if !rule.finish_allowance_m.is_finite() || rule.finish_allowance_m < 0.0 {
        return Err(GeoError::InvalidGeometry(
            "finish_allowance_m обязан быть конечным и >= 0",
        ));
    }
    let total_margin = rule.expansion_m + rule.finish_allowance_m;
    if !total_margin.is_finite() {
        return Err(GeoError::InvalidGeometry(
            "переполнение суммы допусков ClashRule",
        ));
    }
    Ok(total_margin)
}

/// Вычисляет симметричный канонический тайл-владелец пары по центру пересечения расширенных `Aabb3`.
fn canonical_owner_tile(
    aabb_a: &Aabb3,
    aabb_b: &Aabb3,
    pad: f64,
    tile_size_m: f64,
    storeys: &StoreyTable,
) -> Result<TileCoord, GeoError> {
    let expanded_a = aabb_a.expanded(pad)?;
    let expanded_b = aabb_b.expanded(pad)?;
    let center = if let Some(inter) = expanded_a.intersection_box(&expanded_b) {
        inter.center()
    } else {
        // Симметричная средняя точка на случай `1 ULP` погрешности `f64` при `d == total_margin`.
        (expanded_a.min().max(expanded_b.min()) + expanded_a.max().min(expanded_b.max())) * 0.5
    };
    let tx = floor_div_i32(center.x, tile_size_m)?;
    let ty = floor_div_i32(center.y, tile_size_m)?;
    Ok(TileCoord {
        storey: storeys.storey_for_z(center.z),
        tx,
        ty,
    })
}

/// Точно вычисляет `floor(coord / tile_size_m)` с переводом в `i32` без сужающих `as`-кастов.
fn floor_div_i32(coord: f64, tile_size_m: f64) -> Result<i32, GeoError> {
    let floored = (coord / tile_size_m).floor();
    if !floored.is_finite() {
        return Err(GeoError::InvalidGeometry(
            "неконечный индекс пространственного тайла",
        ));
    }
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&floored) {
        return Err(GeoError::BudgetExceeded(
            "индекс пространственного тайла переполняет i32",
        ));
    }
    if floored.abs() < 0.5 {
        return Ok(0);
    }

    // Декодируем целое `IEEE-754` `f64` в диапазоне `[i32::MIN, i32::MAX]` строго через `to_bits()`.
    let bits = floored.to_bits();
    let is_negative = (bits >> 63) != 0;
    let exponent_biased = (bits >> 52) & 0x7FF;
    if exponent_biased < 1023 {
        return Ok(0);
    }
    let mantissa = (1u64 << 52) | (bits & ((1u64 << 52) - 1));
    let magnitude = mantissa >> 52u64.saturating_sub(exponent_biased - 1023);

    if is_negative {
        if magnitude == (1u64 << 31) {
            return Ok(i32::MIN);
        }
        let mag_i32 = i32::try_from(magnitude)
            .map_err(|_| GeoError::BudgetExceeded("индекс тайла переполняет i32"))?;
        Ok(-mag_i32)
    } else {
        i32::try_from(magnitude)
            .map_err(|_| GeoError::BudgetExceeded("индекс тайла переполняет i32"))
    }
}
