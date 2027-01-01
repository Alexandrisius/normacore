//! Высокопроизводительный Closed-World `T-Box` валидатор (`Pitfall Gate`) для `OntologyGraph`.
//!
//! Проверяет граф до 100 000 классов за < 200 мс: итеративный `Tarjan SCC` на `CSR` без рекурсии
//! (в модуле `tarjan`), zero-alloc проверку `DisjointWith` через `RoaringBitmap` с направленным
//! `BFS`, `transitive reduction` за $O(K)$, поиск ромбовидных конфликтов свойств и локальные проверки.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use roaring::RoaringBitmap;

use super::diamond_checks::check_diamond_conflicts;
use super::disjoint_checks::{find_disjoint_roots, is_class_root_in};
use super::local_checks::run_local_checks;
use super::tarjan::check_hierarchy_cycles;
use super::value_checks::check_class_property_values;
use crate::ids::{ClassId, RoleId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{
    DisjointExplanation, RoleDisjointExplanation, TBoxIssue, TBoxIssueKind, TBoxSeverity,
    TBoxValidationReport, ValidationStats,
};
use crate::ontology::types::{ClassDefinition, ClassLifecycle, RoleDefinition};

/// Порог переключения проверки родителей с простого цикла на $O(K)$ `RoaringBitmap`.
const PARENT_LINEAR_THRESHOLD: usize = 16;

/// Closed-World `T-Box` валидатор онтологии `NormaCore` (`Pitfall Gate`).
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

        // Фаза 2: построение `OntologyClosure`, структурные, diamond и дизъюнктные проверки.
        let closure = (!has_cycle)
            .then(|| OntologyClosure::build_from_graph(graph).ok())
            .flatten();
        if let Some(cl) = closure.as_ref() {
            check_class_structure(graph, &cls, cl, &mut issues);
            check_diamond_conflicts(graph, &cls, cl, &mut issues);
            check_disjoint_all(graph, &cls, &roles, cl, &mut issues);
        }

        // Фаза 3: локальные проверки свойств, значений по умолчанию, омонимов, связей и ролей.
        check_class_property_values(graph, &cls, &mut issues);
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
        let mut out: Vec<_> = graph
            .classes()
            .iter()
            .filter(|c| !c.is_deleted() && c.parents.len() >= 2)
            .flat_map(|c| {
                collect_redundant_parents(c, closure)
                    .into_iter()
                    .map(move |p| (c.id, p))
            })
            .collect();
        out.sort_unstable();
        out
    }
}

/// Плотно индексирует и сортирует активные сущности по их `ID` (`HashMap` на `SipHash`).
fn index_active<'a, T, Id: Copy + Ord + Hash>(
    iter: impl Iterator<Item = &'a T>,
    id_of: fn(&T) -> Id,
) -> (Vec<&'a T>, HashMap<Id, usize>) {
    let mut items: Vec<&'a T> = iter.collect();
    items.sort_unstable_by_key(|x| id_of(x));
    let map = items
        .iter()
        .enumerate()
        .map(|(i, x)| (id_of(x), i))
        .collect();
    (items, map)
}

/// Горячий проход по классам: укоренённость, осиротение, ссылки, `transitive reduction` и обёртки.
fn check_class_structure(
    graph: &OntologyGraph,
    active: &[&ClassDefinition],
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    use TBoxIssueKind as K;
    let mut frozen_bm = RoaringBitmap::new();
    for c in active.iter().filter(|c| c.is_frozen()) {
        let _ = frozen_bm.try_push(c.id.0);
    }
    for cls in active {
        let id = cls.id;
        if cls.lifecycle == ClassLifecycle::Orphan {
            issues.push(TBoxIssue::warning(K::OrphanClass(id)));
        }
        if closure
            .ancestors_of(id)
            .is_some_and(|a| a.is_disjoint(&frozen_bm))
        {
            issues.push(TBoxIssue::error(K::UnrootedClass(id)));
        }
        collect_parent_issues(cls, graph, closure, issues);
        for &missing_target in &cls.disjoint_with {
            if graph.class(missing_target).is_none() {
                issues.push(TBoxIssue::error(K::UnknownDisjointClassReference {
                    class_id: id,
                    missing_target,
                }));
            }
        }
        for b in &cls.own_properties {
            if graph.property(b.prop_id).is_none() {
                issues.push(TBoxIssue::error(K::UnknownPropertyReference {
                    class_id: id,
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
            && closure.descendants_of(id).is_some_and(|d| d.len() == 1)
        {
            issues.push(TBoxIssue::warning(K::WrapperClassWithoutSemantics(id)));
        }
    }
}

/// Проверяет родительские рёбра класса: неизвестные ссылки, дубликаты, избыточность и `is_primary`.
fn collect_parent_issues(
    cls: &ClassDefinition,
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    use TBoxIssueKind as K;
    let (id, mut pri_cnt) = (cls.id, 0usize);
    for e in &cls.parents {
        pri_cnt += usize::from(e.is_primary);
        if graph.class(e.parent).is_none() {
            issues.push(TBoxIssue::error(K::UnknownParentReference {
                class_id: id,
                missing_parent: e.parent,
            }));
        }
    }
    if cls.parents.len() >= 2 {
        let mut dups = Vec::new();
        if cls.parents.len() <= PARENT_LINEAR_THRESHOLD {
            for (i, e) in cls.parents.iter().enumerate() {
                if graph.class(e.parent).is_some()
                    && cls.parents[..i]
                        .iter()
                        .filter(|x| x.parent == e.parent)
                        .count()
                        == 1
                {
                    dups.push(e.parent);
                }
            }
        } else {
            let mut cnt: HashMap<ClassId, usize> = HashMap::with_capacity(cls.parents.len());
            for e in cls
                .parents
                .iter()
                .filter(|e| graph.class(e.parent).is_some())
            {
                *cnt.entry(e.parent).or_insert(0) += 1;
            }
            dups.extend(cnt.into_iter().filter_map(|(p, c)| (c > 1).then_some(p)));
            dups.sort_unstable();
        }
        for parent in dups {
            issues.push(TBoxIssue::warning(K::DuplicateParentEdge {
                child: id,
                parent,
            }));
        }
        for parent in collect_redundant_parents(cls, closure) {
            issues.push(TBoxIssue::warning(K::RedundantParentEdge {
                child: id,
                parent,
            }));
        }
    }
    if pri_cnt > 1 {
        let mut primary_parents: Vec<ClassId> = cls
            .parents
            .iter()
            .filter_map(|e| e.is_primary.then_some(e.parent))
            .collect();
        primary_parents.sort_unstable();
        issues.push(TBoxIssue::error(K::MultiplePrimaryParents {
            class_id: id,
            primary_parents,
        }));
    }
}

/// Возвращает отсортированные избыточные активные родители класса (`<= 16` линейно, `> 16` за $O(K)$).
fn collect_redundant_parents(cls: &ClassDefinition, closure: &OntologyClosure) -> Vec<ClassId> {
    let mut out = Vec::new();
    if cls.parents.len() < 2 {
        return out;
    }
    if cls.parents.len() <= PARENT_LINEAR_THRESHOLD {
        let pri = |x| cls.parents.iter().any(|e| e.parent == x && e.is_primary);
        for (i, e) in cls.parents.iter().enumerate() {
            let p = e.parent;
            if cls.parents[..i].iter().any(|x| x.parent == p) || closure.ancestors_of(p).is_none() {
                continue;
            }
            let p_pri = pri(p);
            let red = cls.parents.iter().any(|o| {
                let op = o.parent;
                op != p
                    && closure.is_subclass_of(op, p)
                    && (!closure.is_subclass_of(p, op)
                        || (pri(op), Reverse(op)) > (p_pri, Reverse(p)))
            });
            if red {
                out.push(p);
            }
        }
        out.sort_unstable();
        return out;
    }
    // $O(K)$-путь на `SipHash` + `RoaringBitmap`: выбираем канонического родителя на группу `≡`.
    let mut active: HashMap<ClassId, bool> = HashMap::with_capacity(cls.parents.len());
    for e in cls
        .parents
        .iter()
        .filter(|e| closure.ancestors_of(e.parent).is_some())
    {
        *active.entry(e.parent).or_insert(false) |= e.is_primary;
    }
    let mut best: HashMap<u32, (ClassId, bool)> = HashMap::with_capacity(active.len());
    for (p, pri) in active {
        let rep = closure
            .equiv_group_of(p)
            .and_then(RoaringBitmap::min)
            .unwrap_or(p.0);
        if let Some(cur) = best.get_mut(&rep) {
            if (pri, Reverse(p)) > (cur.1, Reverse(cur.0)) {
                out.push(cur.0);
                *cur = (p, pri);
            } else {
                out.push(p);
            }
        } else {
            best.insert(rep, (p, pri));
        }
    }
    if best.len() >= 2 {
        let mut strict_anc = RoaringBitmap::new();
        for &(q, _) in best.values() {
            if let Some(anc) = closure.ancestors_of(q) {
                if let Some(eq) = closure.equiv_group_of(q) {
                    let mut strict = anc.clone();
                    strict -= eq;
                    strict_anc |= strict;
                } else {
                    let had = strict_anc.contains(q.0);
                    strict_anc |= anc;
                    if !had {
                        strict_anc.remove(q.0);
                    }
                }
            }
        }
        out.extend(
            best.values()
                .filter_map(|&(q, _)| strict_anc.contains(q.0).then_some(q)),
        );
    }
    out.sort_unstable();
    out
}

/// Проверяет `DisjointWith` для классов и ролей с zero-alloc отсечением, ленивой фильтрацией
/// `join_nodes`, кэшем групп эквивалентности, лимитами `CPU`/`OOM` и направленным `BFS`.
fn check_disjoint_all(
    graph: &OntologyGraph,
    active_classes: &[&ClassDefinition],
    active_roles: &[&RoleDefinition],
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    let cls_hits = find_disjoint_roots(
        closure.disjoint_class_pairs(),
        || {
            let mut bm = RoaringBitmap::new();
            for c in active_classes {
                if c.parents.len() >= 2 || closure.equiv_group_of(c.id).is_some() {
                    let _ = bm.try_push(c.id.0);
                }
            }
            bm
        },
        |id| closure.descendants_of(id),
        |id| id.0,
        ClassId,
        |cid| closure.equiv_group_of(cid).and_then(RoaringBitmap::min),
        |cid, cf| is_class_root_in(graph, closure, cid, cf),
        |u, tgt, out| {
            let mut raw = 0usize;
            if let Some(c) = graph.class(u) {
                for n in c
                    .parents
                    .iter()
                    .map(|e| e.parent)
                    .chain(c.equivalent_to.iter().copied())
                    .chain(graph.incoming_equivalents(u))
                {
                    raw = raw.saturating_add(1);
                    if closure.is_subclass_of(n, tgt) {
                        out.push(n);
                    }
                }
            }
            raw
        },
    );
    for (class_id, disjoint_a, disjoint_b, path_to_a, path_to_b) in cls_hits {
        issues.push(TBoxIssue::error(TBoxIssueKind::UnsatisfiableClass(
            DisjointExplanation {
                class_id,
                disjoint_a,
                disjoint_b,
                path_to_a,
                path_to_b,
            },
        )));
    }
    let role_hits = find_disjoint_roots(
        closure.disjoint_role_pairs(),
        || {
            let mut bm = RoaringBitmap::new();
            for r in active_roles {
                if r.parents.len() >= 2 {
                    let _ = bm.try_push(r.id.0);
                }
            }
            bm
        },
        |id| closure.role_descendants_of(id),
        |id| id.0,
        RoleId,
        |_| None,
        |rid, cf| {
            let Some(r) = graph.role(rid) else {
                return (false, 1);
            };
            let mut checked = 0usize;
            for &p in &r.parents {
                checked = checked.saturating_add(1);
                if p != rid && cf.contains(p.0) {
                    return (false, checked);
                }
            }
            (true, checked.max(1))
        },
        |u, tgt, out| {
            let mut raw = 0usize;
            if let Some(r) = graph.role(u) {
                for &n in &r.parents {
                    raw = raw.saturating_add(1);
                    if closure
                        .role_ancestors_of(n)
                        .is_some_and(|a| a.contains(tgt.0))
                    {
                        out.push(n);
                    }
                }
            }
            raw
        },
    );
    for (role_id, disjoint_a, disjoint_b, path_to_a, path_to_b) in role_hits {
        issues.push(TBoxIssue::error(TBoxIssueKind::UnsatisfiableRole(
            RoleDisjointExplanation {
                role_id,
                disjoint_a,
                disjoint_b,
                path_to_a,
                path_to_b,
            },
        )));
    }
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
    let mut unsat: Option<HashSet<ClassId>> = None;
    for issue in issues {
        match issue.severity {
            TBoxSeverity::Error => stats.error_count += 1,
            TBoxSeverity::Warning => stats.warning_count += 1,
        }
        match &issue.kind {
            TBoxIssueKind::RedundantParentEdge { .. } => stats.redundant_edges += 1,
            TBoxIssueKind::UnsatisfiableClass(e) => {
                unsat.get_or_insert_with(HashSet::new).insert(e.class_id);
            }
            _ => {}
        }
    }
    stats.unsatisfiable_classes = unsat.map_or(0, |s| s.len());
    stats
}
