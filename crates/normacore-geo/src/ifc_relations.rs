//! Сканер реляционных связей `IFC` и классификатор `GeoElementKind`.

use std::collections::{HashMap, HashSet};

use ifc_lite_core::{AttributeValue, DecodedEntity, EntityDecoder, EntityScanner, IfcType};

pub use crate::ifc_step_subgraph::extract_minimal_step_subgraph;
use crate::types::{GeoElementKind, GeoError, SystemId};

/// Максимально допустимая глубина дерева агрегации `IfcRelAggregates` (защита от `DoS`).
pub const MAX_AGGREGATE_DEPTH: usize = 64;
/// Максимально допустимое число `STEP`-сущностей в одном `IFC`-шарде (защита от `OOM`/`DoS`).
pub const MAX_SHARD_STEP_ENTITIES: usize = 32_000_000;
/// Имена реляционных сущностей и этажей, декодируемых на проходе сканера.
const DECODED_RELS: &str = "IFCBUILDINGSTOREY|IFCRELVOIDSELEMENT|IFCRELAGGREGATES|IFCRELCONTAINEDINSPATIALSTRUCTURE|IFCRELFILLSELEMENT|IFCRELASSIGNSTOGROUP|IFCRELASSIGNSTOGROUPBYFACTOR|IFCRELCONNECTSPORTS|IFCRELCONNECTSPORTTOELEMENT|IFCRELNESTS|IFCRELCONNECTSELEMENTS|IFCRELCONNECTSPATHELEMENTS|IFCRELCONNECTSWITHREALIZINGELEMENTS";

/// Копирует ASCII-имя типа `IFC` в верхнем регистре в стековый буфер без heap-аллокаций.
fn upper_ascii<'a>(name: &str, buf: &'a mut [u8; 64]) -> Option<&'a str> {
    let n = name.len();
    if !name.is_ascii() || n > buf.len() {
        return None;
    }
    buf[..n].copy_from_slice(name.as_bytes());
    buf[..n].make_ascii_uppercase();
    std::str::from_utf8(&buf[..n]).ok()
}

/// Классифицирует разобранный `IfcType` по иерархии схемы `IFC` в один из 19 вариантов `GeoElementKind`.
fn classify_ifc_type(ty: &IfcType) -> GeoElementKind {
    use GeoElementKind as K;
    match ty {
        IfcType::IfcSpace => K::Space,
        IfcType::IfcPipeSegment | IfcType::IfcPipeFitting => K::Pipe,
        IfcType::IfcDuctSegment | IfcType::IfcDuctFitting => K::Duct,
        IfcType::IfcCableCarrierSegment
        | IfcType::IfcCableCarrierFitting
        | IfcType::IfcCableSegment
        | IfcType::IfcCableFitting => K::CableTray,
        IfcType::IfcDamper | IfcType::IfcFireSuppressionTerminal => K::FireSeal,
        IfcType::IfcStair => K::Stair,
        IfcType::IfcStairFlight => K::StairFlight,
        IfcType::IfcCurtainWall => K::CurtainWall,
        IfcType::IfcSite => K::Site,
        t if t.is_subtype_of(IfcType::IfcWall) => K::Wall,
        t if t.is_subtype_of(IfcType::IfcSlab) => K::Slab,
        t if t.is_subtype_of(IfcType::IfcColumn) => K::Column,
        t if t.is_subtype_of(IfcType::IfcBeam) => K::Beam,
        t if t.is_subtype_of(IfcType::IfcDoor) => K::Door,
        t if t.is_subtype_of(IfcType::IfcWindow) => K::Window,
        t if t.is_subtype_of(IfcType::IfcMember) || t.is_subtype_of(IfcType::IfcPlate) => K::Member,
        t if t.is_subtype_of(IfcType::IfcOpeningElement) => K::Opening,
        // Инженерные приборы, арматура, контроллеры и оборудование схемы `IFC`
        // (в 19-вариантном `GeoElementKind` относятся к `Terminal`; противопожарные
        // клапаны `IfcDamper` и спринклеры `IfcFireSuppressionTerminal` перехвачены выше).
        t if t.is_subtype_of(IfcType::IfcFlowTerminal)
            || t.is_subtype_of(IfcType::IfcDistributionControlElement)
            || t.is_subtype_of(IfcType::IfcFlowController)
            || t.is_subtype_of(IfcType::IfcFlowMovingDevice)
            || t.is_subtype_of(IfcType::IfcFlowStorageDevice)
            || t.is_subtype_of(IfcType::IfcFlowTreatmentDevice)
            || t.is_subtype_of(IfcType::IfcEnergyConversionDevice) =>
        {
            K::Terminal
        }
        _ => K::Other,
    }
}

/// Классифицирует имя типа `IFC` без учёта регистра в один из 19 вариантов `GeoElementKind`.
#[must_use]
pub fn classify_geo_kind(type_name: &str) -> GeoElementKind {
    let mut buf = [0u8; 64];
    let Some(up) = upper_ascii(type_name, &mut buf) else {
        return GeoElementKind::Other;
    };
    let ty = IfcType::from_str(up);
    classify_ifc_type(&ty)
}

/// Проверяет по официальной таксономии `IfcType`, подлежит ли сущность индексации в `TLAS`.
fn is_ingestible_ifc_type(ty: &IfcType) -> bool {
    *ty == IfcType::IfcSpace
        || (ty.is_subtype_of(IfcType::IfcElement)
            && !ty.is_subtype_of(IfcType::IfcPort)
            && *ty != IfcType::IfcVirtualElement
            && (!ty.is_subtype_of(IfcType::IfcFeatureElement)
                || ty.is_subtype_of(IfcType::IfcOpeningElement)))
}

/// Возвращает `true`, если тип `IFC` является индексируемым продуктом в `TLAS`
/// (`IfcSpace` либо подтип `IfcElement`, кроме `IfcPort`, `IfcVirtualElement` и
/// `IfcFeatureElement`, отличных от `IfcOpeningElement`).
#[must_use]
pub fn is_ingestible_product(type_name: &str) -> bool {
    let mut buf = [0u8; 64];
    let Some(up) = upper_ascii(type_name, &mut buf) else {
        return false;
    };
    let ty = IfcType::from_str(up);
    is_ingestible_ifc_type(&ty)
}

/// Индекс структурных, пространственных и инженерных связей одного `IFC`-шарда.
#[derive(Debug, Default)]
pub struct IfcRelationsIndex {
    /// `STEP` `#id` корневого `IfcProject` (если присутствует в файле).
    pub project_id: Option<u32>,
    /// Индексируемые продукты `(step_id, kind)` в детерминированном порядке обхода файла.
    pub product_ids: Vec<(u32, GeoElementKind)>,
    /// Этажи здания `(step_id, name, raw_elevation_in_file_units)`.
    pub storeys: Vec<(u32, String, f64)>,
    /// Проёмы по хозяевам (`host_id -> opening_ids` из `IfcRelVoidsElement`).
    pub voids_by_host: HashMap<u32, Vec<u32>>,
    /// Декомпозиция агрегатов (`parent_id -> child_ids` из `IfcRelAggregates`).
    pub aggregates: HashMap<u32, Vec<u32>>,
    /// Все пары `(parent_id, child_id)` из дедуплицированного `IfcRelAggregates`.
    pub aggregate_pairs: Vec<(u32, u32)>,
    /// Родительские агрегаты в пост-порядке `DFS` снизу вверх (без циклов, `<= MAX_AGGREGATE_DEPTH`).
    pub aggregate_parents_bottom_up: Vec<u32>,
    /// Принадлежность продукта этажу (`product_id -> storey_step_id`).
    pub storey_of_product: HashMap<u32, u32>,
    /// Связи заполнения проёмов `(filling_id, opening_id, host_id)`.
    pub door_fillings: Vec<(u32, u32, u32)>,
    /// Границы помещений `(space_id, element_id, is_external)` из `IfcRelSpaceBoundary`.
    pub space_boundaries: Vec<(u32, u32, bool)>,
    /// Инженерная система продукта (`product_id -> SystemId(group_id)`).
    pub system_of_product: HashMap<u32, SystemId>,
    /// Соединённые пары элементов `(elem_a, elem_b)` из портовых и элементных связей.
    pub port_edges: Vec<(u32, u32)>,
    /// Байтовые срезы всех `STEP`-сущностей `step_id -> (start, end)`.
    pub entity_spans: HashMap<u32, (usize, usize)>,
}

/// Промежуточные буферы однопроходного сканирования для разрешения отложенных ссылок.
#[derive(Default)]
struct ScanScratch {
    /// Идентификаторы `IfcSystem` / `IfcDistributionSystem` / `IfcBuildingSystem`.
    system_ids: HashSet<u32>,
    /// Обратная карта `opening_id -> host_id`.
    opening_to_host: HashMap<u32, u32>,
    /// Отложенные пары `(elem_id, spatial_id)` из `IfcRelContainedInSpatialStructure`.
    spatial_containments: Vec<(u32, u32)>,
    /// Отложенные `IfcRelFillsElement` `(filling_id, opening_id)`.
    raw_fillings: Vec<(u32, u32)>,
    /// Отложенные `IfcRelAssignsToGroup` `(group_id, objects)`.
    raw_group_assignments: Vec<(u32, Vec<u32>)>,
    /// Отложенные пары состыкованных портов `(port_a, port_b)`.
    raw_port_links: Vec<(u32, u32)>,
    /// Карта `port -> elem` из `IfcRelConnectsPortToElement` (`IFC2x3`) и `IfcRelNests` (`IFC4`).
    port_to_elem: HashMap<u32, u32>,
    /// Прямые соединения элементов из `IfcRelConnectsElements`.
    direct_elem_edges: Vec<(u32, u32)>,
}

/// Состояние вершины при `DFS`-проверке ацикличности и глубины `IfcRelAggregates`.
#[derive(Clone, Copy)]
enum VisitState {
    /// Вершина активна в текущем стеке обхода (повторное посещение означает цикл).
    Visiting,
    /// Поддерево проверено и имеет максимальную высоту вниз `usize` рёбер.
    Visited(usize),
}

/// Выполняет однопроходное сканирование `IFC`-шарда и строит индекс связей `IfcRelationsIndex`.
///
/// Создаёт изолированный строгий декодер поверх `content` (`with_strict_reals`), контролирует
/// лимит `MAX_SHARD_STEP_ENTITIES`, Fail-Closed проверяет отметки этажей
/// `IfcBuildingStorey.Elevation` и однозначность привязки проёмов `IfcRelVoidsElement` (`1:1`).
pub fn scan_ifc_relations(content: &[u8]) -> Result<IfcRelationsIndex, GeoError> {
    let (mut index, mut scratch) = (IfcRelationsIndex::default(), ScanScratch::default());
    let (mut scanner, mut kw_buf) = (EntityScanner::new(content), [0u8; 64]);
    // Изолированный строгий декодер поверх `content` для Fail-Closed контроля переполненных `REAL`.
    let decoder = EntityDecoder::new(content).with_strict_reals();
    while let Some((id, kw, start, end)) = scanner.next_entity() {
        if index.entity_spans.len() >= MAX_SHARD_STEP_ENTITIES {
            return Err(GeoError::BudgetExceeded(
                "число STEP-сущностей в шарде превышает лимит",
            ));
        }
        if index.entity_spans.insert(id, (start, end)).is_some() {
            return Err(GeoError::InvalidGeometry("дублирующийся STEP #id в IFC"));
        }
        let Some(up) = upper_ascii(kw, &mut kw_buf) else {
            continue;
        };
        let ty = IfcType::from_str(up);
        if is_ingestible_ifc_type(&ty) {
            index.product_ids.push((id, classify_ifc_type(&ty)));
        }
        if up == "IFCPROJECT" && index.project_id.is_none() {
            index.project_id = Some(id);
        } else if ty.is_subtype_of(IfcType::IfcSystem)
            && !matches!(ty, IfcType::IfcZone | IfcType::IfcStructuralAnalysisModel)
        {
            scratch.system_ids.insert(id);
        } else if up.starts_with("IFCRELSPACEBOUNDARY")
            || DECODED_RELS.split('|').any(|name| name == up)
        {
            let ent_res = decoder.decode_at_uncached(start, end);
            if !decoder.take_refused_record_ids().is_empty() {
                return Err(GeoError::InvalidGeometry(
                    "неконечное вещественное число в метаданных IFC",
                ));
            }
            let ent = ent_res.map_err(|err| GeoError::IfcParse(err.to_string()))?;
            record_relation(id, up, &ent, &mut index, &mut scratch)?;
        }
    }
    if scanner.skipped_oversized_ids() > 0 || scanner.malformed_record_start().is_some() {
        return Err(GeoError::InvalidGeometry(
            "повреждённый или усечённый STEP/IFC файл",
        ));
    }
    finalize_relations(&mut index, scratch)?;
    Ok(index)
}

/// Записывает атрибуты декодированной реляционной сущности или этажа `IfcBuildingStorey`.
///
/// Возвращает `Err(GeoError::InvalidGeometry)` при явно заданной, но некорректной или
/// неконечной отметке `IfcBuildingStorey.Elevation`, а также при привязке проёма
/// `IfcOpeningElement` к разным хостам (нарушение `1:1` в `IfcRelVoidsElement`).
fn record_relation(
    id: u32,
    up: &str,
    ent: &DecodedEntity,
    idx: &mut IfcRelationsIndex,
    sc: &mut ScanScratch,
) -> Result<(), GeoError> {
    let pair = |a, b| ent.get_ref(a).zip(ent.get_ref(b));
    match up {
        // `IfcBuildingStorey`: `Name` = attr 2 (уже декодировано из STEP `\X2\...\X0\` в UTF-8
        // внутри `ifc_lite_core::AttributeValue::from_token_noting`), `Elevation` = attr 9.
        "IFCBUILDINGSTOREY" => {
            let name = ent
                .get_string(2)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("Storey #{id}"), str::to_owned);
            let elev = match ent.get(9) {
                None | Some(AttributeValue::Null | AttributeValue::Derived) => 0.0,
                Some(attr) => match attr.as_float() {
                    Some(v) if v.is_finite() => v,
                    _ => {
                        return Err(GeoError::InvalidGeometry(
                            "невалидная отметка IfcBuildingStorey.Elevation",
                        ));
                    }
                },
            };
            idx.storeys.push((id, name, elev));
        }
        "IFCRELVOIDSELEMENT" => {
            if let Some((host, opening)) = pair(4, 5) {
                match sc.opening_to_host.insert(opening, host) {
                    Some(prev) if prev != host => {
                        return Err(GeoError::InvalidGeometry(
                            "проём IfcOpeningElement привязан к нескольким хостам",
                        ));
                    }
                    // Дублирующую связь к тому же хозяину игнорируем без повторной вставки.
                    Some(_) => {}
                    None => idx.voids_by_host.entry(host).or_default().push(opening),
                }
            }
        }
        "IFCRELAGGREGATES" => {
            if let Some((parent, children)) = ent.get_ref(4).zip(ent.get_refs(5)) {
                idx.aggregates.entry(parent).or_default().extend(children);
            }
        }
        "IFCRELCONTAINEDINSPATIALSTRUCTURE" => {
            if let Some((spatial_id, elems)) = ent.get_ref(5).zip(ent.get_refs(4)) {
                sc.spatial_containments
                    .extend(elems.into_iter().map(|elem| (elem, spatial_id)));
            }
        }
        "IFCRELFILLSELEMENT" => sc.raw_fillings.extend(pair(4, 5).map(|(o, f)| (f, o))),
        s if s.starts_with("IFCRELSPACEBOUNDARY") => {
            if let Some((sp, el)) = pair(4, 5) {
                let ext = ent
                    .get(8)
                    .and_then(AttributeValue::as_enum)
                    .is_some_and(|v| {
                        "EXTERNAL|EXTERNAL_EARTH|EXTERNAL_WATER|EXTERNAL_FIRE"
                            .split('|')
                            .any(|tag| v.eq_ignore_ascii_case(tag))
                    });
                idx.space_boundaries.push((sp, el, ext));
            }
        }
        "IFCRELASSIGNSTOGROUP" | "IFCRELASSIGNSTOGROUPBYFACTOR" => {
            sc.raw_group_assignments
                .extend(ent.get_ref(6).zip(ent.get_refs(4)));
        }
        "IFCRELCONNECTSPORTS" => sc.raw_port_links.extend(pair(4, 5)),
        "IFCRELCONNECTSPORTTOELEMENT" => sc.port_to_elem.extend(pair(4, 5)),
        "IFCRELNESTS" => {
            if let Some((elem, ports)) = ent.get_ref(4).zip(ent.get_refs(5)) {
                sc.port_to_elem.extend(ports.into_iter().map(|p| (p, elem)));
            }
        }
        "IFCRELCONNECTSELEMENTS"
        | "IFCRELCONNECTSPATHELEMENTS"
        | "IFCRELCONNECTSWITHREALIZINGELEMENTS" => {
            sc.direct_elem_edges
                .extend(pair(5, 6).filter(|(a, b)| a != b));
        }
        _ => {}
    }
    Ok(())
}

/// Разрешает отложенные ссылки, валидирует дерево `IfcRelAggregates` и наследует этажи/системы.
fn finalize_relations(index: &mut IfcRelationsIndex, sc: ScanScratch) -> Result<(), GeoError> {
    for openings in index.voids_by_host.values_mut() {
        openings.sort_unstable();
        openings.dedup();
    }
    index.door_fillings.extend(
        sc.raw_fillings
            .into_iter()
            .filter_map(|(f, o)| sc.opening_to_host.get(&o).map(|&h| (f, o, h))),
    );
    for (gid, objs) in sc.raw_group_assignments {
        if sc.system_ids.contains(&gid) {
            index
                .system_of_product
                .extend(objs.into_iter().map(|o| (o, SystemId(gid))));
        }
    }
    let mut seen_edges: HashSet<(u32, u32)> = HashSet::new();
    let resolved = sc.raw_port_links.into_iter().filter_map(|(pa, pb)| {
        sc.port_to_elem
            .get(&pa)
            .copied()
            .zip(sc.port_to_elem.get(&pb).copied())
    });
    for (ea, eb) in resolved.chain(sc.direct_elem_edges) {
        if ea != eb && seen_edges.insert((ea.min(eb), ea.max(eb))) {
            index.port_edges.push((ea, eb));
        }
    }
    let parents = canonicalize_aggregates(index)?;
    // Детерминированный пост-порядок `DFS` снизу вверх для `IfcRelAggregates`.
    let mut states: HashMap<u32, VisitState> = HashMap::with_capacity(parents.len());
    let mut order = Vec::with_capacity(parents.len());
    for root in parents {
        if !states.contains_key(&root) {
            let _ = dfs_aggregate(root, 0, &index.aggregates, &mut states, &mut order)?;
        }
    }
    index.aggregate_parents_bottom_up = order;
    propagate_storeys_and_systems(index, &sc.spatial_containments);
    Ok(())
}

/// Дедуплицирует детей в `IfcRelAggregates`, проверяет отсутствие мульти-родительства
/// и перестраивает `aggregate_pairs` в детерминированном порядке родителей.
fn canonicalize_aggregates(index: &mut IfcRelationsIndex) -> Result<Vec<u32>, GeoError> {
    let mut parents: Vec<u32> = index.aggregates.keys().copied().collect();
    parents.sort_unstable();
    let mut seen_children: HashSet<u32> = HashSet::new();
    index.aggregate_pairs.clear();
    for &parent in &parents {
        let Some(children) = index.aggregates.get_mut(&parent) else {
            continue;
        };
        let mut parent_seen: HashSet<u32> = HashSet::with_capacity(children.len());
        children.retain(|&child| parent_seen.insert(child));
        for &child in &*children {
            if !seen_children.insert(child) {
                return Err(GeoError::InvalidGeometry(
                    "мульти-родительство в IfcRelAggregates запрещено схемой IFC",
                ));
            }
            index.aggregate_pairs.push((parent, child));
        }
    }
    Ok(parents)
}

/// Наследует привязку к `IfcBuildingStorey` и `IfcSystem` сверху вниз по дереву агрегаций,
/// через `IfcRelContainedInSpatialStructure` (включая `IfcSpace`) и на проёмы `IfcRelVoidsElement`.
fn propagate_storeys_and_systems(
    index: &mut IfcRelationsIndex,
    spatial_containments: &[(u32, u32)],
) {
    let storey_ids: HashSet<u32> = index.storeys.iter().map(|&(id, _, _)| id).collect();
    // Проход 1 сверху вниз: этажи -> `IfcSpace` и поддеревья агрегаций + наследование `IfcSystem`.
    for &parent in index.aggregate_parents_bottom_up.iter().rev() {
        let parent_storey = if storey_ids.contains(&parent) {
            Some(parent)
        } else {
            index.storey_of_product.get(&parent).copied()
        };
        let parent_system = index.system_of_product.get(&parent).copied();
        let Some(children) = index.aggregates.get(&parent) else {
            continue;
        };
        if let Some(storey_id) = parent_storey {
            for &child in children {
                index.storey_of_product.entry(child).or_insert(storey_id);
            }
        }
        if let Some(sys_id) = parent_system {
            for &child in children {
                index.system_of_product.entry(child).or_insert(sys_id);
            }
        }
    }
    // Проход 2: разрешение `IfcRelContainedInSpatialStructure` (напрямую на этаж или через `IfcSpace`).
    for &(elem, spatial_id) in spatial_containments {
        if storey_ids.contains(&spatial_id) {
            index.storey_of_product.entry(elem).or_insert(spatial_id);
        } else if let Some(&storey_id) = index.storey_of_product.get(&spatial_id) {
            index.storey_of_product.entry(elem).or_insert(storey_id);
        }
    }
    // Проход 3 сверху вниз: дочерние части агрегатов (`IfcStairFlight`/`IfcMember`) наследуют
    // этаж родителя, полученный через `IfcRelContainedInSpatialStructure`.
    for &parent in index.aggregate_parents_bottom_up.iter().rev() {
        if let Some(&storey_id) = index.storey_of_product.get(&parent)
            && let Some(children) = index.aggregates.get(&parent)
        {
            for &child in children {
                index.storey_of_product.entry(child).or_insert(storey_id);
            }
        }
    }
    // Проход 4: проёмы (`IfcOpeningElement`) наследуют этаж своего хозяина детерминированно.
    let mut void_hosts: Vec<u32> = index.voids_by_host.keys().copied().collect();
    void_hosts.sort_unstable();
    for host in void_hosts {
        if let Some(&storey_id) = index.storey_of_product.get(&host)
            && let Some(openings) = index.voids_by_host.get(&host)
        {
            for &opening in openings {
                index.storey_of_product.entry(opening).or_insert(storey_id);
            }
        }
    }
}

/// Рекурсивный `DFS` графа агрегаций с отслеживанием циклов и максимальной высоты.
fn dfs_aggregate(
    node: u32,
    depth: usize,
    aggregates: &HashMap<u32, Vec<u32>>,
    states: &mut HashMap<u32, VisitState>,
    order: &mut Vec<u32>,
) -> Result<usize, GeoError> {
    const DEPTH_ERR: &str = "превышена максимальная глубина дерева IfcRelAggregates";
    if depth > MAX_AGGREGATE_DEPTH {
        return Err(GeoError::BudgetExceeded(DEPTH_ERR));
    }
    if let Some(&state) = states.get(&node) {
        return match state {
            VisitState::Visiting => Err(GeoError::InvalidGeometry("цикл в графе IfcRelAggregates")),
            VisitState::Visited(h) if depth.saturating_add(h) > MAX_AGGREGATE_DEPTH => {
                Err(GeoError::BudgetExceeded(DEPTH_ERR))
            }
            VisitState::Visited(h) => Ok(h),
        };
    }
    states.insert(node, VisitState::Visiting);
    let mut max_h = 0usize;
    if let Some(children) = aggregates.get(&node) {
        for &child in children {
            max_h = max_h.max(dfs_aggregate(child, depth + 1, aggregates, states, order)? + 1);
            if max_h > MAX_AGGREGATE_DEPTH {
                return Err(GeoError::BudgetExceeded(DEPTH_ERR));
            }
        }
        order.push(node);
    }
    states.insert(node, VisitState::Visited(max_h));
    Ok(max_h)
}
