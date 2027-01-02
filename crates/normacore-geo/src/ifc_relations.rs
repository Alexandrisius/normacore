//! Сканер реляционных связей `IFC`, классификатор `GeoElementKind` и извлечение
//! минимального `STEP`-подграфа для внешнего перетесселятора Tier C.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ifc_lite_core::{AttributeValue, DecodedEntity, EntityDecoder, EntityScanner};
use rustc_hash::FxHashMap;

use crate::types::{GeoElementKind, GeoError, SystemId};

/// Максимально допустимая глубина дерева агрегации `IfcRelAggregates` (защита от `DoS`).
pub const MAX_AGGREGATE_DEPTH: usize = 64;
/// Заголовок минимального самодостаточного `ISO-10303-21` файла для Tier C.
const STEP_HEADER: &[u8] = b"ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('NormaCore Tier C subgraph'),'2;1');\nFILE_NAME('subgraph.ifc','2026-01-01T00:00:00',(''),(''),'NormaCore','','');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n";
/// Завершающая секция минимального `ISO-10303-21` файла.
const STEP_FOOTER: &[u8] = b"ENDSEC;\nEND-ISO-10303-21;\n";
/// Дополнительные точные имена строительных/инженерных продуктов `IFC`, индексируемых в `TLAS`.
const EXTRA_PRODUCTS: &str = "IFCRAILING|IFCROOF|IFCFOOTING|IFCPILE|IFCRAMP|IFCRAMPFLIGHT|IFCCOVERING|IFCFURNISHINGELEMENT|IFCFURNITURE|IFCBUILDINGELEMENTPROXY|IFCFLOWSEGMENT|IFCFLOWFITTING|IFCFLOWCONTROLLER|IFCFLOWMOVINGDEVICE|IFCFLOWSTORAGEDEVICE|IFCFLOWTREATMENTDEVICE|IFCENERGYCONVERSIONDEVICE";
/// Имена реляционных сущностей и этажей, декодируемых на проходе сканера.
const DECODED_RELS: &str = "IFCBUILDINGSTOREY|IFCRELVOIDSELEMENT|IFCRELAGGREGATES|IFCRELCONTAINEDINSPATIALSTRUCTURE|IFCRELFILLSELEMENT|IFCRELASSIGNSTOGROUP|IFCRELASSIGNSTOGROUPBYFACTOR|IFCRELCONNECTSPORTS|IFCRELCONNECTSPORTTOELEMENT|IFCRELNESTS|IFCRELCONNECTSELEMENTS|IFCRELCONNECTSPATHELEMENTS|IFCRELCONNECTSWITHREALIZINGELEMENTS";
/// Точные имена терминальных устройств (`GeoElementKind::Terminal`).
const TERMINAL_TYPES: &str = "IFCFLOWTERMINAL|IFCSPACEHEATER|IFCAIRTERMINAL|IFCSANITARYTERMINAL|IFCDISTRIBUTIONCONTROLELEMENT";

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

/// Классифицирует имя типа `IFC` без учёта регистра в один из 19 вариантов `GeoElementKind`.
#[must_use]
pub fn classify_geo_kind(type_name: &str) -> GeoElementKind {
    use GeoElementKind as K;
    let mut buf = [0u8; 64];
    let Some(up) = upper_ascii(type_name, &mut buf) else {
        return K::Other;
    };
    match up {
        s if s.starts_with("IFCWALL") => K::Wall,
        s if s.starts_with("IFCSLAB") => K::Slab,
        s if s.starts_with("IFCCOLUMN") => K::Column,
        s if s.starts_with("IFCBEAM") => K::Beam,
        s if s.starts_with("IFCDOOR") => K::Door,
        s if s.starts_with("IFCWINDOW") => K::Window,
        s if s.starts_with("IFCMEMBER") || s.starts_with("IFCPLATE") => K::Member,
        s if s.starts_with("IFCOPENINGELEMENT") || s == "IFCOPENINGSTANDARDCASE" => K::Opening,
        "IFCSPACE" => K::Space,
        "IFCPIPESEGMENT" | "IFCPIPEFITTING" => K::Pipe,
        "IFCDUCTSEGMENT" | "IFCDUCTFITTING" => K::Duct,
        "IFCCABLECARRIERSEGMENT" | "IFCCABLECARRIERFITTING" | "IFCCABLESEGMENT" => K::CableTray,
        "IFCDAMPER" | "IFCFIRESUPPRESSIONTERMINAL" => K::FireSeal,
        "IFCSTAIR" => K::Stair,
        "IFCSTAIRFLIGHT" => K::StairFlight,
        "IFCCURTAINWALL" => K::CurtainWall,
        "IFCSITE" => K::Site,
        s if TERMINAL_TYPES.split('|').any(|t| t == s) => K::Terminal,
        _ => K::Other,
    }
}

/// Возвращает `true`, если тип `IFC` является строительным или инженерным продуктом,
/// подлежащим индексации в `TLAS` (типовые записи `*Type`/`*Style`/`*Properties` исключаются).
#[must_use]
pub fn is_ingestible_product(type_name: &str) -> bool {
    let mut buf = [0u8; 64];
    let Some(up) = upper_ascii(type_name, &mut buf) else {
        return false;
    };
    if up.ends_with("TYPE") || up.ends_with("STYLE") || up.ends_with("PROPERTIES") {
        return false;
    }
    !matches!(
        classify_geo_kind(up),
        GeoElementKind::Site | GeoElementKind::Other
    ) || up.starts_with("IFCPIPE")
        || up.starts_with("IFCDUCT")
        || up.starts_with("IFCCABLE")
        || EXTRA_PRODUCTS.split('|').any(|name| name == up)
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
    /// Проёмы по хозяевам (`host_id -> opening_ids`, `FxHashMap` под API `ifc-lite-geometry`).
    pub voids_by_host: FxHashMap<u32, Vec<u32>>,
    /// Декомпозиция агрегатов (`parent_id -> child_ids` из `IfcRelAggregates`).
    pub aggregates: HashMap<u32, Vec<u32>>,
    /// Все пары `(parent_id, child_id)` из `IfcRelAggregates`.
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
    /// Идентификаторы `IfcBuildingStorey`.
    storey_ids: HashSet<u32>,
    /// Идентификаторы `IfcSystem` / `IfcDistributionSystem` / `IfcBuildingSystem`.
    system_ids: HashSet<u32>,
    /// Обратная карта `opening_id -> host_id`.
    opening_to_host: HashMap<u32, u32>,
    /// Отложенные `IfcRelContainedInSpatialStructure` `(structure_id, elements)`.
    spatial_containments: Vec<(u32, Vec<u32>)>,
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
pub fn scan_ifc_relations(
    content: &[u8],
    decoder: &mut EntityDecoder,
) -> Result<IfcRelationsIndex, GeoError> {
    let (mut index, mut scratch) = (IfcRelationsIndex::default(), ScanScratch::default());
    let (mut scanner, mut kw_buf) = (EntityScanner::new(content), [0u8; 64]);
    while let Some((id, kw, start, end)) = scanner.next_entity() {
        index.entity_spans.insert(id, (start, end));
        let Some(up) = upper_ascii(kw, &mut kw_buf) else {
            continue;
        };
        if is_ingestible_product(up) {
            index.product_ids.push((id, classify_geo_kind(up)));
        }
        if up == "IFCPROJECT" && index.project_id.is_none() {
            index.project_id = Some(id);
        } else if matches!(
            up,
            "IFCSYSTEM" | "IFCDISTRIBUTIONSYSTEM" | "IFCBUILDINGSYSTEM"
        ) {
            scratch.system_ids.insert(id);
        } else if up.starts_with("IFCRELSPACEBOUNDARY")
            || DECODED_RELS.split('|').any(|name| name == up)
        {
            let ent = decoder
                .decode_at_uncached(start, end)
                .map_err(|err| GeoError::IfcParse(err.to_string()))?;
            record_relation(id, up, &ent, &mut index, &mut scratch);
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
fn record_relation(
    id: u32,
    up: &str,
    ent: &DecodedEntity,
    idx: &mut IfcRelationsIndex,
    sc: &mut ScanScratch,
) {
    let pair = |a, b| ent.get_ref(a).zip(ent.get_ref(b));
    match up {
        // `IfcBuildingStorey`: `Name` = attr 2, `Elevation` = attr 9.
        "IFCBUILDINGSTOREY" => {
            let name = ent
                .get_string(2)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("Storey #{id}"), str::to_owned);
            let elev = ent.get_float(9).filter(|v| v.is_finite()).unwrap_or(0.0);
            sc.storey_ids.insert(id);
            idx.storeys.push((id, name, elev));
        }
        "IFCRELVOIDSELEMENT" => {
            if let Some((h, o)) = pair(4, 5) {
                idx.voids_by_host.entry(h).or_default().push(o);
                sc.opening_to_host.insert(o, h);
            }
        }
        "IFCRELAGGREGATES" => {
            if let Some((p, cs)) = ent.get_ref(4).zip(ent.get_refs(5)) {
                idx.aggregate_pairs.extend(cs.iter().map(|&c| (p, c)));
                idx.aggregates.entry(p).or_default().extend(cs);
            }
        }
        "IFCRELCONTAINEDINSPATIALSTRUCTURE" => {
            sc.spatial_containments
                .extend(ent.get_ref(5).zip(ent.get_refs(4)));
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
            if let Some((e, ps)) = ent.get_ref(4).zip(ent.get_refs(5)) {
                sc.port_to_elem.extend(ps.into_iter().map(|p| (p, e)));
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
}

/// Разрешает отложенные ссылки, канонизирует проёмы и валидирует дерево `IfcRelAggregates`.
fn finalize_relations(index: &mut IfcRelationsIndex, sc: ScanScratch) -> Result<(), GeoError> {
    for openings in index.voids_by_host.values_mut() {
        openings.sort_unstable();
        openings.dedup();
    }
    for (st_id, elems) in sc.spatial_containments {
        let is_storey = sc.storey_ids.contains(&st_id);
        for elem in elems {
            if is_storey {
                index.storey_of_product.insert(elem, st_id);
            } else {
                index.storey_of_product.entry(elem).or_insert(st_id);
            }
        }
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
    let mut seen: HashSet<(u32, u32)> = HashSet::new();
    let resolved = sc.raw_port_links.into_iter().filter_map(|(pa, pb)| {
        sc.port_to_elem
            .get(&pa)
            .copied()
            .zip(sc.port_to_elem.get(&pb).copied())
    });
    for (ea, eb) in resolved.chain(sc.direct_elem_edges) {
        if ea != eb && seen.insert((ea.min(eb), ea.max(eb))) {
            index.port_edges.push((ea, eb));
        }
    }
    // Детерминированный пост-порядок `DFS` снизу вверх для `IfcRelAggregates`.
    let mut parents: Vec<u32> = index.aggregates.keys().copied().collect();
    parents.sort_unstable();
    let mut states: HashMap<u32, VisitState> = HashMap::with_capacity(parents.len());
    let mut order = Vec::with_capacity(parents.len());
    for root in parents {
        if !states.contains_key(&root) {
            let _ = dfs_aggregate(root, 0, &index.aggregates, &mut states, &mut order)?;
        }
    }
    index.aggregate_parents_bottom_up = order;
    Ok(())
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

/// Посещает все `#digits`-ссылки внутри сырой `STEP`-записи, пропуская `'...'` и `/* ... */`.
fn visit_step_refs(
    rec: &[u8],
    mut on_ref: impl FnMut(u32) -> Result<(), GeoError>,
) -> Result<(), GeoError> {
    let (mut pos, len) = (0usize, rec.len());
    while pos < len {
        match rec[pos] {
            b'\'' => {
                pos += 1;
                while pos < len {
                    let quote = rec[pos] == b'\'';
                    pos += 1;
                    if quote && rec.get(pos) != Some(&b'\'') {
                        break;
                    }
                    pos += usize::from(quote);
                }
            }
            b'/' if rec.get(pos + 1) == Some(&b'*') => {
                pos += 2;
                while pos + 1 < len && !(rec[pos] == b'*' && rec[pos + 1] == b'/') {
                    pos += 1;
                }
                pos = (pos + 2).min(len);
            }
            b'#' => {
                let start = pos + 1;
                pos = start;
                while pos < len && rec[pos].is_ascii_digit() {
                    pos += 1;
                }
                if let Ok(s) = std::str::from_utf8(&rec[start..pos])
                    && let Ok(ref_id) = s.parse::<u32>()
                    && ref_id > 0
                {
                    on_ref(ref_id)?;
                }
            }
            _ => pos += 1,
        }
    }
    Ok(())
}

/// Извлекает минимальный валидный `ISO-10303-21` `STEP`-подграф для продукта `root_product_id`
/// и контекста `project_id` с жёстким контролем бюджета `max_bytes`.
pub fn extract_minimal_step_subgraph<S: std::hash::BuildHasher>(
    content: &[u8],
    root_product_id: u32,
    project_id: Option<u32>,
    spans: &HashMap<u32, (usize, usize), S>,
    max_bytes: usize,
) -> Result<Arc<[u8]>, GeoError> {
    if !spans.contains_key(&root_product_id) {
        return Err(GeoError::InvalidGeometry(
            "root_product_id отсутствует в spans",
        ));
    }
    let mut est_bytes = STEP_HEADER.len().saturating_add(STEP_FOOTER.len());
    if est_bytes > max_bytes {
        return Err(GeoError::BudgetExceeded(
            "лимит max_bytes меньше заголовка STEP",
        ));
    }
    let (mut visited, mut queue) = (HashSet::new(), VecDeque::new());
    let enqueue = |step_id: u32,
                   vis: &mut HashSet<u32>,
                   q: &mut VecDeque<u32>,
                   est: &mut usize|
     -> Result<(), GeoError> {
        let Some(&(start, end)) = spans.get(&step_id) else {
            return Ok(());
        };
        if start > end || end > content.len() {
            return Err(GeoError::InvalidGeometry("некорректный срез STEP-записи"));
        }
        if !vis.insert(step_id) {
            return Ok(());
        }
        *est = est.saturating_add(content[start..end].trim_ascii_end().len() + 1);
        if *est > max_bytes {
            return Err(GeoError::BudgetExceeded("STEP-подграф превышает max_bytes"));
        }
        q.push_back(step_id);
        Ok(())
    };
    for seed in [Some(root_product_id), project_id].into_iter().flatten() {
        enqueue(seed, &mut visited, &mut queue, &mut est_bytes)?;
    }
    while let Some(cur_id) = queue.pop_front() {
        if let Some(&(start, end)) = spans.get(&cur_id) {
            visit_step_refs(&content[start..end], |r| {
                enqueue(r, &mut visited, &mut queue, &mut est_bytes)
            })?;
        }
    }
    let mut ids: Vec<u32> = visited.into_iter().collect();
    ids.sort_unstable();
    let mut out = Vec::with_capacity(est_bytes);
    out.extend_from_slice(STEP_HEADER);
    for id in ids {
        if let Some(&(start, end)) = spans.get(&id) {
            out.extend_from_slice(content[start..end].trim_ascii_end());
            out.push(b'\n');
        }
    }
    out.extend_from_slice(STEP_FOOTER);
    if out.len() > max_bytes {
        return Err(GeoError::BudgetExceeded("STEP-подграф превышает max_bytes"));
    }
    Ok(Arc::from(out))
}
