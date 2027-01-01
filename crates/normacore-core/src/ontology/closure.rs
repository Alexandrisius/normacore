//! Предвычисленное замыкание `OntologyClosure` на `RoaringBitmap` для классов и ролей T-Box.

use std::collections::HashMap;
use std::hash::Hash;

use roaring::RoaringBitmap;

use crate::ids::{ClassId, RoleId};
use crate::ontology::graph::{OntologyError, OntologyGraph};
use crate::ontology::inheritance::{Dsu, build_equiv_ancestors, build_plain_ancestors, kahn_topo};
use crate::ontology::types::OntologyScope;

/// Промежуточные плотно проиндексированные таблицы одного DAG (классов или ролей).
struct IndexedDag<Id> {
    sorted: Vec<Id>,
    id_to_idx: HashMap<Id, usize>,
    parents_of: Vec<Vec<usize>>,
    disjoint_pairs: Vec<(Id, Id)>,
}

impl<Id: Copy + Eq + Hash> IndexedDag<Id> {
    /// Строит `descendants` за один прямой проход по возрастанию ID (0 bitmap-мержей).
    /// При плотных последовательных ID `0..n` использует прямую индексацию без `HashMap::get`.
    fn descendants(
        &self,
        ancestors: &[RoaringBitmap],
        raw_of: fn(Id) -> u32,
        from_raw: fn(u32) -> Id,
    ) -> Vec<RoaringBitmap> {
        let mut out = vec![RoaringBitmap::new(); self.sorted.len()];
        let is_dense = self.sorted.last().is_some_and(|&last| {
            u32::try_from(self.sorted.len() - 1).is_ok_and(|max_raw| raw_of(last) == max_raw)
        });
        if is_dense {
            for (v_idx, &v_id) in self.sorted.iter().enumerate() {
                let v_raw = raw_of(v_id);
                for a_raw in &ancestors[v_idx] {
                    if let Some(slot) = usize::try_from(a_raw).ok().and_then(|i| out.get_mut(i)) {
                        let _ = slot.try_push(v_raw);
                    }
                }
            }
        } else {
            for (v_idx, &v_id) in self.sorted.iter().enumerate() {
                let v_raw = raw_of(v_id);
                for a_raw in &ancestors[v_idx] {
                    if let Some(&a_idx) = self.id_to_idx.get(&from_raw(a_raw)) {
                        let _ = out[a_idx].try_push(v_raw);
                    }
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
    mut edges_of: impl FnMut(&T, &HashMap<Id, usize>, &mut Vec<usize>, &mut Vec<(Id, Id)>),
) -> IndexedDag<Id> {
    let mut sorted: Vec<Id> = items.iter().filter_map(id_of).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let id_to_idx: HashMap<Id, usize> = sorted.iter().enumerate().map(|(i, &id)| (id, i)).collect();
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
    map: &HashMap<Id, usize>,
    out: &mut Vec<(Id, Id)>,
) {
    for &o in disjoint {
        if map.contains_key(&o) {
            out.push((id.min(o), id.max(o)));
        }
    }
}

/// Строит симметричный индекс несовместимости `id -> RoaringBitmap` для $O(|anc|)$-проверок.
fn build_disjoint_index<Id: Copy>(
    pairs: &[(Id, Id)],
    raw_of: fn(Id) -> u32,
) -> HashMap<u32, RoaringBitmap> {
    let mut index: HashMap<u32, RoaringBitmap> = HashMap::new();
    for &(a, b) in pairs {
        let (ra, rb) = (raw_of(a), raw_of(b));
        index.entry(ra).or_default().insert(rb);
        index.entry(rb).or_default().insert(ra);
    }
    index
}

/// Проверяет непересекаемость двух битмапов предков `aa` и `ab` по симметричному индексу.
fn ancestors_disjoint(
    aa: &RoaringBitmap,
    ab: &RoaringBitmap,
    targets: &HashMap<u32, RoaringBitmap>,
) -> bool {
    if targets.is_empty() {
        return false;
    }
    let (lo, hi) = if aa.len() <= ab.len() {
        (aa, ab)
    } else {
        (ab, aa)
    };
    lo.iter()
        .any(|id| targets.get(&id).is_some_and(|t| !t.is_disjoint(hi)))
}

/// Предвычисленное транзитивное замыкание DAG классов и ролей T-Box на `RoaringBitmap`.
///
/// Использует плотную индексацию `ClassId`/`RoleId -> usize`, битмапы предков/потомков,
/// карту групп эквивалентности `equivalent_to` и индексы `DisjointWith` для проверок за $O(1)$/$O(|anc|)$.
#[derive(Debug, Clone)]
pub struct OntologyClosure {
    class_id_to_idx: HashMap<ClassId, usize>,
    idx_to_class_id: Vec<ClassId>,
    ancestors: Vec<RoaringBitmap>,
    descendants: Vec<RoaringBitmap>,
    equiv_groups: HashMap<ClassId, RoaringBitmap>,
    role_id_to_idx: HashMap<RoleId, usize>,
    idx_to_role_id: Vec<RoleId>,
    role_ancestors: Vec<RoaringBitmap>,
    role_descendants: Vec<RoaringBitmap>,
    role_disjoint_forbidden: Vec<RoaringBitmap>,
    disjoint_pairs: Vec<(ClassId, ClassId)>,
    role_disjoint_pairs: Vec<(RoleId, RoleId)>,
    disjoint_class_targets: HashMap<u32, RoaringBitmap>,
    disjoint_role_targets: HashMap<u32, RoaringBitmap>,
}

impl OntologyClosure {
    /// Строит рефлексивное транзитивное замыкание по активным (не-`Deleted`) классам и ролям.
    ///
    /// Учитывает симметричную эквивалентность `equivalent_to`, возвращает
    /// `OntologyError::CycleDetected` при цикле классов и `OntologyError::RoleCycleDetected` при цикле ролей.
    pub fn build_from_graph(graph: &OntologyGraph) -> Result<Self, OntologyError> {
        let mut has_equiv = false;
        let cls_dag = collect_dag(
            graph.classes(),
            |c| (!c.is_deleted()).then_some(c.id),
            |d, map, ps, ds| {
                ps.extend(d.parents.iter().filter_map(|e| map.get(&e.parent).copied()));
                push_disjoint(d.id, &d.disjoint_with, map, ds);
                if !has_equiv
                    && d.equivalent_to
                        .iter()
                        .any(|&eq| eq != d.id && map.contains_key(&eq))
                {
                    has_equiv = true;
                }
            },
        );
        let (ancestors, equiv_groups) = if has_equiv {
            let mut dsu = Dsu::new(cls_dag.sorted.len());
            for d in graph.classes() {
                if d.is_deleted() || d.equivalent_to.is_empty() {
                    continue;
                }
                let Some(&u) = cls_dag.id_to_idx.get(&d.id) else {
                    continue;
                };
                for &eq in &d.equivalent_to {
                    if let Some(&v) = cls_dag.id_to_idx.get(&eq)
                        && u != v
                    {
                        dsu.union(u, v);
                    }
                }
            }
            build_equiv_ancestors(&cls_dag.sorted, &cls_dag.parents_of, &mut dsu)?
        } else {
            let topo = kahn_topo(&cls_dag.parents_of)
                .map_err(|bad| OntologyError::CycleDetected(cls_dag.sorted[bad]))?;
            (
                build_plain_ancestors(&cls_dag.sorted, |id| id.0, &cls_dag.parents_of, &topo),
                HashMap::new(),
            )
        };
        let descendants = cls_dag.descendants(&ancestors, |id| id.0, ClassId);
        let disjoint_class_targets = build_disjoint_index(&cls_dag.disjoint_pairs, |id| id.0);

        let role_dag = collect_dag(
            graph.roles(),
            |r| (!r.is_deleted()).then_some(r.id),
            |d, map, ps, ds| {
                ps.extend(d.parents.iter().filter_map(|p| map.get(p).copied()));
                push_disjoint(d.id, &d.disjoint_with, map, ds);
            },
        );
        let r_topo = kahn_topo(&role_dag.parents_of)
            .map_err(|bad| OntologyError::RoleCycleDetected(role_dag.sorted[bad]))?;
        let role_ancestors =
            build_plain_ancestors(&role_dag.sorted, |id| id.0, &role_dag.parents_of, &r_topo);
        let role_descendants = role_dag.descendants(&role_ancestors, |id| id.0, RoleId);
        let disjoint_role_targets = build_disjoint_index(&role_dag.disjoint_pairs, |id| id.0);
        // Предвычисляем запрещённые `DisjointWith`-роли сверху вниз по ролям за $O(R + E_R)$
        // для zero-unpacking проверок области применимости.
        let mut role_disjoint_forbidden = vec![RoaringBitmap::new(); role_dag.sorted.len()];
        if !disjoint_role_targets.is_empty() {
            for &u in &r_topo {
                let mut forb = disjoint_role_targets
                    .get(&role_dag.sorted[u].0)
                    .cloned()
                    .unwrap_or_default();
                for &p in &role_dag.parents_of[u] {
                    forb |= &role_disjoint_forbidden[p];
                }
                role_disjoint_forbidden[u] = forb;
            }
        }

        Ok(Self {
            class_id_to_idx: cls_dag.id_to_idx,
            idx_to_class_id: cls_dag.sorted,
            ancestors,
            descendants,
            equiv_groups,
            role_id_to_idx: role_dag.id_to_idx,
            idx_to_role_id: role_dag.sorted,
            role_ancestors,
            role_descendants,
            role_disjoint_forbidden,
            disjoint_pairs: cls_dag.disjoint_pairs,
            role_disjoint_pairs: role_dag.disjoint_pairs,
            disjoint_class_targets,
            disjoint_role_targets,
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

    /// Возвращает битмап класса эквивалентности `equivalent_to`, если класс входит в группу (> 1).
    #[must_use]
    pub(crate) fn equiv_group_of(&self, class_id: ClassId) -> Option<&RoaringBitmap> {
        self.equiv_groups.get(&class_id)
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

    /// Проверяет без аллокаций `RoaringBitmap`, попадает ли класс `class_id` в область `scope`.
    ///
    /// Учитывает `include_classes`, `exclude_classes`, флаг `include_subclasses` и классы
    /// эквивалентности `equivalent_to` (ролевые фильтры `scope` проверяются отдельно).
    #[must_use]
    pub fn scope_matches_class(&self, scope: &OntologyScope, class_id: ClassId) -> bool {
        let Some(anc) = self.ancestors_of(class_id) else {
            return false;
        };
        let matches_one = |target: ClassId| -> bool {
            if scope.include_subclasses {
                anc.contains(target.0)
            } else if let Some(eq) = self.equiv_groups.get(&target) {
                eq.contains(class_id.0)
            } else {
                class_id == target
            }
        };
        scope.include_classes.iter().copied().any(matches_one)
            && !scope.exclude_classes.iter().copied().any(matches_one)
    }

    /// Разворачивает область `OntologyScope` в битмап покрываемых активных `ClassId`.
    ///
    /// При `include_subclasses == false` включает весь класс эквивалентности каждого `cid`.
    #[must_use]
    pub fn resolve_scope(&self, scope: &OntologyScope) -> RoaringBitmap {
        let expand = |ids: &[ClassId]| -> RoaringBitmap {
            let mut bm = RoaringBitmap::new();
            for &cid in ids {
                if scope.include_subclasses {
                    if let Some(d) = self.descendants_of(cid) {
                        bm |= d;
                    }
                } else if let Some(eq) = self.equiv_groups.get(&cid) {
                    bm |= eq;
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

    /// Проверяет за $O(|anc|)$, непересекаются ли классы `a` и `b` с учётом `DisjointWith`.
    #[must_use]
    pub fn are_classes_disjoint(&self, a: ClassId, b: ClassId) -> bool {
        let (Some(aa), Some(ab)) = (self.ancestors_of(a), self.ancestors_of(b)) else {
            return false;
        };
        ancestors_disjoint(aa, ab, &self.disjoint_class_targets)
    }

    /// Проверяет за $O(|anc|)$, несовместимы ли роли `a` и `b` с учётом иерархии и `DisjointWith`.
    #[must_use]
    pub fn are_roles_disjoint(&self, a: RoleId, b: RoleId) -> bool {
        let (Some(aa), Some(ab)) = (self.role_ancestors_of(a), self.role_ancestors_of(b)) else {
            return false;
        };
        ancestors_disjoint(aa, ab, &self.disjoint_role_targets)
    }

    /// Возвращает предвычисленный битмап ролей, несовместимых по `DisjointWith` с `id` (и предками).
    #[must_use]
    pub fn role_disjoint_forbidden_of(&self, id: RoleId) -> Option<&RoaringBitmap> {
        self.role_id_to_idx
            .get(&id)
            .and_then(|&idx| self.role_disjoint_forbidden.get(idx))
    }

    /// Проверяет без распаковки `RoaringBitmap`, совместимы ли наборы `required` и `excluded` ролей
    /// (учитывая иерархию и предвычисленные `role_disjoint_forbidden`).
    #[must_use]
    pub(crate) fn are_required_roles_feasible<'a>(
        &self,
        required: impl Iterator<Item = &'a RoleId>,
        excluded: impl Iterator<Item = &'a RoleId>,
    ) -> bool {
        let mut req_iter = required.copied();
        let Some(first) = req_iter.next() else {
            return true;
        };
        let Some(&first_idx) = self.role_id_to_idx.get(&first) else {
            return false;
        };
        let Some(second) = req_iter.next() else {
            // Zero-alloc fast-path для 1 обязательной роли.
            let anc = &self.role_ancestors[first_idx];
            let forb = &self.role_disjoint_forbidden[first_idx];
            return !excluded.into_iter().any(|r| anc.contains(r.0)) && anc.is_disjoint(forb);
        };
        let mut req_anc = self.role_ancestors[first_idx].clone();
        let mut req_forb = self.role_disjoint_forbidden[first_idx].clone();
        for role in std::iter::once(second).chain(req_iter) {
            let Some(&idx) = self.role_id_to_idx.get(&role) else {
                return false;
            };
            req_anc |= &self.role_ancestors[idx];
            req_forb |= &self.role_disjoint_forbidden[idx];
        }
        !excluded.into_iter().any(|r| req_anc.contains(r.0)) && req_anc.is_disjoint(&req_forb)
    }

    /// Проверяет, может ли объект одновременно попасть в обе области `left` и `right`.
    #[must_use]
    pub fn scopes_intersect(&self, left: &OntologyScope, right: &OntologyScope) -> bool {
        let classes_hit = if left.exclude_classes.is_empty()
            && right.exclude_classes.is_empty()
            && left.include_classes.len() == 1
            && right.include_classes.len() == 1
            && left.include_subclasses
            && right.include_subclasses
        {
            self.descendants_of(left.include_classes[0])
                .zip(self.descendants_of(right.include_classes[0]))
                .is_some_and(|(l, r)| !l.is_disjoint(r))
        } else {
            !self
                .resolve_scope(left)
                .is_disjoint(&self.resolve_scope(right))
        };
        if !classes_hit {
            return false;
        }
        self.are_required_roles_feasible(
            left.required_roles.iter().chain(&right.required_roles),
            left.excluded_roles.iter().chain(&right.excluded_roles),
        )
    }
}
