//! Предвычисленное замыкание `OntologyClosure` на `RoaringBitmap` для классов и ролей T-Box.

use std::collections::VecDeque;
use std::hash::Hash;

use roaring::RoaringBitmap;
use rustc_hash::FxHashMap;

use crate::ids::{ClassId, RoleId};
use crate::ontology::graph::{OntologyError, OntologyGraph};
use crate::ontology::types::OntologyScope;

/// Система непересекающихся множеств (DSU) с итеративным сжатием путей для `equivalent_to`.
struct Dsu(Vec<usize>);

impl Dsu {
    /// Возвращает представителя компоненты с итеративным сжатием пути.
    fn find(&mut self, mut x: usize) -> usize {
        while self.0[x] != x {
            let p = self.0[x];
            self.0[x] = self.0[p];
            x = p;
        }
        x
    }

    /// Объединяет компоненты двух вершин.
    fn union(&mut self, a: usize, b: usize) {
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

/// Промежуточные плотно проиндексированные таблицы одного DAG (классов или ролей):
/// отсортированные активные ID, обратный индекс, списки родителей и пары `DisjointWith`.
struct IndexedDag<Id> {
    sorted: Vec<Id>,
    id_to_idx: FxHashMap<Id, usize>,
    parents_of: Vec<Vec<usize>>,
    disjoint_pairs: Vec<(Id, Id)>,
}

impl<Id: Copy + Eq + Hash> IndexedDag<Id> {
    /// Строит `descendants` за один прямой проход по возрастанию ID (0 bitmap-мержей).
    fn descendants(
        &self,
        ancestors: &[RoaringBitmap],
        raw_of: fn(Id) -> u32,
        from_raw: fn(u32) -> Id,
    ) -> Vec<RoaringBitmap> {
        let mut out = vec![RoaringBitmap::new(); self.sorted.len()];
        for (v_idx, &v_id) in self.sorted.iter().enumerate() {
            let v_raw = raw_of(v_id);
            for a_raw in &ancestors[v_idx] {
                if let Some(&a_idx) = self.id_to_idx.get(&from_raw(a_raw)) {
                    let _ = out[a_idx].try_push(v_raw);
                }
            }
        }
        out
    }
}

/// Сортирует, индексирует активные сущности и собирает дедуплицированные рёбра и `DisjointWith`.
fn collect_dag<T, Id: Copy + Ord + Hash>(
    items: &[T],
    id_of: fn(&T) -> Option<Id>,
    mut edges_of: impl FnMut(&T, &FxHashMap<Id, usize>, &mut Vec<usize>, &mut Vec<(Id, Id)>),
) -> IndexedDag<Id> {
    let mut sorted: Vec<Id> = items.iter().filter_map(id_of).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let id_to_idx: FxHashMap<Id, usize> =
        sorted.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let (mut parents_of, mut disjoint_pairs) = (vec![Vec::new(); sorted.len()], Vec::new());
    for item in items {
        if let Some(id) = id_of(item)
            && let Some(&u) = id_to_idx.get(&id)
        {
            edges_of(item, &id_to_idx, &mut parents_of[u], &mut disjoint_pairs);
        }
    }
    for ps in &mut parents_of {
        ps.sort_unstable();
        ps.dedup();
    }
    disjoint_pairs.sort_unstable();
    disjoint_pairs.dedup();
    IndexedDag {
        sorted,
        id_to_idx,
        parents_of,
        disjoint_pairs,
    }
}

/// Добавляет нормализованные пары `(min, max)` для присутствующих в `map` элементов `disjoint`.
fn push_disjoint<Id: Copy + Ord + Hash>(
    id: Id,
    disjoint: &[Id],
    map: &FxHashMap<Id, usize>,
    out: &mut Vec<(Id, Id)>,
) {
    for &o in disjoint {
        if map.contains_key(&o) {
            out.push((id.min(o), id.max(o)));
        }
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
        let mut bm = RoaringBitmap::new();
        bm.insert(raw_of(ids[u]));
        for &p in &parents_of[u] {
            bm |= &anc[p];
        }
        anc[u] = bm;
    }
    anc
}

/// Предвычисленное транзитивное замыкание DAG классов и ролей T-Box на `RoaringBitmap`.
///
/// Использует плотную индексацию `ClassId/RoleId -> usize`, защищённую от разреженных ID при
/// импорте, хранит битмапы предков/потомков и пары `DisjointWith`, гарантируя `is_subclass_of` за $O(1)$.
#[derive(Debug, Clone)]
pub struct OntologyClosure {
    class_id_to_idx: FxHashMap<ClassId, usize>,
    idx_to_class_id: Vec<ClassId>,
    ancestors: Vec<RoaringBitmap>,
    descendants: Vec<RoaringBitmap>,
    role_id_to_idx: FxHashMap<RoleId, usize>,
    idx_to_role_id: Vec<RoleId>,
    role_ancestors: Vec<RoaringBitmap>,
    role_descendants: Vec<RoaringBitmap>,
    disjoint_pairs: Vec<(ClassId, ClassId)>,
    role_disjoint_pairs: Vec<(RoleId, RoleId)>,
}

impl OntologyClosure {
    /// Строит рефлексивное транзитивное замыкание по активным (не-`Deleted`) классам и ролям.
    ///
    /// Учитывает симметричную эквивалентность `equivalent_to` и возвращает
    /// `OntologyError::CycleDetected` при обнаружении цикла наследования или эквивалентности.
    pub fn build_from_graph(graph: &OntologyGraph) -> Result<Self, OntologyError> {
        let cls_dag = collect_dag(
            graph.classes(),
            |c| (!c.is_deleted()).then_some(c.id),
            |d, map, ps, ds| {
                ps.extend(d.parents.iter().filter_map(|e| map.get(&e.parent).copied()));
                push_disjoint(d.id, &d.disjoint_with, map, ds);
            },
        );
        let mut dsu = Dsu((0..cls_dag.sorted.len()).collect());
        let mut has_equiv = false;
        for (u, &cid) in cls_dag.sorted.iter().enumerate() {
            let Some(d) = graph.class(cid) else { continue };
            for &eq in &d.equivalent_to {
                if let Some(&v) = cls_dag.id_to_idx.get(&eq)
                    && u != v
                {
                    dsu.union(u, v);
                    has_equiv = true;
                }
            }
        }
        let topo = kahn_topo(&cls_dag.parents_of)
            .map_err(|bad| OntologyError::CycleDetected(cls_dag.sorted[bad]))?;
        let ancestors = if has_equiv {
            build_equiv_ancestors(&cls_dag.sorted, &cls_dag.parents_of, &mut dsu)?
        } else {
            build_plain_ancestors(&cls_dag.sorted, |id| id.0, &cls_dag.parents_of, &topo)
        };
        let descendants = cls_dag.descendants(&ancestors, |id| id.0, ClassId);

        let role_dag = collect_dag(
            graph.roles(),
            |r| (!r.is_deleted()).then_some(r.id),
            |d, map, ps, ds| {
                ps.extend(d.parents.iter().filter_map(|p| map.get(p).copied()));
                push_disjoint(d.id, &d.disjoint_with, map, ds);
            },
        );
        let r_topo = kahn_topo(&role_dag.parents_of)
            .map_err(|bad| OntologyError::CycleDetected(ClassId(role_dag.sorted[bad].0)))?;
        let role_ancestors =
            build_plain_ancestors(&role_dag.sorted, |id| id.0, &role_dag.parents_of, &r_topo);
        let role_descendants = role_dag.descendants(&role_ancestors, |id| id.0, RoleId);

        Ok(Self {
            class_id_to_idx: cls_dag.id_to_idx,
            idx_to_class_id: cls_dag.sorted,
            ancestors,
            descendants,
            role_id_to_idx: role_dag.id_to_idx,
            idx_to_role_id: role_dag.sorted,
            role_ancestors,
            role_descendants,
            disjoint_pairs: cls_dag.disjoint_pairs,
            role_disjoint_pairs: role_dag.disjoint_pairs,
        })
    }

    /// Проверяет за $O(1)$, является ли `sub` подклассом (или равным/эквивалентным) `sup`.
    #[must_use]
    pub fn is_subclass_of(&self, sub: ClassId, sup: ClassId) -> bool {
        self.ancestors_of(sub).is_some_and(|bm| bm.contains(sup.0))
    }

    /// Возвращает рефлексивное множество всех предков класса.
    #[must_use]
    pub fn ancestors_of(&self, class_id: ClassId) -> Option<&RoaringBitmap> {
        self.ancestors.get(*self.class_id_to_idx.get(&class_id)?)
    }

    /// Возвращает рефлексивное множество всех потомков класса.
    #[must_use]
    pub fn descendants_of(&self, class_id: ClassId) -> Option<&RoaringBitmap> {
        self.descendants.get(*self.class_id_to_idx.get(&class_id)?)
    }

    /// Возвращает рефлексивное множество всех родительских ролей указанной роли.
    #[must_use]
    pub fn role_ancestors_of(&self, role_id: RoleId) -> Option<&RoaringBitmap> {
        self.role_ancestors.get(*self.role_id_to_idx.get(&role_id)?)
    }

    /// Возвращает рефлексивное множество всех подролей указанной роли.
    #[must_use]
    pub fn role_descendants_of(&self, role_id: RoleId) -> Option<&RoaringBitmap> {
        self.role_descendants
            .get(*self.role_id_to_idx.get(&role_id)?)
    }

    /// Возвращает отсортированный срез активных `ClassId` в замыкании.
    #[must_use]
    pub fn active_class_ids(&self) -> &[ClassId] {
        &self.idx_to_class_id
    }

    /// Возвращает отсортированный срез активных `RoleId` в замыкании.
    #[must_use]
    pub fn active_role_ids(&self) -> &[RoleId] {
        &self.idx_to_role_id
    }

    /// Возвращает нормализованный список объявленных пар `DisjointWith` для активных классов.
    #[must_use]
    pub fn disjoint_class_pairs(&self) -> &[(ClassId, ClassId)] {
        &self.disjoint_pairs
    }

    /// Возвращает нормализованный список объявленных пар `DisjointWith` для активных ролей.
    #[must_use]
    pub fn disjoint_role_pairs(&self) -> &[(RoleId, RoleId)] {
        &self.role_disjoint_pairs
    }

    /// Разворачивает область `OntologyScope` в битмап покрываемых активных `ClassId`.
    #[must_use]
    pub fn resolve_scope(&self, scope: &OntologyScope) -> RoaringBitmap {
        let expand = |ids: &[ClassId]| -> RoaringBitmap {
            let mut bm = RoaringBitmap::new();
            for &cid in ids {
                if scope.include_subclasses {
                    if let Some(d) = self.descendants_of(cid) {
                        bm |= d;
                    }
                } else if self.class_id_to_idx.contains_key(&cid) {
                    bm.insert(cid.0);
                }
            }
            bm
        };
        let mut result = expand(&scope.include_classes);
        if !scope.exclude_classes.is_empty() {
            result -= expand(&scope.exclude_classes);
        }
        result
    }

    /// Проверяет, непересекаются ли классы `a` и `b` с учётом наследования `DisjointWith`.
    #[must_use]
    pub fn are_classes_disjoint(&self, a: ClassId, b: ClassId) -> bool {
        let (Some(aa), Some(ab)) = (self.ancestors_of(a), self.ancestors_of(b)) else {
            return false;
        };
        self.disjoint_pairs.iter().any(|&(d1, d2)| {
            (aa.contains(d1.0) && ab.contains(d2.0)) || (aa.contains(d2.0) && ab.contains(d1.0))
        })
    }

    /// Проверяет, несовместимы ли роли `a` и `b` с учётом иерархии ролей и `DisjointWith`.
    #[must_use]
    pub fn are_roles_disjoint(&self, a: RoleId, b: RoleId) -> bool {
        let (Some(aa), Some(ab)) = (self.role_ancestors_of(a), self.role_ancestors_of(b)) else {
            return false;
        };
        self.role_disjoint_pairs.iter().any(|&(d1, d2)| {
            (aa.contains(d1.0) && ab.contains(d2.0)) || (aa.contains(d2.0) && ab.contains(d1.0))
        })
    }

    /// Проверяет, может ли объект одновременно попасть в обе области `left` и `right`.
    #[must_use]
    pub fn scopes_intersect(&self, left: &OntologyScope, right: &OntologyScope) -> bool {
        if self
            .resolve_scope(left)
            .is_disjoint(&self.resolve_scope(right))
        {
            return false;
        }
        let mut req_anc = RoaringBitmap::new();
        for &role in left.required_roles.iter().chain(&right.required_roles) {
            let Some(anc) = self.role_ancestors_of(role) else {
                return false;
            };
            req_anc |= anc;
        }
        let excl_hit = left
            .excluded_roles
            .iter()
            .chain(&right.excluded_roles)
            .any(|ex| req_anc.contains(ex.0));
        !excl_hit
            && !self
                .role_disjoint_pairs
                .iter()
                .any(|&(d1, d2)| req_anc.contains(d1.0) && req_anc.contains(d2.0))
    }
}

/// Вычисляет `ancestors` для конденсированного DAG компонент эквивалентности `equivalent_to`.
fn build_equiv_ancestors(
    ids: &[ClassId],
    parents_of: &[Vec<usize>],
    dsu: &mut Dsu,
) -> Result<Vec<RoaringBitmap>, OntologyError> {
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
        comp_parents[cu].extend(ps.iter().map(|&p| comp_of[p]).filter(|&cp| cp != cu));
    }
    for cp in &mut comp_parents {
        cp.sort_unstable();
        cp.dedup();
    }
    let comp_topo = kahn_topo(&comp_parents).map_err(|bad| {
        OntologyError::CycleDetected(ids[members[bad].first().copied().unwrap_or(0)])
    })?;
    let mut comp_anc = vec![RoaringBitmap::new(); members.len()];
    for c in comp_topo {
        let mut bm = RoaringBitmap::new();
        for &m in &members[c] {
            let _ = bm.try_push(ids[m].0);
        }
        for &pc in &comp_parents[c] {
            bm |= &comp_anc[pc];
        }
        comp_anc[c] = bm;
    }
    Ok((0..n).map(|u| comp_anc[comp_of[u]].clone()).collect())
}
