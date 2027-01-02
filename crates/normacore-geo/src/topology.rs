//! Гибридная топология сетей (`PortTopology`): явные порты, `RTree`-стыки и `IfcRelAggregates`.

use std::collections::{HashMap, HashSet, VecDeque};

use glam::DVec3;
use normacore_core::EntityId;
use roaring::RoaringBitmap;
use rstar::{AABB, RTree, RTreeObject};

use crate::ingest_types::PortEndpoint;
use crate::types::{GeoError, MAX_PORT_ENDPOINTS, MAX_PORT_NEIGHBORS_PER_ENDPOINT};

/// Нормализует неупорядоченную пару элементов к каноническому виду `(min, max)`.
const fn canonical_pair(a: EntityId, b: EntityId) -> (EntityId, EntityId) {
    if a.0 <= b.0 { (a, b) } else { (b, a) }
}
/// Вставляет `id` в отсортированный список смежности без дубликатов.
fn insert_sorted_unique(list: &mut Vec<EntityId>, id: EntityId) {
    if let Err(pos) = list.binary_search(&id) {
        list.insert(pos, id);
    }
}
/// Проверяет бюджет `MAX_PORT_ENDPOINTS` и конечность координат/осей всех входных `PortEndpoint`.
fn validate_endpoints(eps: &[PortEndpoint], total: usize) -> Result<(), GeoError> {
    if total > MAX_PORT_ENDPOINTS {
        let msg = "превышен лимит числа торцов MAX_PORT_ENDPOINTS";
        return Err(GeoError::BudgetExceeded(msg));
    }
    let bad = |e: &PortEndpoint| !e.position.is_finite() || e.axis.is_some_and(|a| !a.is_finite());
    if eps.iter().any(bad) {
        return Err(GeoError::InvalidGeometry("неконечные данные PortEndpoint"));
    }
    Ok(())
}

/// Торец `(индекс в endpoints, координата [f64; 3])` для `O(N log N)` поиска стыков в `RTree`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct IndexedEndpoint(usize, [f64; 3]);
impl RTreeObject for IndexedEndpoint {
    type Envelope = AABB<[f64; 3]>;
    fn envelope(&self) -> Self::Envelope {
        AABB::from_point(self.1)
    }
}

/// Гибридная топология стыков инженерных сетей и агрегаций `IfcRelAggregates`.
#[derive(Debug, Clone)]
pub struct PortTopology {
    /// Нормализованные пары `(min, max)` явных стыков портов (`SipHash`).
    explicit_edges: HashSet<(EntityId, EntityId)>,
    /// Кэш нормализованных пар геометрически состыкованных торцов одной системы.
    geometric_edges: HashSet<(EntityId, EntityId)>,
    /// Нормализованные пары `(min, max)` из `IfcRelAggregates` против самоколлизий.
    aggregate_pairs: HashSet<(EntityId, EntityId)>,
    /// Детерминированные отсортированные списки смежности сети для `BFS`.
    adjacency: HashMap<EntityId, Vec<EntityId>>,
    /// Зарегистрированные геометрические торцы элементов.
    endpoints: Vec<PortEndpoint>,
    /// Пространственное `R*-дерево` торцов с `system_id.is_some()` для `O(N log N)` стыковки.
    endpoint_tree: RTree<IndexedEndpoint>,
    /// Предельная дистанция стыковки торцов в метрах (по умолчанию `0.02`).
    port_tolerance_m: f64,
    /// Минимальный `|cos(angle)|` между осями торцов на полном допуске (по умолчанию `0.5`).
    min_axis_alignment_cos: f64,
}
impl Default for PortTopology {
    fn default() -> Self {
        Self {
            explicit_edges: HashSet::new(),
            geometric_edges: HashSet::new(),
            aggregate_pairs: HashSet::new(),
            adjacency: HashMap::new(),
            endpoints: Vec::new(),
            endpoint_tree: RTree::new(),
            port_tolerance_m: 0.02,
            min_axis_alignment_cos: 0.5,
        }
    }
}

impl PortTopology {
    /// Создаёт пустую топологию портов с заданным допуском стыковки `port_tolerance_m >= 0`.
    pub fn new(port_tolerance_m: f64) -> Result<Self, GeoError> {
        if !port_tolerance_m.is_finite() || port_tolerance_m < 0.0 {
            let msg = "port_tolerance_m обязан быть конечным и >= 0";
            return Err(GeoError::InvalidGeometry(msg));
        }
        Ok(Self {
            port_tolerance_m,
            ..Self::default()
        })
    }
    /// Регистрирует явное соединение портов `(a, b)` и обновляет списки `adjacency`.
    pub fn add_explicit_connection(&mut self, a: EntityId, b: EntityId) {
        if a != b && self.explicit_edges.insert(canonical_pair(a, b)) {
            insert_sorted_unique(self.adjacency.entry(a).or_default(), b);
            insert_sorted_unique(self.adjacency.entry(b).or_default(), a);
        }
    }
    /// Регистрирует пару агрегации `(parent, child)` из `IfcRelAggregates`.
    pub fn add_aggregate_pair(&mut self, parent: EntityId, child: EntityId) {
        if parent != child {
            self.aggregate_pairs.insert(canonical_pair(parent, child));
        }
    }
    /// Заменяет список торцов, строит `rstar::RTree` и вычисляет геометрические стыки за `O(N log N)`.
    pub fn build_endpoint_index(&mut self, endpoints: Vec<PortEndpoint>) -> Result<(), GeoError> {
        validate_endpoints(&endpoints, endpoints.len())?;
        self.endpoints = endpoints;
        self.rebuild_endpoint_index();
        Ok(())
    }
    /// Накапливает топологию шарда без перестройки `RTree` (далее — `finalize_endpoint_index`).
    pub fn push_shard_topology(
        &mut self,
        port_edges: &[(EntityId, EntityId)],
        aggregate_pairs: &[(EntityId, EntityId)],
        endpoints: Vec<PortEndpoint>,
    ) -> Result<(), GeoError> {
        let total = self.endpoints.len().saturating_add(endpoints.len());
        validate_endpoints(&endpoints, total)?;
        for &(a, b) in port_edges {
            self.add_explicit_connection(a, b);
        }
        for &(parent, child) in aggregate_pairs {
            self.add_aggregate_pair(parent, child);
        }
        self.endpoints.extend(endpoints);
        Ok(())
    }
    /// Перестраивает `rstar::RTree` по накопленным торцам и пересобирает списки смежности.
    pub fn finalize_endpoint_index(&mut self) {
        self.rebuild_endpoint_index();
    }
    /// Загружает топологию шарда и при наличии новых торцов сразу перестраивает индекс.
    pub fn ingest_shard_topology(
        &mut self,
        port_edges: &[(EntityId, EntityId)],
        aggregate_pairs: &[(EntityId, EntityId)],
        endpoints: Vec<PortEndpoint>,
    ) -> Result<(), GeoError> {
        let has_endpoints = !endpoints.is_empty();
        self.push_shard_topology(port_edges, aggregate_pairs, endpoints)?;
        if has_endpoints {
            self.finalize_endpoint_index();
        }
        Ok(())
    }
    /// Возвращает `true`, если `a` и `b` соединены явным портом или геометрическим стыком.
    #[must_use]
    pub fn are_connected(&self, a: EntityId, b: EntityId) -> bool {
        let pair = canonical_pair(a, b);
        a != b && (self.explicit_edges.contains(&pair) || self.geometric_edges.contains(&pair))
    }
    /// Возвращает `true`, если элементы `a` и `b` связаны отношением `IfcRelAggregates`.
    #[must_use]
    pub fn is_aggregate_pair(&self, a: EntityId, b: EntityId) -> bool {
        a != b && self.aggregate_pairs.contains(&canonical_pair(a, b))
    }
    /// Возвращает детерминированный отсортированный срез соседей элемента `id` в графе сети.
    #[must_use]
    pub fn neighbors(&self, id: EntityId) -> &[EntityId] {
        self.adjacency.get(&id).map_or(&[], Vec::as_slice)
    }
    /// Проверяет через `BFS` (до `max_hops` шагов), связана ли трасса `start` с любым узлом `targets`.
    #[must_use]
    pub fn is_connected_to_any(
        &self,
        start: EntityId,
        targets: &RoaringBitmap,
        max_hops: usize,
    ) -> bool {
        if targets.contains(start.0) {
            return true;
        }
        let (mut seen, mut queue) = (HashSet::from([start]), VecDeque::from([(start, 0usize)]));
        while let Some((cur, depth)) = queue.pop_front() {
            if depth < max_hops && !targets.is_empty() {
                for &next in self.neighbors(cur) {
                    if targets.contains(next.0) {
                        return true;
                    }
                    if seen.insert(next) {
                        queue.push_back((next, depth + 1));
                    }
                }
            }
        }
        false
    }
    /// Перестраивает `endpoint_tree`, `geometric_edges` (без клик `K_N`) и списки `adjacency`.
    fn rebuild_endpoint_index(&mut self) {
        // Индексируем в `RTree` только торцы с назначенной инженерной системой `Some(SystemId)`.
        let mut items = Vec::new();
        for (i, e) in self.endpoints.iter().enumerate() {
            if e.system_id.is_some() {
                items.push(IndexedEndpoint(i, e.position.to_array()));
            }
        }
        self.endpoint_tree = RTree::bulk_load(items);
        self.geometric_edges.clear();
        // Лимит обхода `RTree`, допуск и переиспользуемый буфер кандидатов `(dist_sq, entity_id)`.
        let lim = MAX_PORT_NEIGHBORS_PER_ENDPOINT.saturating_mul(4);
        let pad = DVec3::splat(self.port_tolerance_m);
        let mut cands: Vec<(f64, EntityId)> = Vec::new();
        for (i, a) in self.endpoints.iter().enumerate() {
            if a.system_id.is_none() {
                continue;
            }
            cands.clear();
            let p = a.position;
            let q = AABB::from_corners((p - pad).to_array(), (p + pad).to_array());
            let hits = self.endpoint_tree.locate_in_envelope_intersecting(q);
            for hit in hits.take(lim) {
                if hit.0 != i
                    && let Some(b) = self.endpoints.get(hit.0)
                    && self.endpoints_connect(a, b)
                {
                    cands.push((p.distance_squared(b.position), b.entity_id));
                }
            }
            // При превышении лимита соседей детерминированно отбираем ближайшие уникальные элементы.
            if cands.len() > MAX_PORT_NEIGHBORS_PER_ENDPOINT {
                cands.sort_unstable_by(|l, r| l.1.cmp(&r.1).then_with(|| l.0.total_cmp(&r.0)));
                cands.dedup_by_key(|item| item.1);
                if cands.len() > MAX_PORT_NEIGHBORS_PER_ENDPOINT {
                    cands.sort_unstable_by(|l, r| l.0.total_cmp(&r.0).then_with(|| l.1.cmp(&r.1)));
                    cands.truncate(MAX_PORT_NEIGHBORS_PER_ENDPOINT);
                }
            }
            for &(_, neighbor_id) in &cands {
                self.geometric_edges
                    .insert(canonical_pair(a.entity_id, neighbor_id));
            }
        }
        // Строим `adjacency` пакетно за `O(E log deg)` вместо `Vec::insert`.
        self.adjacency.clear();
        for &(a, b) in self.explicit_edges.iter().chain(&self.geometric_edges) {
            self.adjacency.entry(a).or_default().push(b);
            self.adjacency.entry(b).or_default().push(a);
        }
        for neighbors in self.adjacency.values_mut() {
            neighbors.sort_unstable();
            neighbors.dedup();
        }
    }
    /// Проверяет, образуют ли два торца одной системы допустимый геометрический стык.
    fn endpoints_connect(&self, a: &PortEndpoint, b: &PortEndpoint) -> bool {
        let d2 = a.position.distance_squared(b.position);
        let ok = a.entity_id != b.entity_id && a.system_id.is_some_and(|s| b.system_id == Some(s));
        if !ok || d2 > self.port_tolerance_m * self.port_tolerance_m {
            return false;
        }
        let norm = |v: Option<DVec3>| v.map(DVec3::normalize_or_zero);
        match (norm(a.axis), norm(b.axis)) {
            (Some(u), Some(v)) if u.length_squared() > 0.0 && v.length_squared() > 0.0 => {
                let half = 0.5 * self.port_tolerance_m;
                u.dot(v).abs() >= self.min_axis_alignment_cos || d2 <= half * half
            }
            _ => true,
        }
    }
}
