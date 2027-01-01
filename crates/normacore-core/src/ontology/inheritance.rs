//! Детерминированное наследование свойств классов T-Box с проверкой циклов (включая
//! `equivalent_to`), обнаружением diamond-конфликтов и перебалансировкой `is_primary` при удалении.

use std::collections::{BTreeMap, VecDeque};

use roaring::RoaringBitmap;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::ids::{ClassId, PropId};
use crate::ontology::graph::{IndexedStore, OntologyError, OntologyGraph};
use crate::ontology::types::{
    ClassDefinition, ClassLifecycle, ClassPropertyBinding, InheritedProperty,
};

/// Система непересекающихся множеств (DSU) с итеративным сжатием путей для `equivalent_to`.
pub(super) struct Dsu(Vec<usize>);

impl Dsu {
    /// Создаёт структуру DSU из `n` изолированных одноэлементных компонент.
    pub(super) fn new(n: usize) -> Self {
        Self((0..n).collect())
    }

    /// Возвращает представителя компоненты с итеративным сжатием пути.
    pub(super) fn find(&mut self, mut x: usize) -> usize {
        while self.0[x] != x {
            let p = self.0[x];
            self.0[x] = self.0[p];
            x = p;
        }
        x
    }

    /// Объединяет компоненты двух вершин.
    pub(super) fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0[rb] = ra;
        }
    }
}

/// Итеративная топологическая сортировка Кана (от корней к листьям).
pub(super) fn kahn_topo(parents_of: &[Vec<usize>]) -> Result<Vec<usize>, usize> {
    let n = parents_of.len();
    let (mut children, mut in_deg) = (vec![Vec::new(); n], vec![0usize; n]);
    for (u, parents) in parents_of.iter().enumerate() {
        in_deg[u] = parents.len();
        for &p in parents {
            children[p].push(u);
        }
    }
    let mut queue: VecDeque<usize> = (0..n).filter(|&u| in_deg[u] == 0).collect();
    let mut order = Vec::with_capacity(n);
    while let Some(u) = queue.pop_front() {
        order.push(u);
        for &c in &children[u] {
            in_deg[c] -= 1;
            if in_deg[c] == 0 {
                queue.push_back(c);
            }
        }
    }
    if order.len() == n {
        Ok(order)
    } else {
        Err(in_deg.iter().position(|&d| d > 0).unwrap_or(0))
    }
}

/// Строит `ancestors` в топологическом порядке для DAG без эквивалентностей.
pub(super) fn build_plain_ancestors<Id: Copy>(
    ids: &[Id],
    raw_of: fn(Id) -> u32,
    parents_of: &[Vec<usize>],
    topo: &[usize],
) -> Vec<RoaringBitmap> {
    let mut anc = vec![RoaringBitmap::new(); ids.len()];
    for &u in topo {
        let mut bm = if let Some((&first_p, rest)) = parents_of[u].split_first() {
            let mut inherited = anc[first_p].clone();
            for &p in rest {
                inherited |= &anc[p];
            }
            inherited
        } else {
            RoaringBitmap::new()
        };
        bm.insert(raw_of(ids[u]));
        anc[u] = bm;
    }
    anc
}

/// Вычисляет `ancestors` и карту групп эквивалентности для конденсированного DAG `equivalent_to`.
pub(super) fn build_equiv_ancestors(
    ids: &[ClassId],
    parents_of: &[Vec<usize>],
    dsu: &mut Dsu,
) -> Result<(Vec<RoaringBitmap>, FxHashMap<ClassId, RoaringBitmap>), OntologyError> {
    let n = ids.len();
    let (mut root_to_comp, mut comp_of, mut members) = (
        FxHashMap::default(),
        vec![0usize; n],
        Vec::<Vec<usize>>::new(),
    );
    for (u, slot) in comp_of.iter_mut().enumerate() {
        let c = *root_to_comp.entry(dsu.find(u)).or_insert_with(|| {
            members.push(Vec::new());
            members.len() - 1
        });
        *slot = c;
        members[c].push(u);
    }
    let mut comp_parents: Vec<Vec<usize>> = vec![Vec::new(); members.len()];
    for (u, ps) in parents_of.iter().enumerate() {
        let cu = comp_of[u];
        for &p in ps {
            let cp = comp_of[p];
            if cp == cu {
                return Err(OntologyError::CycleDetected(ids[u]));
            }
            comp_parents[cu].push(cp);
        }
    }
    for cp in &mut comp_parents {
        cp.sort_unstable();
        cp.dedup();
    }
    let comp_topo = kahn_topo(&comp_parents).map_err(|bad| {
        OntologyError::CycleDetected(ids[members[bad].first().copied().unwrap_or(0)])
    })?;
    let mut comp_anc = vec![RoaringBitmap::new(); members.len()];
    let mut equiv_groups: FxHashMap<ClassId, RoaringBitmap> = FxHashMap::default();
    for c in comp_topo {
        let mut bm = RoaringBitmap::new();
        for &m in &members[c] {
            bm.insert(ids[m].0);
        }
        if members[c].len() > 1 {
            for &m in &members[c] {
                equiv_groups.insert(ids[m], bm.clone());
            }
        }
        for &pc in &comp_parents[c] {
            bm |= &comp_anc[pc];
        }
        comp_anc[c] = bm;
    }
    let ancestors = (0..n)
        .map(|u| {
            let c = comp_of[u];
            if members[c].len() == 1 {
                std::mem::take(&mut comp_anc[c])
            } else {
                comp_anc[c].clone()
            }
        })
        .collect();
    Ok((ancestors, equiv_groups))
}

/// Обновляет обратный индекс `equiv_reverse` при перезаписи класса с `id`.
pub(super) fn sync_equiv_reverse(
    equiv_reverse: &mut FxHashMap<ClassId, Vec<ClassId>>,
    id: ClassId,
    old_eqs: Option<&[ClassId]>,
    new_eqs: &[ClassId],
) {
    if let Some(prev) = old_eqs {
        for &target in prev {
            if let Some(rev) = equiv_reverse.get_mut(&target) {
                rev.retain(|&src| src != id);
                if rev.is_empty() {
                    equiv_reverse.remove(&target);
                }
            }
        }
    }
    for &target in new_eqs {
        if target != id {
            let entry = equiv_reverse.entry(target).or_default();
            if !entry.contains(&id) {
                entry.push(id);
            }
        }
    }
}

/// Проверяет достижимость `target` вверх от `start` по активным `parents` и симметричным
/// `equivalent_to`. При `require_parent == true` требует хотя бы одного ребра наследования `parent`
/// (различая идемпотентное/транзитивное слияние эквивалентностей и реальный цикл DAG).
pub(super) fn reaches_upward_mode(
    graph: &OntologyGraph,
    start: ClassId,
    target: ClassId,
    require_parent: bool,
) -> bool {
    if !require_parent && start == target {
        return true;
    }
    let mut visited = FxHashSet::default();
    let mut stack = vec![(start, false)];
    visited.insert((start, false));
    while let Some((cur, used_parent)) = stack.pop() {
        let Some(cls) = graph.class(cur) else {
            continue;
        };
        if cls.is_deleted() {
            continue;
        }
        for edge in &cls.parents {
            let nxt = edge.parent;
            if graph.class(nxt).is_some_and(|c| !c.is_deleted()) {
                if nxt == target {
                    return true;
                }
                if visited.insert((nxt, true)) {
                    stack.push((nxt, true));
                }
            }
        }
        for nxt in cls
            .equivalent_to
            .iter()
            .copied()
            .chain(graph.incoming_equivalents(cur).iter().copied())
        {
            if graph.class(nxt).is_some_and(|c| !c.is_deleted()) {
                if (!require_parent || used_parent) && nxt == target {
                    return true;
                }
                if visited.insert((nxt, used_parent)) {
                    stack.push((nxt, used_parent));
                }
            }
        }
    }
    false
}

/// Детерминированно вычисляет эффективные свойства класса с защитой от циклов, учётом
/// симметричной эквивалентности `equivalent_to` и монотонным слиянием `required` (`any`).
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

    // 1. Детерминированная цепочка достижимых предков и эквивалентных классов:
    //    `self` -> `primary` -> остальные активные родители (включая возможный 2-й `is_primary`)
    //    -> активные эквивалентные соседи `equivalent_to` (по возрастанию `ClassId`).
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
                .map(|e| e.parent)
                .filter(|&p| is_active(p) && !seen.contains(&p))
                .collect();
            rest.sort_unstable();
            rest.dedup();
            for p in rest {
                push_primary_chain(graph, Some(p), &mut seen, &mut chain);
            }
            let mut equivs: Vec<ClassId> = cls
                .equivalent_to
                .iter()
                .copied()
                .chain(graph.incoming_equivalents(cid).iter().copied())
                .filter(|&eq| is_active(eq) && !seen.contains(&eq))
                .collect();
            equivs.sort_unstable();
            equivs.dedup();
            for eq in equivs {
                push_primary_chain(graph, Some(eq), &mut seen, &mut chain);
            }
        }
    }

    // 2. Детекция циклов (вкл. DSU-конденсацию `equivalent_to`), построение `anc` и `own_properties`.
    let idx_of: FxHashMap<ClassId, usize> =
        chain.iter().enumerate().map(|(i, &c)| (c, i)).collect();
    let mut parents_of: Vec<Vec<usize>> = vec![Vec::new(); chain.len()];
    let mut by_prop: BTreeMap<PropId, Vec<(ClassId, &ClassPropertyBinding)>> = BTreeMap::new();
    let mut has_equiv = false;
    for (u, &cid) in chain.iter().enumerate() {
        if let Some(cls) = graph.class(cid) {
            parents_of[u].extend(
                cls.parents
                    .iter()
                    .filter_map(|e| idx_of.get(&e.parent).copied()),
            );
            parents_of[u].sort_unstable();
            parents_of[u].dedup();
            if !has_equiv
                && cls
                    .equivalent_to
                    .iter()
                    .chain(graph.incoming_equivalents(cid).iter())
                    .any(|eq| *eq != cid && idx_of.contains_key(eq))
            {
                has_equiv = true;
            }
            for b in &cls.own_properties {
                by_prop.entry(b.prop_id).or_default().push((cid, b));
            }
        }
    }
    let topo = kahn_topo(&parents_of).map_err(|bad| OntologyError::CycleDetected(chain[bad]))?;
    let anc = if has_equiv {
        let mut dsu = Dsu::new(chain.len());
        for (u, &cid) in chain.iter().enumerate() {
            if let Some(cls) = graph.class(cid) {
                for &eq in cls
                    .equivalent_to
                    .iter()
                    .chain(graph.incoming_equivalents(cid).iter())
                {
                    if let Some(&v) = idx_of.get(&eq)
                        && u != v
                    {
                        dsu.union(u, v);
                    }
                }
            }
        }
        build_equiv_ancestors(&chain, &parents_of, &mut dsu)?.0
    } else {
        build_plain_ancestors(&chain, |id| id.0, &parents_of, &topo)
    };

    // 3. Выбор строго не-доминируемых источников, проверка diamond (вкл. `equivalent_to`)
    //    и монотонное слияние `required` по всем достижимым предкам `entries` (LSP).
    let mut result = Vec::with_capacity(by_prop.len());
    for (prop_id, entries) in by_prop {
        let min_srcs: Vec<(ClassId, &ClassPropertyBinding)> = entries
            .iter()
            .copied()
            .filter(|&(src, _)| {
                let si = idx_of.get(&src).copied();
                !entries.iter().any(|&(other, _)| {
                    other != src
                        && idx_of.get(&other).is_some_and(|&oi| {
                            anc[oi].contains(src.0) && si.is_none_or(|s| !anc[s].contains(other.0))
                        })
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
            let mut merged = binding.clone();
            merged.required = entries.iter().any(|(_, b)| b.required);
            result.push(InheritedProperty {
                binding: merged,
                source_class,
            });
        }
    }
    Ok(result)
}

/// Переназначает `is_primary`-родителей у прямых потомков `deleted_id` без построения
/// глобального множества активных классов и возвращает отсортированный список осиротевших.
pub(super) fn rebalance_after_delete(
    classes_store: &mut IndexedStore<ClassId, ClassDefinition>,
    deleted_id: ClassId,
) -> Vec<ClassId> {
    // 1. За один проход находим индексы прямых активных детей удалённого класса.
    let child_indices: Vec<usize> = classes_store
        .items
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_deleted() && c.parents.iter().any(|e| e.parent == deleted_id))
        .map(|(idx, _)| idx)
        .collect();

    // 2. Проверяем оставшихся родителей через O(1)-индекс `classes_store.get` и обновляем детей.
    let mut orphaned = Vec::new();
    for idx in child_indices {
        let (mut has_pri, mut min_p) = (false, None::<ClassId>);
        for edge in &classes_store.items[idx].parents {
            if edge.parent != deleted_id
                && classes_store
                    .get(edge.parent)
                    .is_some_and(|p| !p.is_deleted())
            {
                has_pri |= edge.is_primary;
                min_p = Some(min_p.map_or(edge.parent, |cur| cur.min(edge.parent)));
            }
        }
        let cls = &mut classes_store.items[idx];
        for edge in &mut cls.parents {
            if edge.parent == deleted_id {
                edge.is_primary = false;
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
