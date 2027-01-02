//! Гибридная топология стыков инженерных сетей (`PortTopology`) и резидентный
//! макро-топологический граф здания (`MacroTopologyGraph` на `petgraph::stable_graph::StableGraph`).

use crate::ingest_types::{DoorFillingLink, MacroEdge, MacroNode, PortEndpoint, SpaceBoundaryLink};
use crate::model::{TlasEntry, TlasPartKind};
use crate::tlas::TlasTable;
use crate::types::{GeoElementKind, GeoError, StoreyId};
use glam::DVec3;
use normacore_core::EntityId;
use petgraph::Undirected;
use petgraph::stable_graph::{NodeIndex, StableGraph};
use petgraph::visit::EdgeRef;
use roaring::RoaringBitmap;
use rstar::{AABB, RTree, RTreeObject};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Нормализует неупорядоченную пару элементов к каноническому виду `(min, max)`.
const fn canonical_pair(a: EntityId, b: EntityId) -> (EntityId, EntityId) {
    if a.0 <= b.0 { (a, b) } else { (b, a) }
}
/// Вставляет `id` в отсортированный список без дубликатов.
fn insert_sorted_unique(list: &mut Vec<EntityId>, id: EntityId) {
    if let Err(pos) = list.binary_search(&id) {
        list.insert(pos, id);
    }
}
/// Проверяет конечность координат и осей всех входных `PortEndpoint`.
fn check_endpoints(eps: &[PortEndpoint]) -> Result<(), GeoError> {
    let bad = eps
        .iter()
        .any(|e| !e.position.is_finite() || e.axis.is_some_and(|a| !a.is_finite()));
    if bad {
        Err(GeoError::InvalidGeometry("неконечные данные PortEndpoint"))
    } else {
        Ok(())
    }
}

/// Торец элемента в `rstar::RTree` для `O(N log N)` геометрического fallback-поиска стыков.
#[derive(Debug, Clone, Copy, PartialEq)]
struct IndexedEndpoint {
    /// Индекс торца в векторе `PortTopology::endpoints`.
    index: usize,
    /// Координата торца в локальной системе федерации (`f64`, метры).
    point: [f64; 3],
}
impl RTreeObject for IndexedEndpoint {
    type Envelope = AABB<[f64; 3]>;
    fn envelope(&self) -> Self::Envelope {
        AABB::from_point(self.point)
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
    /// Пространственное `R*-дерево` торцов для `O(N log N)` сопоставления.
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
            return Err(GeoError::InvalidGeometry(
                "port_tolerance_m обязан быть конечным и >= 0",
            ));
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
    /// Строит `rstar::RTree` по `endpoints` и вычисляет геометрические стыки за `O(N log N)`.
    pub fn build_endpoint_index(&mut self, endpoints: Vec<PortEndpoint>) -> Result<(), GeoError> {
        check_endpoints(&endpoints)?;
        self.endpoints = endpoints;
        self.rebuild_endpoint_index();
        Ok(())
    }
    /// Загружает топологию шарда (явные стыки, агрегаты и накапливаемые торцы).
    pub fn ingest_shard_topology(
        &mut self,
        port_edges: &[(EntityId, EntityId)],
        aggregate_pairs: &[(EntityId, EntityId)],
        endpoints: Vec<PortEndpoint>,
    ) -> Result<(), GeoError> {
        check_endpoints(&endpoints)?;
        for &(a, b) in port_edges {
            self.add_explicit_connection(a, b);
        }
        for &(p, c) in aggregate_pairs {
            self.add_aggregate_pair(p, c);
        }
        if !endpoints.is_empty() {
            self.endpoints.extend(endpoints);
            self.rebuild_endpoint_index();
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
    /// Проверяет через `BFS` (до `hops` шагов), связана ли трасса `s` с любым узлом `targets`.
    #[must_use]
    pub fn is_connected_to_any(&self, s: EntityId, targets: &RoaringBitmap, hops: usize) -> bool {
        if targets.contains(s.0) {
            return true;
        }
        let (mut seen, mut queue) = (HashSet::from([s]), VecDeque::from([(s, 0usize)]));
        while let Some((cur, depth)) = queue.pop_front() {
            if depth < hops && !targets.is_empty() {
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
    /// Перестраивает `endpoint_tree`, кэш `geometric_edges` и списки смежности `adjacency`.
    fn rebuild_endpoint_index(&mut self) {
        let pts = self.endpoints.iter().enumerate();
        let items = pts.map(|(index, ep)| IndexedEndpoint {
            index,
            point: ep.position.to_array(),
        });
        self.endpoint_tree = RTree::bulk_load(items.collect());
        self.geometric_edges.clear();
        let t = self.port_tolerance_m;
        for (i, a) in self
            .endpoints
            .iter()
            .enumerate()
            .filter(|(_, e)| e.system_id.is_some())
        {
            let p = a.position;
            let q = AABB::from_corners([p.x - t, p.y - t, p.z - t], [p.x + t, p.y + t, p.z + t]);
            for hit in self.endpoint_tree.locate_in_envelope_intersecting(q) {
                let b = &self.endpoints[hit.index];
                if hit.index > i && self.endpoints_connect(a, b) {
                    self.geometric_edges
                        .insert(canonical_pair(a.entity_id, b.entity_id));
                }
            }
        }
        self.adjacency.clear();
        for &(a, b) in self.explicit_edges.iter().chain(&self.geometric_edges) {
            insert_sorted_unique(self.adjacency.entry(a).or_default(), b);
            insert_sorted_unique(self.adjacency.entry(b).or_default(), a);
        }
    }
    /// Проверяет, образуют ли два торца одной системы допустимый геометрический стык.
    fn endpoints_connect(&self, a: &PortEndpoint, b: &PortEndpoint) -> bool {
        let d2 = a.position.distance_squared(b.position);
        let ok = a.entity_id != b.entity_id && a.system_id.is_some_and(|s| b.system_id == Some(s));
        if !ok || d2 > self.port_tolerance_m * self.port_tolerance_m {
            return false;
        }
        match (
            a.axis.map(DVec3::normalize_or_zero),
            b.axis.map(DVec3::normalize_or_zero),
        ) {
            (Some(u), Some(v)) if u.length_squared() > 0.0 && v.length_squared() > 0.0 => {
                let half = 0.5 * self.port_tolerance_m;
                u.dot(v).abs() >= self.min_axis_alignment_cos || d2 <= half * half
            }
            _ => true,
        }
    }
}

/// Резидентный макро-топологический граф здания (этажи, помещения, двери, лестничные марши).
#[derive(Debug, Clone, Default)]
pub struct MacroTopologyGraph {
    /// Неориентированный стабильный граф макро-топологии здания.
    graph: StableGraph<MacroNode, MacroEdge, Undirected>,
    /// Карта соответствия `EntityId` помещения/двери/марша узлу `NodeIndex`.
    entity_nodes: HashMap<EntityId, NodeIndex>,
    /// Карта соответствия `StoreyId` этажа узлу `NodeIndex`.
    storey_nodes: HashMap<StoreyId, NodeIndex>,
}

impl MacroTopologyGraph {
    /// Создаёт пустой граф `MacroTopologyGraph`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Добавляет или обновляет узел этажа `Storey` и возвращает его `NodeIndex`.
    pub fn add_storey(&mut self, storey: StoreyId, elevation_m: f64) -> NodeIndex {
        let node = MacroNode::Storey {
            storey,
            elevation_m,
        };
        upsert_node(&mut self.graph, &mut self.storey_nodes, storey, node)
    }
    /// Добавляет или обновляет узел помещения `Space` и возвращает его `NodeIndex`.
    pub fn add_space(&mut self, entity_id: EntityId, storey: StoreyId) -> NodeIndex {
        let node = MacroNode::Space { entity_id, storey };
        upsert_node(&mut self.graph, &mut self.entity_nodes, entity_id, node)
    }
    /// Добавляет или обновляет узел двери `Door` и возвращает его `NodeIndex`.
    pub fn add_door(&mut self, id: EntityId, storey: StoreyId, clear_width_m: f64) -> NodeIndex {
        let node = MacroNode::Door {
            entity_id: id,
            storey,
            clear_width_m,
        };
        upsert_node(&mut self.graph, &mut self.entity_nodes, id, node)
    }
    /// Добавляет марш `StairFlight` и соединяет его рёбрами `StairConnection` с обоими этажами.
    pub fn add_stair_flight(
        &mut self,
        entity_id: EntityId,
        from_storey: StoreyId,
        to_storey: StoreyId,
        slope_length_3d_m: f64,
    ) -> Result<NodeIndex, GeoError> {
        if !slope_length_3d_m.is_finite() || slope_length_3d_m <= 0.0 {
            return Err(GeoError::InvalidGeometry(
                "slope_length_3d_m обязан быть конечным и > 0",
            ));
        }
        let node = MacroNode::StairFlight {
            entity_id,
            from_storey,
            to_storey,
            slope_length_3d_m,
        };
        let stair = upsert_node(&mut self.graph, &mut self.entity_nodes, entity_id, node);
        let edge = MacroEdge::StairConnection { slope_length_3d_m };
        for st in [from_storey, to_storey] {
            let s_idx = self.storey_nodes.get(&st).copied();
            let s_idx = s_idx.unwrap_or_else(|| self.add_storey(st, 0.0));
            let old = self.graph.edges_connecting(stair, s_idx).find_map(|e| {
                matches!(*e.weight(), MacroEdge::StairConnection { .. }).then_some(e.id())
            });
            if let Some(w) = old.and_then(|eid| self.graph.edge_weight_mut(eid)) {
                *w = edge;
            } else {
                self.graph.add_edge(stair, s_idx, edge);
            }
        }
        Ok(stair)
    }
    /// Соединяет два помещения ребром `AdjacentSpace` через конструкцию `wall`.
    pub fn connect_adjacent_spaces(&mut self, a: EntityId, b: EntityId, wall: EntityId) -> bool {
        self.connect_spaces(
            a,
            b,
            MacroEdge::AdjacentSpace {
                boundary_entity: wall,
            },
        )
    }
    /// Соединяет два помещения ребром `DoorPortal` через дверь `d` шириной `w > 0`.
    pub fn connect_door_portal(&mut self, a: EntityId, b: EntityId, d: EntityId, w: f64) -> bool {
        let edge = MacroEdge::DoorPortal {
            door_entity: d,
            clear_width_m: w,
        };
        w.is_finite() && w > 0.0 && self.connect_spaces(a, b, edge)
    }
    /// Соединяет нижнее и верхнее помещения ребром `VerticalOverlap` (`area_m2 > 0`).
    pub fn connect_vertical_overlap(&mut self, lo: EntityId, hi: EntityId, area_m2: f64) -> bool {
        let edge = MacroEdge::VerticalOverlap {
            overlap_area_m2: area_m2,
        };
        area_m2.is_finite() && area_m2 > 0.0 && self.connect_spaces(lo, hi, edge)
    }
    /// Наполняет граф из `TlasTable` и строит рёбра `AdjacentSpace` / `DoorPortal`.
    pub fn populate_from_boundaries(
        &mut self,
        tlas: &TlasTable,
        boundaries: &[SpaceBoundaryLink],
        fillings: &[DoorFillingLink],
    ) {
        for s in tlas.storeys().storeys() {
            self.add_storey(s.id, s.elevation_m);
        }
        let mut doors = HashMap::new();
        for e in tlas.entries() {
            if e.kind == GeoElementKind::Space {
                self.add_space(e.entity_id, e.storey);
            } else if e.kind == GeoElementKind::Door {
                let w = door_width_m(tlas, e);
                doors.insert(e.entity_id, w);
                self.add_door(e.entity_id, e.storey, w);
            }
        }
        let mut host_doors: HashMap<EntityId, Vec<EntityId>> = HashMap::new();
        for f in fillings
            .iter()
            .filter(|f| doors.contains_key(&f.filling_id))
        {
            insert_sorted_unique(host_doors.entry(f.host_id).or_default(), f.filling_id);
        }
        let mut by_elem: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for link in boundaries.iter().filter(|l| !l.is_external) {
            insert_sorted_unique(by_elem.entry(link.element_id).or_default(), link.space_id);
        }
        for (elem, spaces) in by_elem {
            for (i, &room_a) in spaces.iter().enumerate() {
                for &room_b in &spaces[(i + 1)..] {
                    if let Some(&w) = doors.get(&elem) {
                        self.connect_door_portal(room_a, room_b, elem, w);
                    } else {
                        self.connect_adjacent_spaces(room_a, room_b, elem);
                        for &d in host_doors.get(&elem).map_or(&[][..], Vec::as_slice) {
                            if let Some(&w) = doors.get(&d)
                                && door_near(tlas, d, room_a, room_b)
                            {
                                self.connect_door_portal(room_a, room_b, d, w);
                            }
                        }
                    }
                }
            }
        }
    }
    /// Возвращает число узлов в графе макро-топологии.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }
    /// Возвращает число рёбер в графе макро-топологии.
    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }
    /// Возвращает отсортированный список `(neighbor_space, boundary_entity)` для `space_id`.
    #[must_use]
    pub fn adjacent_spaces(&self, space_id: EntityId) -> Vec<(EntityId, EntityId)> {
        let Some(&idx) = self.entity_nodes.get(&space_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for edge in self.graph.edges(idx) {
            let other = if edge.source() == idx {
                edge.target()
            } else {
                edge.source()
            };
            if let MacroEdge::AdjacentSpace { boundary_entity } = *edge.weight()
                && let Some(&MacroNode::Space { entity_id, .. }) = self.graph.node_weight(other)
            {
                out.push((entity_id, boundary_entity));
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
    /// Возвращает неизменяемую ссылку на внутренний `petgraph::stable_graph::StableGraph`.
    #[must_use]
    pub const fn inner(&self) -> &StableGraph<MacroNode, MacroEdge, Undirected> {
        &self.graph
    }
    /// Добавляет ребро между двумя различными узлами `MacroNode::Space` при отсутствии дубля.
    fn connect_spaces(&mut self, a: EntityId, b: EntityId, edge: MacroEdge) -> bool {
        let (Some(&node_a), Some(&node_b)) = (self.entity_nodes.get(&a), self.entity_nodes.get(&b))
        else {
            return false;
        };
        let is_sp = |n| matches!(self.graph.node_weight(n), Some(MacroNode::Space { .. }));
        let dup = self
            .graph
            .edges_connecting(node_a, node_b)
            .any(|e| same_edge(*e.weight(), edge));
        if a == b || !is_sp(node_a) || !is_sp(node_b) || dup {
            return false;
        }
        self.graph.add_edge(node_a, node_b, edge);
        true
    }
}

/// Проверяет логическую эквивалентность двух рёбер между одной парой помещений.
fn same_edge(lhs: MacroEdge, rhs: MacroEdge) -> bool {
    use MacroEdge::{AdjacentSpace as Adj, DoorPortal as Door, VerticalOverlap as Vert};
    match (lhs, rhs) {
        (Adj { boundary_entity: a }, Adj { boundary_entity: b })
        | (Door { door_entity: a, .. }, Door { door_entity: b, .. }) => a == b,
        (Vert { .. }, Vert { .. }) => true,
        _ => false,
    }
}
/// Идемпотентно добавляет или обновляет узел графа по ключу в карте индексов.
fn upsert_node<K: Eq + std::hash::Hash>(
    graph: &mut StableGraph<MacroNode, MacroEdge, Undirected>,
    map: &mut HashMap<K, NodeIndex>,
    key: K,
    node: MacroNode,
) -> NodeIndex {
    if let Some(&idx) = map.get(&key) {
        if let Some(w) = graph.node_weight_mut(idx) {
            *w = node;
        }
        return idx;
    }
    *map.entry(key).or_insert_with(|| graph.add_node(node))
}
/// Оценивает ширину прохода двери в свету (метры) по аналитической части или `Aabb3`.
fn door_width_m(tlas: &TlasTable, entry: &TlasEntry) -> f64 {
    if let Some(TlasPartKind::Analytic(p)) = tlas.parts_of(entry).first().map(|x| x.kind)
        && let Some(he) = p.as_cuboid()
    {
        return 2.0 * he.x.max(he.y);
    }
    entry.aabb.extents().x.max(entry.aabb.extents().y)
}
/// Проверяет близость `Aabb3` двери к обоим смежным помещениям (в пределах `0.5` м).
fn door_near(tlas: &TlasTable, d: EntityId, a: EntityId, b: EntityId) -> bool {
    let (Some(door), Some(sp_a), Some(sp_b)) = (tlas.entry(d), tlas.entry(a), tlas.entry(b)) else {
        return true;
    };
    door.aabb.min_distance_to(&sp_a.aabb) <= 0.5 && door.aabb.min_distance_to(&sp_b.aabb) <= 0.5
}
