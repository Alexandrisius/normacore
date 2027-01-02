//! Матрица проверок `ClashMatrix` (`RoaringBitmap`) с симметричным владением межтайловых пар.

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
        Self(entities.into_iter().map(|id| id.0).collect())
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
    /// Выполняет детерминированный потайловый обход всех кандидатных пар матрицы без `O(N²)`.
    /// Назначает каждой паре `(a, b)` (`a < b`) симметричный тайл-владелец по расширенным `Aabb3`.
    pub fn for_each_tile_candidate_pairs(
        &self,
        tlas: &TlasTable,
        index: &SpatialIndex,
        topology: &PortTopology,
        mut on_tile: impl FnMut(TileCoord, &[(EntityId, EntityId)]),
    ) -> Result<(), GeoError> {
        validate_tile_size(self.tile_size_m)?;
        // Корзины пар по каноническому тайлу-владельцу и дедупликатор между несколькими правилами.
        let mut tile_buckets: BTreeMap<TileCoord, Vec<(EntityId, EntityId)>> = BTreeMap::new();
        let dedup_across_rules = self.rules.len() > 1;
        let mut seen_pairs: HashSet<(EntityId, EntityId)> = HashSet::new();
        // Переиспользуемый буфер результатов `RTree`-запроса без повторных heap-аллокаций.
        let mut candidates = Vec::new();
        for rule in &self.rules {
            let total_margin = validate_rule_margin(rule)?;
            if rule.set_a.is_empty() || rule.set_b.is_empty() {
                continue;
            }
            let (a, b) = (&rule.set_a, &rule.set_b);
            let (outer, inner) = if a.len() <= b.len() { (a, b) } else { (b, a) };
            let half_margin = 0.5 * total_margin;
            for raw_outer in outer.bitmap() {
                let outer_id = EntityId(raw_outer);
                let Some(outer_e) = tlas.entry(outer_id) else {
                    continue;
                };
                let query_box = outer_e.aabb.expanded(total_margin)?;
                index.query_aabb_into(&query_box, &mut candidates);
                for &inner_id in &candidates {
                    if inner_id == outer_id || !inner.contains(inner_id) {
                        continue;
                    }
                    // В пересечении `set_a ∩ set_b` берём пару ровно один раз (`outer_id < inner_id`).
                    if outer_id > inner_id && outer.contains(inner_id) && inner.contains(outer_id) {
                        continue;
                    }
                    let Some(inner_e) = tlas.entry(inner_id) else {
                        continue;
                    };
                    if outer_e.aabb.min_distance_to(&inner_e.aabb) > total_margin {
                        continue;
                    }
                    let pair = (outer_id.min(inner_id), outer_id.max(inner_id));
                    let sys_mismatch = rule.same_system_only
                        && (outer_e.system_id != inner_e.system_id || outer_e.system_id.is_none());
                    let filtered = sys_mismatch
                        || (rule.ignore_aggregates && topology.is_aggregate_pair(pair.0, pair.1))
                        || (rule.ignore_connected_ports && topology.are_connected(pair.0, pair.1));
                    if filtered || (dedup_across_rules && !seen_pairs.insert(pair)) {
                        continue;
                    }
                    let owner = canonical_owner_tile(
                        &outer_e.aabb,
                        &inner_e.aabb,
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
    let (exp_a, exp_b) = (aabb_a.expanded(pad)?, aabb_b.expanded(pad)?);
    let center = if let Some(inter) = exp_a.intersection_box(&exp_b) {
        inter.center()
    } else {
        // Симметричная средняя точка на случай `1 ULP` погрешности `f64` при `d == total_margin`.
        (exp_a.min().max(exp_b.min()) + exp_a.max().min(exp_b.max())) * 0.5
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
    if is_negative && magnitude == (1u64 << 31) {
        return Ok(i32::MIN);
    }
    let mag = i32::try_from(magnitude)
        .map_err(|_| GeoError::BudgetExceeded("индекс тайла переполняет i32"))?;
    Ok(if is_negative { -mag } else { mag })
}
