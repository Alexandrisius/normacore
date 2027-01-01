//! Итеративный `Tarjan SCC` на `CSR`-графе, конденсация `equivalent_to` и проверка циклов
//! иерархий классов и нормативных ролей для `TBoxValidator`.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::ids::{ClassId, RoleId};
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{ClassDefinition, RoleDefinition};

/// Сжатое представление ориентированного графа (`CSR`) из двух плоских векторов.
pub(super) struct CsrGraph {
    /// Смещения начала списка смежности каждой вершины (`len == n + 1`).
    offsets: Vec<usize>,
    /// Плоский массив целевых вершин всех исходящих рёбер.
    edges: Vec<usize>,
}

impl CsrGraph {
    /// Строит `CSR`-граф из числа вершин `n` и генератора исходящих рёбер.
    pub(super) fn build(n: usize, mut fill: impl FnMut(usize, &mut Vec<usize>)) -> Self {
        let (mut offsets, mut edges) = (
            Vec::with_capacity(n + 1),
            Vec::with_capacity(n.saturating_mul(2)),
        );
        offsets.push(0);
        for u in 0..n {
            fill(u, &mut edges);
            offsets.push(edges.len());
        }
        Self { offsets, edges }
    }
}

/// Проверяет циклы строгого наследования классов, конденсацию `equivalent_to` и циклы ролей.
///
/// Возвращает `true`, если обнаружен хотя бы один цикл (замыкание `OntologyClosure` строить нельзя).
pub(super) fn check_hierarchy_cycles(
    cls: &[&ClassDefinition],
    c_idx: &FxHashMap<ClassId, usize>,
    roles: &[&RoleDefinition],
    r_idx: &FxHashMap<RoleId, usize>,
    issues: &mut Vec<TBoxIssue>,
) -> bool {
    use TBoxIssueKind as K;
    let cls_csr = CsrGraph::build(cls.len(), |u, e| {
        e.extend(
            cls[u]
                .parents
                .iter()
                .filter_map(|p| c_idx.get(&p.parent).copied()),
        );
    });
    let has_c = emit_cycles(&cls_csr, |i| cls[i].id, K::InheritanceCycle, issues);
    let has_eq = check_equiv_cycles(cls, c_idx, &cls_csr, issues);
    let role_csr = CsrGraph::build(roles.len(), |u, e| {
        e.extend(
            roles[u]
                .parents
                .iter()
                .filter_map(|p| r_idx.get(p).copied()),
        );
    });
    let has_r = emit_cycles(&role_csr, |i| roles[i].id, K::RoleCycle, issues);
    has_c || has_eq || has_r
}

/// Запускает `Tarjan SCC` на `CSR` и добавляет найденные циклические компоненты в `issues`.
fn emit_cycles<Id: Ord>(
    csr: &CsrGraph,
    id_at: impl Fn(usize) -> Id,
    wrap: fn(Vec<Id>) -> TBoxIssueKind,
    issues: &mut Vec<TBoxIssue>,
) -> bool {
    let sccs = tarjan_scc(csr);
    let found = !sccs.is_empty();
    for scc in sccs {
        let mut cycle: Vec<Id> = scc.into_iter().map(&id_at).collect();
        cycle.sort_unstable();
        issues.push(TBoxIssue::error(wrap(cycle)));
    }
    found
}

/// Итеративный `Tarjan SCC` на `CSR` (0 рекурсии, 0 аллокаций на валидных DAG).
pub(super) fn tarjan_scc(csr: &CsrGraph) -> Vec<Vec<usize>> {
    let n = csr.offsets.len().saturating_sub(1);
    if n == 0 {
        return Vec::new();
    }
    // Состояние обхода Тарьяна: номер входа, минимально достижимый индекс и флаг стека.
    let (mut idx, mut low, mut on) = (vec![u32::MAX; n], vec![0u32; n], vec![false; n]);
    // Стек активных вершин SCC и явный стек кадров обхода `(вершина, позиция ребра)`.
    let (mut t_stk, mut c_stk) = (
        Vec::with_capacity(n.min(4096)),
        Vec::with_capacity(n.min(4096)),
    );
    let (mut next_i, mut cycles) = (0u32, Vec::new());

    for start in 0..n {
        if idx[start] != u32::MAX {
            continue;
        }
        // `usize::MAX` сигнализирует первый вход в вершину без дублирования инициализации.
        c_stk.push((start, usize::MAX));
        while let Some(&mut (u, ref mut pos)) = c_stk.last_mut() {
            if *pos == usize::MAX {
                idx[u] = next_i;
                low[u] = next_i;
                next_i = next_i.saturating_add(1);
                t_stk.push(u);
                on[u] = true;
                *pos = csr.offsets[u];
            }
            if *pos < csr.offsets[u + 1] {
                let v = csr.edges[*pos];
                *pos += 1;
                if idx[v] == u32::MAX {
                    c_stk.push((v, usize::MAX));
                } else if on[v] {
                    low[u] = low[u].min(idx[v]);
                }
            } else {
                c_stk.pop();
                if low[u] == idx[u] {
                    // Быстрый путь: SCC из 1 узла без петли `u -> u` не аллоцирует `Vec`.
                    if t_stk.last() == Some(&u) {
                        t_stk.pop();
                        on[u] = false;
                        if csr.edges[csr.offsets[u]..csr.offsets[u + 1]].contains(&u) {
                            cycles.push(vec![u]);
                        }
                    } else {
                        let mut scc = Vec::new();
                        while let Some(w) = t_stk.pop() {
                            on[w] = false;
                            scc.push(w);
                            if w == u {
                                break;
                            }
                        }
                        cycles.push(scc);
                    }
                }
                if let Some(&(p, _)) = c_stk.last() {
                    low[p] = low[p].min(low[u]);
                }
            }
        }
    }
    cycles
}

/// Итеративный `find` со сжатием пути в массиве `DSU`.
fn dsu_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        let p = parent[x];
        parent[x] = parent[p];
        x = p;
    }
    x
}

/// Проверяет симметрию `equivalent_to` и строгие рёбра/циклы наследования в компонентах.
fn check_equiv_cycles(
    active: &[&ClassDefinition],
    id_to_idx: &FxHashMap<ClassId, usize>,
    cls_csr: &CsrGraph,
    issues: &mut Vec<TBoxIssue>,
) -> bool {
    use TBoxIssueKind as K;
    if !active.iter().any(|c| !c.equivalent_to.is_empty()) {
        return false;
    }
    let n = active.len();
    let mut dsu: Vec<usize> = (0..n).collect();
    for (u, cls) in active.iter().enumerate() {
        for &eq_id in &cls.equivalent_to {
            if eq_id == cls.id {
                continue;
            }
            let sym = id_to_idx.get(&eq_id).is_some_and(|&v| {
                let (ra, rb) = (dsu_find(&mut dsu, u), dsu_find(&mut dsu, v));
                if ra != rb {
                    dsu[rb] = ra;
                }
                active[v].equivalent_to.contains(&cls.id)
            });
            if !sym {
                issues.push(TBoxIssue::error(K::AsymmetricEquivalence {
                    from: cls.id,
                    to: eq_id,
                }));
            }
        }
    }

    // Конденсация вершин в компоненты связности `equivalent_to`.
    let (mut r2c, mut comp_of, mut members) = (
        FxHashMap::default(),
        vec![0usize; n],
        Vec::<Vec<usize>>::new(),
    );
    for (u, slot) in comp_of.iter_mut().enumerate() {
        let c = *r2c.entry(dsu_find(&mut dsu, u)).or_insert_with(|| {
            members.push(Vec::new());
            members.len() - 1
        });
        *slot = c;
        members[c].push(u);
    }
    let (mut bad_int, mut adj) = (FxHashSet::default(), vec![Vec::new(); members.len()]);
    for (u, &cu) in comp_of.iter().enumerate() {
        for &p in &cls_csr.edges[cls_csr.offsets[u]..cls_csr.offsets[u + 1]] {
            let cp = comp_of[p];
            if cu == cp {
                if u != p {
                    bad_int.insert(cu);
                }
            } else {
                adj[cu].push(cp);
            }
        }
    }

    let mut has_cycle = false;
    let mut emit_comp = |comps: &[usize]| {
        has_cycle = true;
        let mut classes: Vec<ClassId> = comps
            .iter()
            .flat_map(|&c| members[c].iter().map(|&i| active[i].id))
            .collect();
        classes.sort_unstable();
        issues.push(TBoxIssue::error(K::EquivalenceInheritanceCycle(classes)));
    };
    let mut sorted_bad: Vec<usize> = bad_int.into_iter().collect();
    sorted_bad.sort_unstable();
    for c in sorted_bad {
        emit_comp(&[c]);
    }
    let comp_csr = CsrGraph::build(members.len(), |c, edges| {
        adj[c].sort_unstable();
        adj[c].dedup();
        edges.extend_from_slice(&adj[c]);
    });
    for comp_scc in tarjan_scc(&comp_csr) {
        emit_comp(&comp_scc);
    }
    has_cycle
}
