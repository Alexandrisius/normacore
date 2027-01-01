//! Линейный Fail-Closed поиск корневых ромбовидных конфликтов свойств (`DiamondPropertyConflict`).
//!
//! Для каждого спорного свойства вычисляет неперекрытую область влияния `live(s, p)` каждого
//! владельца через обратный ДП на конденсированном подграфе предков (`strict_below`), объединяет
//! области по эквивалентности `(default_value, override_type_constraint)` и находит корневые точки
//! пересечения с кэшированием `is_class_root_in` по представителю `equiv_group`.

use std::collections::{HashMap, HashSet};

use roaring::RoaringBitmap;

use super::disjoint_checks::is_class_root_in;
use crate::ids::{ClassId, PropId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{ClassDefinition, ClassPropertyBinding};

/// Лимит подтверждённых ромбовидных конфликтов в одном отчёте (Fail-Closed защита от `OOM`).
const MAX_DIAMOND_ISSUES: usize = 4_096;
/// Лимит сканирований кандидатов после обнаружения ≥ 1 конфликта (защита от `CPU` `DoS`).
const MAX_DIAMOND_SCANS: usize = 250_000;

/// Проверяет, различаются ли две привязки свойства по значению по умолчанию или сужению типа.
fn bindings_conflict(a: &ClassPropertyBinding, b: &ClassPropertyBinding) -> bool {
    a.default_value != b.default_value || a.override_type_constraint != b.override_type_constraint
}

/// Возвращает канонического представителя компоненты `equivalent_to` (`eq.min()` или сам `cid`).
fn equiv_rep(closure: &OntologyClosure, cid: ClassId) -> u32 {
    closure
        .equiv_group_of(cid)
        .and_then(RoaringBitmap::min)
        .unwrap_or(cid.0)
}

/// Выполняет линейный Fail-Closed поиск всех корневых `DiamondPropertyConflict` по графу `T-Box`.
///
/// На валидных графах без различающихся привязок завершается за $O(V)$ без аллокаций `RoaringBitmap`.
pub(super) fn check_diamond_conflicts(
    graph: &OntologyGraph,
    active: &[&ClassDefinition],
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    // Фаза 1: за один проход определяем спорные `PropId` (≥ 2 различающихся привязок)
    // и сразу ловим дубли одного `PropId` с разными значениями внутри одного `own_properties`.
    let mut first_seen: HashMap<PropId, &ClassPropertyBinding> = HashMap::new();
    let mut conflict_props: HashSet<PropId> = HashSet::new();
    let mut self_conflicted: HashSet<(ClassId, PropId)> = HashSet::new();
    let mut emitted = 0usize;

    for cls in active {
        if cls.own_properties.is_empty() {
            continue;
        }
        let mut local_seen: Option<HashMap<PropId, &ClassPropertyBinding>> =
            (cls.own_properties.len() >= 2)
                .then(|| HashMap::with_capacity(cls.own_properties.len()));
        for b in &cls.own_properties {
            if let Some(first) = first_seen.get(&b.prop_id) {
                if bindings_conflict(first, b) {
                    conflict_props.insert(b.prop_id);
                }
            } else {
                first_seen.insert(b.prop_id, b);
            }
            if let Some(seen) = local_seen.as_mut() {
                if let Some(prev) = seen.get(&b.prop_id) {
                    if bindings_conflict(prev, b) && self_conflicted.insert((cls.id, b.prop_id)) {
                        issues.push(TBoxIssue::error(TBoxIssueKind::DiamondPropertyConflict {
                            class_id: cls.id,
                            prop_id: b.prop_id,
                        }));
                        emitted += 1;
                        if emitted >= MAX_DIAMOND_ISSUES {
                            return;
                        }
                    }
                } else {
                    seen.insert(b.prop_id, b);
                }
            }
        }
    }
    if conflict_props.is_empty() {
        return;
    }

    // Фаза 2: группируем владельцев спорных свойств по `PropId` в детерминированном порядке.
    let mut by_prop: HashMap<PropId, Vec<(ClassId, &ClassPropertyBinding)>> = HashMap::new();
    for cls in active {
        for b in &cls.own_properties {
            if conflict_props.contains(&b.prop_id) {
                by_prop.entry(b.prop_id).or_default().push((cls.id, b));
            }
        }
    }
    let mut props: Vec<(PropId, Vec<(ClassId, &ClassPropertyBinding)>)> =
        by_prop.into_iter().collect();
    props.sort_unstable_by_key(|(pid, _)| *pid);

    // Точки слияния `join_nodes` строим один раз на все спорные свойства.
    let mut join_nodes = RoaringBitmap::new();
    for cls in active {
        if cls.parents.len() >= 2 || closure.equiv_group_of(cls.id).is_some() {
            let _ = join_nodes.try_push(cls.id.0);
        }
    }
    if join_nodes.is_empty() {
        return;
    }

    let mut found: Vec<(ClassId, PropId)> = Vec::new();
    let mut strict_cache: HashMap<Vec<u32>, HashMap<u32, RoaringBitmap>> = HashMap::new();
    let mut scans = 0usize;
    for (prop_id, owners) in props {
        if emitted >= MAX_DIAMOND_ISSUES || (emitted >= 1 && scans >= MAX_DIAMOND_SCANS) {
            break;
        }
        check_single_prop_diamonds(
            graph,
            closure,
            prop_id,
            &owners,
            &join_nodes,
            &self_conflicted,
            &mut strict_cache,
            &mut found,
            &mut emitted,
            &mut scans,
        );
    }
    found.sort_unstable();
    for (class_id, prop_id) in found {
        issues.push(TBoxIssue::error(TBoxIssueKind::DiamondPropertyConflict {
            class_id,
            prop_id,
        }));
    }
}

/// Вычисляет корневые ромбовидные конфликты для одного спорного свойства `prop_id`.
#[allow(clippy::too_many_arguments)]
fn check_single_prop_diamonds(
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    prop_id: PropId,
    owners: &[(ClassId, &ClassPropertyBinding)],
    join_nodes: &RoaringBitmap,
    self_conflicted: &HashSet<(ClassId, PropId)>,
    strict_cache: &mut HashMap<Vec<u32>, HashMap<u32, RoaringBitmap>>,
    found: &mut Vec<(ClassId, PropId)>,
    emitted: &mut usize,
    scans: &mut usize,
) {
    let mut owners_bm = RoaringBitmap::new();
    for &(cid, _) in owners {
        owners_bm.insert(cid.0);
    }

    // Подсчитываем точное число пар строгого перекрытия `(s, s')` для выбора оптимального пути.
    let mut desc_with_sub = RoaringBitmap::new();
    let mut override_pairs = 0u64;
    for &(cid, _) in owners {
        let Some(desc) = closure.descendants_of(cid) else {
            continue;
        };
        let eq_len = closure
            .equiv_group_of(cid)
            .map_or(1, |eq| eq.intersection_len(&owners_bm));
        let strict_cnt = desc.intersection_len(&owners_bm).saturating_sub(eq_len);
        if strict_cnt > 0 {
            override_pairs = override_pairs.saturating_add(strict_cnt);
            desc_with_sub |= desc;
        }
    }

    // Прямой путь при малом `override_pairs` (например, `Root -> Bot` = 1 операция на 50K узлах),
    // иначе — кэшируемый по набору владельцев обратный ДП по конденсированному подграфу.
    let direct_strict: HashMap<u32, RoaringBitmap>;
    let strict_below: &HashMap<u32, RoaringBitmap> = if override_pairs == 0 {
        direct_strict = HashMap::new();
        &direct_strict
    } else if override_pairs <= (owners.len() as u64).saturating_mul(4) {
        direct_strict = compute_strict_below_direct(closure, owners, &owners_bm);
        &direct_strict
    } else {
        let owners_key: Vec<u32> = owners_bm.iter().collect();
        strict_cache.entry(owners_key).or_insert_with(|| {
            compute_strict_below(graph, closure, owners, &owners_bm, &desc_with_sub)
        })
    };

    // Объединяем живые области `live(s, p)` за $O(1)$ по ключу `(default_value, override_type)` (`SipHash`).
    let mut val_buckets: HashMap<_, RoaringBitmap> = HashMap::new();
    for &(cid, binding) in owners {
        let Some(desc) = closure.descendants_of(cid) else {
            continue;
        };
        let rep = equiv_rep(closure, cid);
        let live = strict_below
            .get(&rep)
            .map_or_else(|| desc.clone(), |covered| desc - covered);
        if live.is_empty() {
            continue;
        }
        let key = (&binding.default_value, &binding.override_type_constraint);
        if let Some(bm) = val_buckets.get_mut(&key) {
            *bm |= &live;
        } else {
            val_buckets.insert(key, live);
        }
    }
    if val_buckets.len() < 2 {
        return;
    }

    // За один линейный проход находим все классы, попавшие в ≥ 2 разных `live`-бакета.
    let mut seen_once = RoaringBitmap::new();
    let mut conflicts_bm = RoaringBitmap::new();
    for bm in val_buckets.values() {
        conflicts_bm |= &seen_once & bm;
        seen_once |= bm;
    }
    if conflicts_bm.is_empty() {
        return;
    }

    // Отбираем корневые точки конфликта среди `join_nodes` с кэшированием по `equiv_rep`
    // и честным учётом числа проверенных рёбер `checked_edges` в бюджете `scans`.
    let cands = &conflicts_bm & join_nodes;
    let mut eq_root_cache: HashMap<u32, bool> = HashMap::new();
    for raw in cands {
        if *emitted >= MAX_DIAMOND_ISSUES || (*emitted >= 1 && *scans >= MAX_DIAMOND_SCANS) {
            break;
        }
        let cid = ClassId(raw);
        if self_conflicted.contains(&(cid, prop_id)) {
            *scans = scans.saturating_add(1);
            continue;
        }
        let (is_root, checked) = if let Some(eq_bm) = closure.equiv_group_of(cid) {
            let rep = eq_bm.min().unwrap_or(raw);
            if let Some(&cached) = eq_root_cache.get(&rep) {
                (cached, 1)
            } else {
                let (ok, edges) = is_class_root_in(graph, closure, cid, &conflicts_bm);
                eq_root_cache.insert(rep, ok);
                (ok, edges)
            }
        } else {
            is_class_root_in(graph, closure, cid, &conflicts_bm)
        };
        *scans = scans.saturating_add(checked.max(1));
        if is_root {
            found.push((cid, prop_id));
            *emitted += 1;
        }
    }
}

/// Прямое вычисление `strict_below` без обхода промежуточных вершин при малом числе перекрытий.
fn compute_strict_below_direct(
    closure: &OntologyClosure,
    owners: &[(ClassId, &ClassPropertyBinding)],
    owners_bm: &RoaringBitmap,
) -> HashMap<u32, RoaringBitmap> {
    let mut strict_below: HashMap<u32, RoaringBitmap> = HashMap::new();
    let mut seen_reps: HashSet<u32> = HashSet::new();
    for &(cid, _) in owners {
        let rep = equiv_rep(closure, cid);
        if !seen_reps.insert(rep) {
            continue;
        }
        let Some(desc) = closure.descendants_of(cid) else {
            continue;
        };
        let mut sub_owners = desc & owners_bm;
        if let Some(eq) = closure.equiv_group_of(cid) {
            sub_owners -= eq;
        } else {
            sub_owners.remove(cid.0);
        }
        if sub_owners.is_empty() {
            continue;
        }
        let mut covered = RoaringBitmap::new();
        for sub_raw in sub_owners {
            if let Some(sd) = closure.descendants_of(ClassId(sub_raw)) {
                covered |= sd;
            }
        }
        if !covered.is_empty() {
            strict_below.insert(rep, covered);
        }
    }
    strict_below
}

/// Обратным ДП по конденсированному подграфу между предками- и потомками-владельцами
/// вычисляет для каждого `rep` объединение `desc(s')` всех строгих потомков-владельцев `s' ≺ rep`.
fn compute_strict_below(
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    owners: &[(ClassId, &ClassPropertyBinding)],
    owners_bm: &RoaringBitmap,
    desc_with_sub: &RoaringBitmap,
) -> HashMap<u32, RoaringBitmap> {
    // В подграф `sub_nodes` входят только узлы, лежащие на путях от перекрываемых владельцев к перекрывающим.
    let mut anc_union = RoaringBitmap::new();
    for &(cid, _) in owners {
        if let Some(anc) = closure.ancestors_of(cid) {
            anc_union |= anc;
        }
    }
    let sub_nodes = &anc_union & desc_with_sub;

    // Конденсируем узлы `sub_nodes` по `equiv_rep` и строим рёбра `parent_rep -> child_rep`.
    let mut reps: Vec<(u64, u32)> = Vec::new();
    let mut rep_seen: HashSet<u32> = HashSet::new();
    let mut children_of: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut has_owner_in_rep: HashSet<u32> = HashSet::new();

    for raw in &sub_nodes {
        let cid = ClassId(raw);
        let rep = equiv_rep(closure, cid);
        if owners_bm.contains(raw) {
            has_owner_in_rep.insert(rep);
        }
        if rep_seen.insert(rep) {
            let depth = closure.ancestors_of(cid).map_or(0, RoaringBitmap::len);
            reps.push((depth, rep));
        }
        if let Some(cls) = graph.class(cid) {
            for edge in &cls.parents {
                let p = edge.parent;
                if sub_nodes.contains(p.0) {
                    let p_rep = equiv_rep(closure, p);
                    if p_rep != rep {
                        children_of.entry(p_rep).or_default().push(rep);
                    }
                }
            }
        }
    }

    // Сортируем по убыванию `anc.len()` (снизу вверх: строгие потомки строго раньше предков).
    reps.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut all_below: HashMap<u32, RoaringBitmap> = HashMap::with_capacity(reps.len());
    let mut strict_below: HashMap<u32, RoaringBitmap> = HashMap::new();

    for (_, rep) in reps {
        let mut strict = RoaringBitmap::new();
        if let Some(children) = children_of.get_mut(&rep) {
            children.sort_unstable();
            children.dedup();
            for &ch in children.iter() {
                if let Some(ch_bm) = all_below.get(&ch) {
                    strict |= ch_bm;
                }
            }
        }
        if has_owner_in_rep.contains(&rep) {
            let mut all = if strict.is_empty() {
                RoaringBitmap::new()
            } else {
                let copy = strict.clone();
                strict_below.insert(rep, strict);
                copy
            };
            if let Some(d) = closure.descendants_of(ClassId(rep)) {
                all |= d;
            }
            if !all.is_empty() {
                all_below.insert(rep, all);
            }
        } else if !strict.is_empty() {
            all_below.insert(rep, strict);
        }
    }
    strict_below
}
