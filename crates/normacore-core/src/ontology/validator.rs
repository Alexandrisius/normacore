//! Высокопроизводительный Closed-World `T-Box` валидатор (Pitfall Gate) для `OntologyGraph`.
//!
//! Проверяет граф до 100 000 классов за < 200 мс: итеративный `Tarjan SCC` на `CSR` без рекурсии
//! (в модуле `tarjan`), zero-alloc проверку `DisjointWith` через `RoaringBitmap` с направленным
//! `BFS`, `transitive reduction` и локальные проверки свойств, омонимов, связей и ролей.

use std::collections::VecDeque;
use std::hash::Hash;

use roaring::RoaringBitmap;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use super::tarjan::check_hierarchy_cycles;
use crate::ids::{ClassId, RoleId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{
    DisjointExplanation, RoleDisjointExplanation, TBoxIssue, TBoxIssueKind, TBoxSeverity,
    TBoxValidationReport, ValidationStats, run_local_checks,
};
use crate::ontology::types::{ClassDefinition, ClassLifecycle, PropertyValue};

/// Максимальная глубина вложенности при проверке `PropertyValue` (защита от `DoS`).
const MAX_PROPERTY_VALUE_DEPTH: usize = 64;

/// Closed-World `T-Box` валидатор онтологии `NormaCore` (Pitfall Gate).
pub struct TBoxValidator;

impl TBoxValidator {
    /// Выполняет полную валидацию `OntologyGraph` и формирует детерминированный отчёт.
    #[must_use]
    pub fn validate(graph: &OntologyGraph) -> TBoxValidationReport {
        let mut issues = Vec::new();
        let (cls, c_idx) =
            index_active(graph.classes().iter().filter(|c| !c.is_deleted()), |c| c.id);
        let (roles, r_idx) =
            index_active(graph.roles().iter().filter(|r| !r.is_deleted()), |r| r.id);

        // Фаза 1: итеративный `Tarjan SCC` по классам/ролям и конденсация `equivalent_to`.
        let has_cycle = check_hierarchy_cycles(&cls, &c_idx, &roles, &r_idx, &mut issues);

        // Фаза 2: построение `OntologyClosure` и структурные/дизъюнктные проверки.
        let closure = if has_cycle {
            None
        } else {
            OntologyClosure::build_from_graph(graph).ok()
        };
        if let Some(cl) = closure.as_ref() {
            check_class_structure(graph, &cls, &c_idx, cl, &mut issues);
            check_disjoint_all(graph, cl, &mut issues);
        }

        // Фаза 3: локальные проверки свойств, значений по умолчанию, омонимов, связей и ролей.
        check_class_property_values(&cls, &mut issues);
        run_local_checks(graph, closure.as_ref(), &mut issues);
        let stats = compute_stats(cls.len(), roles.len(), graph, &issues);
        TBoxValidationReport {
            is_valid: stats.error_count == 0,
            issues,
            closure,
            stats,
        }
    }

    /// Возвращает отсортированный список избыточных рёбер `(child, redundant_parent)`
    /// для `transitive reduction`.
    #[must_use]
    pub fn redundant_parent_edges(
        graph: &OntologyGraph,
        closure: &OntologyClosure,
    ) -> Vec<(ClassId, ClassId)> {
        let mut active: Vec<&ClassDefinition> = graph
            .classes()
            .iter()
            .filter(|c| !c.is_deleted() && c.parents.len() >= 2)
            .collect();
        active.sort_unstable_by_key(|c| c.id);
        let mut out = Vec::new();
        for cls in active {
            for (i, edge) in cls.parents.iter().enumerate() {
                let p = edge.parent;
                if !cls.parents[..i].iter().any(|e| e.parent == p)
                    && closure.ancestors_of(p).is_some()
                    && is_parent_redundant(cls, p, closure)
                {
                    out.push((cls.id, p));
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// Плотно индексирует и сортирует активные сущности по их ID (`FxHashMap<Id, usize>`).
fn index_active<'a, T, Id: Copy + Ord + Hash>(
    iter: impl Iterator<Item = &'a T>,
    id_of: fn(&T) -> Id,
) -> (Vec<&'a T>, FxHashMap<Id, usize>) {
    let mut items: Vec<&'a T> = iter.collect();
    items.sort_unstable_by_key(|x| id_of(x));
    let mut map = FxHashMap::with_capacity_and_hasher(items.len(), FxBuildHasher);
    for (i, x) in items.iter().enumerate() {
        map.insert(id_of(x), i);
    }
    (items, map)
}

/// Горячий проход по классам: укоренённость, осиротение, ссылки, `transitive reduction` и обёртки.
fn check_class_structure(
    graph: &OntologyGraph,
    active: &[&ClassDefinition],
    id_to_idx: &FxHashMap<ClassId, usize>,
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    use TBoxIssueKind as K;
    let mut frozen_bm = RoaringBitmap::new();
    for cls in active {
        if cls.is_frozen() {
            let _ = frozen_bm.try_push(cls.id.0);
        }
    }
    for cls in active {
        if cls.lifecycle == ClassLifecycle::Orphan {
            issues.push(TBoxIssue::warning(K::OrphanClass(cls.id)));
        }
        if closure
            .ancestors_of(cls.id)
            .is_some_and(|a| a.is_disjoint(&frozen_bm))
        {
            issues.push(TBoxIssue::error(K::UnrootedClass(cls.id)));
        }
        let mut pri_cnt = 0usize;
        for (i, edge) in cls.parents.iter().enumerate() {
            let p = edge.parent;
            pri_cnt += usize::from(edge.is_primary);
            if graph.class(p).is_none() {
                issues.push(TBoxIssue::error(K::UnknownParentReference {
                    class_id: cls.id,
                    missing_parent: p,
                }));
            } else if cls.parents.len() >= 2 {
                let dups = cls.parents[..i].iter().filter(|e| e.parent == p).count();
                if dups == 1 {
                    issues.push(TBoxIssue::warning(K::DuplicateParentEdge {
                        child: cls.id,
                        parent: p,
                    }));
                } else if dups == 0
                    && id_to_idx.contains_key(&p)
                    && is_parent_redundant(cls, p, closure)
                {
                    issues.push(TBoxIssue::warning(K::RedundantParentEdge {
                        child: cls.id,
                        parent: p,
                    }));
                }
            }
        }
        if pri_cnt > 1 {
            let mut primary_parents: Vec<ClassId> = cls
                .parents
                .iter()
                .filter(|e| e.is_primary)
                .map(|e| e.parent)
                .collect();
            primary_parents.sort_unstable();
            issues.push(TBoxIssue::error(K::MultiplePrimaryParents {
                class_id: cls.id,
                primary_parents,
            }));
        }
        for b in &cls.own_properties {
            if graph.property(b.prop_id).is_none() {
                issues.push(TBoxIssue::error(K::UnknownPropertyReference {
                    class_id: cls.id,
                    missing_prop: b.prop_id,
                }));
            }
        }
        if cls.lifecycle == ClassLifecycle::Active
            && !cls.is_frozen()
            && !cls.is_abstract
            && cls.own_properties.is_empty()
            && !cls.has_attached_rules
            && cls.disjoint_with.is_empty()
            && closure.descendants_of(cls.id).is_some_and(|d| d.len() == 1)
        {
            issues.push(TBoxIssue::warning(K::WrapperClassWithoutSemantics(cls.id)));
        }
    }
}

/// Проверяет корректность `default_value` и `override_type_constraint` в `own_properties` классов.
///
/// Выполняется независимо от наличия `OntologyClosure`, чтобы ловить битые значения и при циклах.
fn check_class_property_values(active: &[&ClassDefinition], issues: &mut Vec<TBoxIssue>) {
    for cls in active {
        for binding in &cls.own_properties {
            let bad_override = binding
                .override_type_constraint
                .as_ref()
                .is_some_and(|ty| !ty.has_valid_units());
            let bad_default = binding
                .default_value
                .as_ref()
                .is_some_and(|val| !is_valid_property_value(val));
            if bad_override || bad_default {
                issues.push(TBoxIssue::error(
                    TBoxIssueKind::InvalidPropertyDefaultValue {
                        class_id: cls.id,
                        prop_id: binding.prop_id,
                    },
                ));
            }
        }
    }
}

/// Итеративно проверяет инварианты `PropertyValue`: `Range.min <= Range.max`, положительность
/// толщины и теплопроводности слоёв `MaterialLayers`, а также лимит глубины вложенности.
fn is_valid_property_value(root: &PropertyValue) -> bool {
    let mut stack = vec![(root, 0usize)];
    while let Some((val, depth)) = stack.pop() {
        if depth > MAX_PROPERTY_VALUE_DEPTH {
            return false;
        }
        match val {
            PropertyValue::Range { min, max } => {
                if min > max {
                    return false;
                }
            }
            PropertyValue::MaterialLayers(layers) => {
                for layer in layers {
                    if !layer.thickness_mm.is_positive() {
                        return false;
                    }
                    if layer
                        .thermal_conductivity
                        .as_ref()
                        .is_some_and(|k| !k.is_positive())
                    {
                        return false;
                    }
                }
            }
            PropertyValue::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            PropertyValue::Struct(fields) => {
                for item in fields.values() {
                    stack.push((item, depth + 1));
                }
            }
            PropertyValue::Rational(_)
            | PropertyValue::Int(_)
            | PropertyValue::Bool(_)
            | PropertyValue::String(_)
            | PropertyValue::Enum(_)
            | PropertyValue::Date(_)
            | PropertyValue::FireRating(_) => {}
        }
    }
    true
}

/// Проверяет за O(1) на соседа, перекрывается ли родитель `parent` другим родителем класса.
fn is_parent_redundant(cls: &ClassDefinition, parent: ClassId, closure: &OntologyClosure) -> bool {
    cls.parents
        .iter()
        .any(|o| o.parent != parent && closure.is_subclass_of(o.parent, parent))
}

/// Проверяет `DisjointWith` для классов и ролей с zero-alloc отсечением и направленным `BFS`.
fn check_disjoint_all(
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    find_disjoint_roots(
        closure.disjoint_class_pairs(),
        |id| closure.descendants_of(id),
        ClassId,
        |cid, cf| {
            graph.class(cid).is_some_and(|c| {
                !c.parents
                    .iter()
                    .any(|e| e.parent != cid && cf.contains(e.parent.0))
            })
        },
        |u, tgt, out| {
            if let Some(c) = graph.class(u) {
                out.extend(
                    c.parents
                        .iter()
                        .map(|e| e.parent)
                        .chain(c.equivalent_to.iter().copied())
                        .filter(|&n| closure.is_subclass_of(n, tgt)),
                );
            }
        },
        |class_id, disjoint_a, disjoint_b, path_to_a, path_to_b| {
            issues.push(TBoxIssue::error(TBoxIssueKind::UnsatisfiableClass(
                DisjointExplanation {
                    class_id,
                    disjoint_a,
                    disjoint_b,
                    path_to_a,
                    path_to_b,
                },
            )));
        },
    );
    find_disjoint_roots(
        closure.disjoint_role_pairs(),
        |id| closure.role_descendants_of(id),
        RoleId,
        |rid, cf| {
            graph
                .role(rid)
                .is_some_and(|r| !r.parents.iter().any(|&p| p != rid && cf.contains(p.0)))
        },
        |u, tgt, out| {
            if let Some(r) = graph.role(u) {
                out.extend(r.parents.iter().copied().filter(|&n| {
                    closure
                        .role_ancestors_of(n)
                        .is_some_and(|a| a.contains(tgt.0))
                }));
            }
        },
        |role_id, disjoint_a, disjoint_b, path_to_a, path_to_b| {
            issues.push(TBoxIssue::error(TBoxIssueKind::UnsatisfiableRole(
                RoleDisjointExplanation {
                    role_id,
                    disjoint_a,
                    disjoint_b,
                    path_to_a,
                    path_to_b,
                },
            )));
        },
    );
}

/// Обобщённый поиск корневых точек конфликта `DisjointWith` с zero-alloc fast-path и `BFS`.
fn find_disjoint_roots<'a, Id: Copy + Ord + Hash>(
    pairs: &[(Id, Id)],
    desc_of: impl Fn(Id) -> Option<&'a RoaringBitmap>,
    from_raw: fn(u32) -> Id,
    is_root: impl Fn(Id, &RoaringBitmap) -> bool,
    neighbors: impl Fn(Id, Id, &mut Vec<Id>),
    mut emit: impl FnMut(Id, Id, Id, Vec<Id>, Vec<Id>),
) {
    for &(a, b) in pairs {
        let (Some(da), Some(db)) = (desc_of(a), desc_of(b)) else {
            continue;
        };
        if da.is_disjoint(db) {
            continue;
        }
        let conflict = da & db;
        for raw in &conflict {
            let root_id = from_raw(raw);
            if !is_root(root_id, &conflict) {
                continue;
            }
            let pa = bfs_path_up(root_id, a, |u, out| neighbors(u, a, out));
            let pb = bfs_path_up(root_id, b, |u, out| neighbors(u, b, out));
            emit(root_id, a, b, pa, pb);
        }
    }
}

/// Обобщённый короткий направленный `BFS` вверх по иерархии от `start` к `target`.
fn bfs_path_up<Id: Copy + Ord + Hash>(
    start: Id,
    target: Id,
    mut neighbors: impl FnMut(Id, &mut Vec<Id>),
) -> Vec<Id> {
    if start == target {
        return vec![start];
    }
    let (mut q, mut prev, mut seen) = (
        VecDeque::from([start]),
        FxHashMap::default(),
        FxHashSet::default(),
    );
    seen.insert(start);
    let mut nexts = Vec::new();
    while let Some(cur) = q.pop_front() {
        nexts.clear();
        neighbors(cur, &mut nexts);
        nexts.sort_unstable();
        nexts.dedup();
        for &next in &nexts {
            if !seen.insert(next) {
                continue;
            }
            prev.insert(next, cur);
            if next == target {
                let (mut path, mut node) = (vec![target], target);
                while node != start {
                    let Some(&p) = prev.get(&node) else { break };
                    path.push(p);
                    node = p;
                }
                path.reverse();
                return path;
            }
            q.push_back(next);
        }
    }
    vec![start, target]
}

/// Подсчитывает итоговую статистику отчёта без аллокаций при отсутствии неудовлетворимых классов.
fn compute_stats(
    active_classes: usize,
    active_roles: usize,
    graph: &OntologyGraph,
    issues: &[TBoxIssue],
) -> ValidationStats {
    let mut stats = ValidationStats {
        active_classes,
        active_roles,
        properties: graph.properties().len(),
        relations: graph.relations().len(),
        ..ValidationStats::default()
    };
    let mut unsat: Option<FxHashSet<ClassId>> = None;
    for issue in issues {
        match issue.severity {
            TBoxSeverity::Error => stats.error_count += 1,
            TBoxSeverity::Warning => stats.warning_count += 1,
        }
        match &issue.kind {
            TBoxIssueKind::RedundantParentEdge { .. } => stats.redundant_edges += 1,
            TBoxIssueKind::UnsatisfiableClass(e) => {
                unsat
                    .get_or_insert_with(FxHashSet::default)
                    .insert(e.class_id);
            }
            _ => {}
        }
    }
    stats.unsatisfiable_classes = unsat.map_or(0, |s| s.len());
    stats
}
