//! Макро-топология (`MacroTopologyGraph` на `StableGraph`) с `O(1)` дедупликацией и `RTree`.

use std::collections::{BTreeMap, HashMap, HashSet};

use glam::DVec3;
use normacore_core::EntityId;
use petgraph::Undirected;
use petgraph::stable_graph::{NodeIndex, StableGraph};
use petgraph::visit::EdgeRef;
use rstar::{AABB, RTree, RTreeObject};

use crate::ingest_types::{DoorFillingLink, MacroEdge, MacroNode, SpaceBoundaryLink};
use crate::model::{TlasEntry, TlasPartKind};
use crate::tlas::TlasTable;
use crate::types::{Aabb3, GeoElementKind, GeoError, StoreyId};

/// Канонический ключ ребра `(min_node, max_node, tag, extra_id)` для `O(1)` дедупликации.
type EdgeKey = (NodeIndex, NodeIndex, u8, u32);
/// Предельная дистанция между `Aabb3` двух помещений через стену/перегородку (метры).
const WALL_ADJACENCY_TOL_M: f64 = 0.6;
/// Допуск перекрытия помещений по оси Z для горизонтальной смежности через стену (метры).
const WALL_Z_OVERLAP_TOL_M: f64 = 0.1;
/// Предельный вертикальный зазор между помещениями разных этажей через плиту перекрытия (метры).
const SLAB_VERTICAL_GAP_MAX_M: f64 = 1.0;
/// Строгий допуск контакта двери и проёма с обоими смежными помещениями (метры).
const DOOR_CONTACT_TOL_M: f64 = 0.15;
/// Порог числа помещений на одном ограждении для перехода на локальный `rstar::RTree`.
const SPACE_RTREE_THRESHOLD: usize = 16;
/// Защитный лимит числа помещений, привязанных к одному ограждающему элементу (`DoS`-защита).
const MAX_SPACES_PER_BOUNDARY_ELEM: usize = 1_024;
/// Предел числа кандидатов из локального `RTree` на одно помещение (защита от битых `Aabb3`).
const MAX_NEIGHBOR_SPACES_PER_QUERY: usize = 128;

/// Запись помещения `(индекс, rstar::AABB)` для `O(K log K)` поиска пар на крупном элементе.
#[derive(Debug, Clone, Copy)]
struct IndexedSpace(usize, AABB<[f64; 3]>);
impl RTreeObject for IndexedSpace {
    type Envelope = AABB<[f64; 3]>;
    fn envelope(&self) -> Self::Envelope {
        self.1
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
    /// Индекс канонических ключей рёбер `(min, max, tag, extra_id)` для `O(1)` дедупликации.
    edge_keys: HashSet<EdgeKey>,
}
impl MacroTopologyGraph {
    /// Создаёт пустой граф `MacroTopologyGraph`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Добавляет или обновляет узел этажа `Storey` и возвращает его `NodeIndex`.
    pub fn add_storey(&mut self, storey: StoreyId, elevation_m: f64) -> NodeIndex {
        let n = MacroNode::Storey {
            storey,
            elevation_m,
        };
        upsert_node(&mut self.graph, &mut self.storey_nodes, storey, n)
    }
    /// Добавляет или обновляет узел помещения `Space` и возвращает его `NodeIndex`.
    pub fn add_space(&mut self, entity_id: EntityId, storey: StoreyId) -> NodeIndex {
        let n = MacroNode::Space { entity_id, storey };
        upsert_node(&mut self.graph, &mut self.entity_nodes, entity_id, n)
    }
    /// Добавляет или обновляет узел двери `Door` и возвращает его `NodeIndex`.
    pub fn add_door(&mut self, id: EntityId, storey: StoreyId, clear_width_m: f64) -> NodeIndex {
        let n = MacroNode::Door {
            entity_id: id,
            storey,
            clear_width_m,
        };
        upsert_node(&mut self.graph, &mut self.entity_nodes, id, n)
    }
    /// Добавляет/обновляет `StairFlight` и пересоздаёт два полуребра `StairConnection` по `0.5 * L`.
    pub fn add_stair_flight(
        &mut self,
        entity_id: EntityId,
        from_storey: StoreyId,
        to_storey: StoreyId,
        slope_length_3d_m: f64,
    ) -> Result<NodeIndex, GeoError> {
        if !slope_length_3d_m.is_finite() || slope_length_3d_m <= 0.0 {
            let msg = "slope_length_3d_m обязан быть конечным и > 0";
            return Err(GeoError::InvalidGeometry(msg));
        }
        let n = MacroNode::StairFlight {
            entity_id,
            from_storey,
            to_storey,
            slope_length_3d_m,
        };
        let stair = upsert_node(&mut self.graph, &mut self.entity_nodes, entity_id, n);
        // Удаляем старые инцидентные рёбра `StairConnection` перед пересозданием актуальных.
        let mut old = Vec::new();
        for e in self.graph.edges(stair) {
            if matches!(*e.weight(), MacroEdge::StairConnection { .. }) {
                let other = other_endpoint(stair, e.source(), e.target());
                old.push((e.id(), canonical_edge_key(stair, other, *e.weight())));
            }
        }
        for (eid, key) in old {
            self.graph.remove_edge(eid);
            self.edge_keys.remove(&key);
        }
        // Вес каждого полуребра равен половине `slope_length_3d_m` для точной суммы сквозного пути.
        let half = MacroEdge::StairConnection {
            slope_length_3d_m: 0.5 * slope_length_3d_m,
        };
        for st in [from_storey, to_storey] {
            let s = self.storey_nodes.get(&st).copied();
            let s = s.unwrap_or_else(|| self.add_storey(st, 0.0));
            if self.edge_keys.insert(canonical_edge_key(stair, s, half)) {
                self.graph.add_edge(stair, s, half);
            }
        }
        Ok(stair)
    }
    /// Соединяет два помещения ребром `AdjacentSpace` через конструкцию `wall`.
    pub fn connect_adjacent_spaces(&mut self, a: EntityId, b: EntityId, wall: EntityId) -> bool {
        let edge = MacroEdge::AdjacentSpace {
            boundary_entity: wall,
        };
        self.connect_spaces(a, b, edge)
    }
    /// Соединяет два помещения ребром `DoorPortal` через дверь `door` шириной `width_m > 0`.
    pub fn connect_door_portal(
        &mut self,
        room_a: EntityId,
        room_b: EntityId,
        door: EntityId,
        width_m: f64,
    ) -> bool {
        let e = MacroEdge::DoorPortal {
            door_entity: door,
            clear_width_m: width_m,
        };
        width_m.is_finite() && width_m > 0.0 && self.connect_spaces(room_a, room_b, e)
    }
    /// Соединяет нижнее и верхнее помещения ребром `VerticalOverlap` (`area_m2 > 0`).
    pub fn connect_vertical_overlap(&mut self, lo: EntityId, hi: EntityId, area_m2: f64) -> bool {
        let e = MacroEdge::VerticalOverlap {
            overlap_area_m2: area_m2,
        };
        area_m2.is_finite() && area_m2 > 0.0 && self.connect_spaces(lo, hi, e)
    }
    /// Наполняет граф из `TlasTable` валидированными рёбрами `AdjacentSpace` и `DoorPortal`.
    pub fn populate_from_boundaries(
        &mut self,
        tlas: &TlasTable,
        boundaries: &[SpaceBoundaryLink],
        fillings: &[DoorFillingLink],
    ) {
        for storey in tlas.storeys().storeys() {
            self.add_storey(storey.id, storey.elevation_m);
        }
        // Регистрируем помещения и расчётные ширины всех дверей федерации.
        let mut doors = HashMap::new();
        for entry in tlas.entries() {
            if entry.kind == GeoElementKind::Space {
                self.add_space(entry.entity_id, entry.storey);
            } else if entry.kind == GeoElementKind::Door {
                let width = door_width_m(tlas, entry);
                if width.is_finite() && width > 0.0 {
                    doors.insert(entry.entity_id, width);
                    self.add_door(entry.entity_id, entry.storey, width);
                }
            }
        }
        // Индекс встроенных дверей `(door_id, opening_id)` по несущему ограждению `host_id`.
        let mut host_doors: HashMap<EntityId, Vec<(EntityId, EntityId)>> = HashMap::new();
        for f in fillings {
            if doors.contains_key(&f.filling_id) {
                let list = host_doors.entry(f.host_id).or_default();
                list.push((f.filling_id, f.opening_id));
            }
        }
        for list in host_doors.values_mut() {
            list.sort_unstable();
            list.dedup();
        }
        // Группируем внутренние границы помещений по разделяющему элементу `element_id`.
        let mut by_elem: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for l in boundaries {
            if !l.is_external {
                by_elem.entry(l.element_id).or_default().push(l.space_id);
            }
        }
        // Переиспользуемое множество пар для дедупликации при поиске через локальный `RTree`.
        let mut seen_pairs: HashSet<(usize, usize)> = HashSet::new();
        for (elem, mut spaces) in by_elem {
            spaces.sort_unstable();
            spaces.dedup();
            if spaces.len() <= 1 {
                continue;
            }
            spaces.truncate(MAX_SPACES_PER_BOUNDARY_ELEM);
            let is_slab = tlas
                .entry(elem)
                .is_some_and(|e| e.kind == GeoElementKind::Slab);
            let direct_door = doors.get(&elem).copied();
            let elem_doors = host_doors.get(&elem).map_or(&[][..], Vec::as_slice);
            // Фильтруем пару помещений по типу ограждения `elem` и добавляем рёбра графа.
            let mut connect_pair = |a: EntityId, b: EntityId| {
                if let Some(w) = direct_door {
                    self.connect_door_portal(a, b, elem, w);
                } else if spaces_adjacent_across(tlas, is_slab, a, b) {
                    self.connect_adjacent_spaces(a, b, elem);
                    for &(d, op) in elem_doors {
                        if let Some(&w) = doors.get(&d)
                            && door_near(tlas, d, a, b, op)
                        {
                            self.connect_door_portal(a, b, d, w);
                        }
                    }
                }
            };
            if spaces.len() <= SPACE_RTREE_THRESHOLD {
                for (i, &room_a) in spaces.iter().enumerate() {
                    for &room_b in &spaces[(i + 1)..] {
                        connect_pair(room_a, room_b);
                    }
                }
            } else {
                for_each_rtree_pair(tlas, &spaces, is_slab, &mut seen_pairs, connect_pair);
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
        for e in self.graph.edges(idx) {
            let other = other_endpoint(idx, e.source(), e.target());
            if let MacroEdge::AdjacentSpace { boundary_entity } = *e.weight()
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
    /// Добавляет ребро между двумя различными узлами `MacroNode::Space` за `O(1)` без дублей.
    fn connect_spaces(&mut self, a: EntityId, b: EntityId, edge: MacroEdge) -> bool {
        let (Some(&na), Some(&nb)) = (self.entity_nodes.get(&a), self.entity_nodes.get(&b)) else {
            return false;
        };
        let is_sp = |n| matches!(self.graph.node_weight(n), Some(MacroNode::Space { .. }));
        let key = canonical_edge_key(na, nb, edge);
        if a == b || !is_sp(na) || !is_sp(nb) || !self.edge_keys.insert(key) {
            return false;
        }
        self.graph.add_edge(na, nb, edge);
        true
    }
}

/// Ищет пары помещений на крупном элементе через локальный `RTree` и передаёт их в `on_pair`.
fn for_each_rtree_pair(
    tlas: &TlasTable,
    spaces: &[EntityId],
    is_slab: bool,
    seen: &mut HashSet<(usize, usize)>,
    mut on_pair: impl FnMut(EntityId, EntityId),
) {
    let mut items = Vec::with_capacity(spaces.len());
    for (idx, &id) in spaces.iter().enumerate() {
        if let Some(e) = tlas.entry(id) {
            let (lo, hi) = (e.aabb.min().to_array(), e.aabb.max().to_array());
            items.push(IndexedSpace(idx, AABB::from_corners(lo, hi)));
        }
    }
    let tree = RTree::bulk_load(items);
    let pad = if is_slab {
        DVec3::new(0.0, 0.0, SLAB_VERTICAL_GAP_MAX_M)
    } else {
        DVec3::splat(WALL_ADJACENCY_TOL_M)
    };
    seen.clear();
    for (i, &room_a) in spaces.iter().enumerate() {
        let Some(ea) = tlas.entry(room_a) else {
            continue;
        };
        let lo = (ea.aabb.min() - pad).to_array();
        let hi = (ea.aabb.max() + pad).to_array();
        let hits = tree.locate_in_envelope_intersecting(AABB::from_corners(lo, hi));
        for hit in hits.take(MAX_NEIGHBOR_SPACES_PER_QUERY) {
            let key = (i.min(hit.0), i.max(hit.0));
            if hit.0 != i
                && seen.insert(key)
                && let Some(&room_b) = spaces.get(hit.0)
            {
                on_pair(room_a, room_b);
            }
        }
    }
}
/// Возвращает противоположную вершину ребра относительно узла `node`.
fn other_endpoint(node: NodeIndex, src: NodeIndex, dst: NodeIndex) -> NodeIndex {
    if src == node { dst } else { src }
}
/// Строит канонический ключ `(min, max, tag, extra_id)` для `O(1)` дедупликации рёбер.
fn canonical_edge_key(a: NodeIndex, b: NodeIndex, edge: MacroEdge) -> EdgeKey {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    match edge {
        MacroEdge::AdjacentSpace { boundary_entity } => (lo, hi, 1, boundary_entity.0),
        MacroEdge::DoorPortal { door_entity, .. } => (lo, hi, 2, door_entity.0),
        MacroEdge::StairConnection { .. } => (lo, hi, 3, 0),
        MacroEdge::VerticalOverlap { .. } => (lo, hi, 4, 0),
    }
}
/// Идемпотентно добавляет или обновляет узел графа по ключу в карте индексов.
fn upsert_node<K: Eq + std::hash::Hash>(
    graph: &mut StableGraph<MacroNode, MacroEdge, Undirected>,
    map: &mut HashMap<K, NodeIndex>,
    key: K,
    node: MacroNode,
) -> NodeIndex {
    let idx = *map.entry(key).or_insert_with(|| graph.add_node(node));
    if let Some(w) = graph.node_weight_mut(idx) {
        *w = node;
    }
    idx
}
/// Проверяет пространственную смежность двух помещений через плиту `IfcSlab` или стену.
fn spaces_adjacent_across(tlas: &TlasTable, is_slab: bool, a: EntityId, b: EntityId) -> bool {
    let (Some(sp_a), Some(sp_b)) = (tlas.entry(a), tlas.entry(b)) else {
        return !is_slab;
    };
    let (a_min, a_max) = (sp_a.aabb.min(), sp_a.aabb.max());
    let (b_min, b_max) = (sp_b.aabb.min(), sp_b.aabb.max());
    if is_slab {
        let xy = a_min.x < b_max.x && b_min.x < a_max.x && a_min.y < b_max.y && b_min.y < a_max.y;
        let z_gap = (a_min.z - b_max.z).max(b_min.z - a_max.z).max(0.0);
        return sp_a.storey != sp_b.storey && xy && z_gap <= SLAB_VERTICAL_GAP_MAX_M;
    }
    sp_a.aabb.min_distance_to(&sp_b.aabb) <= WALL_ADJACENCY_TOL_M
        && a_min.z < b_max.z + WALL_Z_OVERLAP_TOL_M
        && b_min.z < a_max.z + WALL_Z_OVERLAP_TOL_M
}
/// Оценивает ширину прохода двери в свету (метры) с учётом ориентации `Cuboid` и `TriMesh`.
fn door_width_m(tlas: &TlasTable, entry: &TlasEntry) -> f64 {
    // 1. Для аналитических `Cuboid`-частей берём максимальный горизонтальный размер.
    let mut best = 0.0_f64;
    for part in tlas.parts_of(entry) {
        if let TlasPartKind::Analytic(prim) = part.kind
            && let Some(he) = prim.as_cuboid()
        {
            for (ax, half) in [(DVec3::X, he.x), (DVec3::Y, he.y), (DVec3::Z, he.z)] {
                if (part.world_pose.rotation * ax).z.abs() < 0.5 {
                    best = best.max(2.0 * half);
                }
            }
        }
    }
    if best > 0.0 {
        return best;
    }
    // 2. Для `TriMesh` восстанавливаем ширину повёрнутого прямоугольника из `entry.aabb` и `pose`.
    let (ext, dir) = (entry.aabb.extents(), entry.pose.rotation * DVec3::X);
    let horiz = dir.x.hypot(dir.y);
    if horiz <= 1e-6 || !horiz.is_finite() {
        return ext.x.max(ext.y);
    }
    let (ca, sa) = ((dir.x / horiz).abs(), (dir.y / horiz).abs());
    if (ca - sa).abs() > 0.05 {
        let det = ca * ca - sa * sa;
        let w_a = (ca * ext.x - sa * ext.y) / det;
        let w_b = (ca * ext.y - sa * ext.x) / det;
        if w_a.is_finite() && w_b.is_finite() && w_a >= 0.0 && w_b >= 0.0 {
            return w_a.max(w_b);
        }
    }
    ((ext.x + ext.y) / (ca + sa)).max(ext.x.max(ext.y))
}
/// Проверяет контакт двери (или проёма `op`) с обоими помещениями, включая толстые стены `0.3..0.6 м`.
fn door_near(tlas: &TlasTable, d: EntityId, a: EntityId, b: EntityId, op: EntityId) -> bool {
    let (Some(door), Some(sp_a), Some(sp_b)) = (tlas.entry(d), tlas.entry(a), tlas.entry(b)) else {
        return true;
    };
    let z_hit = |c: &Aabb3, s: &Aabb3| c.min().z < s.max().z && s.min().z < c.max().z;
    if !z_hit(&door.aabb, &sp_a.aabb) || !z_hit(&door.aabb, &sp_b.aabb) {
        return false;
    }
    let hit = |c: &Aabb3, s: &Aabb3| c.min_distance_to(s) <= DOOR_CONTACT_TOL_M && z_hit(c, s);
    if let Some(opening) = tlas.entry(op) {
        return hit(&opening.aabb, &sp_a.aabb)
            && hit(&opening.aabb, &sp_b.aabb)
            && door.aabb.min_distance_to(&opening.aabb) <= DOOR_CONTACT_TOL_M;
    }
    // Без проёма в `TLAS` допускаем зазор толстой стены (`> 0.15 м`) только строго между `sp_a` и `sp_b`.
    let axis_ok = |d_lo: f64, d_hi: f64, a_lo: f64, a_hi: f64, b_lo: f64, b_hi: f64| {
        let gap = (a_lo - b_hi).max(b_lo - a_hi).max(0.0);
        let da = (d_lo - a_hi).max(a_lo - d_hi).max(0.0);
        let db = (d_lo - b_hi).max(b_lo - d_hi).max(0.0);
        if gap > DOOR_CONTACT_TOL_M {
            let lim = gap + 0.05;
            da.min(db) <= DOOR_CONTACT_TOL_M && da <= lim && db <= lim && da + db <= lim
        } else {
            da <= DOOR_CONTACT_TOL_M && db <= DOOR_CONTACT_TOL_M
        }
    };
    let (dm, dx, am, ax, bm, bx) = (
        door.aabb.min(),
        door.aabb.max(),
        sp_a.aabb.min(),
        sp_a.aabb.max(),
        sp_b.aabb.min(),
        sp_b.aabb.max(),
    );
    axis_ok(dm.x, dx.x, am.x, ax.x, bm.x, bx.x) && axis_ok(dm.y, dx.y, am.y, ax.y, bm.y, bx.y)
}
