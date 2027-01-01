//! Детерминированное наследование свойств классов T-Box с проверкой циклов,
//! обнаружением ромбовидных конфликтов (diamond) и перебалансировкой `is_primary` при удалении.

use std::collections::BTreeMap;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::ids::{ClassId, PropId};
use crate::ontology::closure::{build_plain_ancestors, kahn_topo};
use crate::ontology::graph::{OntologyError, OntologyGraph};
use crate::ontology::types::{
    ClassDefinition, ClassLifecycle, ClassPropertyBinding, InheritedProperty,
};

/// Детерминированно вычисляет эффективные свойства класса с защитой от циклов и diamond.
pub(crate) fn compute_effective_properties(
    graph: &OntologyGraph,
    class_id: ClassId,
) -> Result<Vec<InheritedProperty>, OntologyError> {
    if graph
        .class(class_id)
        .ok_or(OntologyError::UnknownClass(class_id))?
        .is_deleted()
    {
        return Ok(Vec::new());
    }
    let is_active = |id: ClassId| graph.class(id).is_some_and(|c| !c.is_deleted());

    // 1. Детерминированная цепочка достижимых предков: `self` -> `primary` -> остальные по ID.
    let (mut chain, mut seen) = (Vec::new(), FxHashSet::default());
    push_primary_chain(graph, Some(class_id), &mut seen, &mut chain);
    let mut cursor = 0;
    while cursor < chain.len() {
        let cid = chain[cursor];
        cursor += 1;
        if let Some(cls) = graph.class(cid) {
            let mut rest: Vec<ClassId> = cls
                .parents
                .iter()
                .filter(|e| !e.is_primary)
                .map(|e| e.parent)
                .filter(|&p| is_active(p))
                .collect();
            rest.sort_unstable();
            rest.dedup();
            for p in rest {
                push_primary_chain(graph, Some(p), &mut seen, &mut chain);
            }
        }
    }

    // 2. Детекция циклов, построение `ancestors` и сбор `own_properties` за один проход.
    let idx_of: FxHashMap<ClassId, usize> =
        chain.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    let mut parents_of: Vec<Vec<usize>> = vec![Vec::new(); chain.len()];
    let mut by_prop: BTreeMap<PropId, Vec<(ClassId, &ClassPropertyBinding)>> = BTreeMap::new();
    for (u, &cid) in chain.iter().enumerate() {
        if let Some(cls) = graph.class(cid) {
            parents_of[u].extend(
                cls.parents
                    .iter()
                    .filter_map(|e| idx_of.get(&e.parent).copied()),
            );
            parents_of[u].sort_unstable();
            parents_of[u].dedup();
            for b in &cls.own_properties {
                by_prop.entry(b.prop_id).or_default().push((cid, b));
            }
        }
    }
    let topo = kahn_topo(&parents_of).map_err(|bad| OntologyError::CycleDetected(chain[bad]))?;
    let anc = build_plain_ancestors(&chain, |id| id.0, &parents_of, &topo);

    // 3. Выбор не-доминируемых источников привязки и проверка ромбовидных конфликтов.
    let mut result = Vec::with_capacity(by_prop.len());
    for (prop_id, entries) in by_prop {
        if let Some(&(src, bind)) = entries.first()
            && src == class_id
        {
            result.push(InheritedProperty {
                binding: bind.clone(),
                source_class: src,
            });
            continue;
        }
        let min_srcs: Vec<(ClassId, &ClassPropertyBinding)> = entries
            .iter()
            .copied()
            .filter(|&(src, _)| {
                !entries.iter().any(|&(other, _)| {
                    other != src
                        && idx_of
                            .get(&other)
                            .is_some_and(|&oi| anc[oi].contains(src.0))
                })
            })
            .collect();
        for (i, &(ls, lb)) in min_srcs.iter().enumerate() {
            for &(rs, rb) in &min_srcs[(i + 1)..] {
                if lb.default_value != rb.default_value
                    || lb.override_type_constraint != rb.override_type_constraint
                {
                    return Err(OntologyError::DiamondPropertyConflict {
                        class_id,
                        prop_id,
                        left_source: ls,
                        right_source: rs,
                    });
                }
            }
        }
        if let Some(&(source_class, binding)) = min_srcs.first() {
            result.push(InheritedProperty {
                binding: binding.clone(),
                source_class,
            });
        }
    }
    Ok(result)
}

/// Переназначает `is_primary`-родителей у потомков удалённого класса и возвращает осиротевших.
pub(super) fn rebalance_after_delete(
    classes: &mut [ClassDefinition],
    deleted_id: ClassId,
) -> Vec<ClassId> {
    let active: FxHashSet<ClassId> = classes
        .iter()
        .filter(|c| !c.is_deleted())
        .map(|c| c.id)
        .collect();
    let mut orphaned = Vec::new();
    for cls in classes {
        if cls.is_deleted() || !cls.parents.iter().any(|e| e.parent == deleted_id) {
            continue;
        }
        let (mut has_pri, mut min_p) = (false, None::<ClassId>);
        for edge in &mut cls.parents {
            if edge.parent == deleted_id {
                edge.is_primary = false;
            } else if active.contains(&edge.parent) {
                has_pri |= edge.is_primary;
                min_p = Some(min_p.map_or(edge.parent, |cur| cur.min(edge.parent)));
            }
        }
        if let Some(p) = min_p {
            if !has_pri && let Some(e) = cls.parents.iter_mut().find(|e| e.parent == p) {
                e.is_primary = true;
            }
        } else {
            cls.lifecycle = ClassLifecycle::Orphan;
            orphaned.push(cls.id);
        }
    }
    orphaned.sort_unstable();
    orphaned
}

/// Проходит вверх по активной цепочке `is_primary`-родителей, добавляя непосещённые классы в `chain`.
fn push_primary_chain(
    graph: &OntologyGraph,
    mut node: Option<ClassId>,
    seen: &mut FxHashSet<ClassId>,
    chain: &mut Vec<ClassId>,
) {
    while let Some(cid) = node {
        if !seen.insert(cid) {
            break;
        }
        chain.push(cid);
        node = graph.class(cid).and_then(|c| {
            c.parents
                .iter()
                .find(|e| e.is_primary && graph.class(e.parent).is_some_and(|p| !p.is_deleted()))
                .map(|e| e.parent)
        });
    }
}
