//! Итеративный `Tarjan SCC` на `CSR`-графе, плоская конденсация `equivalent_to`,
//! проверка циклов иерархий и поиск корневых точек `DisjointWith` с `BFS` для `TBoxValidator`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

use roaring::RoaringBitmap;

use crate::ids::{ClassId, RoleId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{ClassDefinition, RoleDefinition};

/// Лимит объяснений `DisjointWith` на один корневой класс/роль (защита от `OOM`).
const MAX_DISJOINT_ISSUES_PER_ROOT: usize = 8;
/// Суммарный лимит объяснений `DisjointWith` в одном отчёте (защита от `OOM`).
const MAX_TOTAL_DISJOINT_ISSUES: usize = 4_096;
/// Лимит итераций сканирования после нахождения ≥ 1 ошибки `DisjointWith` (защита от `CPU` `DoS`).
const MAX_DISJOINT_SCANS: usize = 250_000;
/// Лимит суммарной длины векторов путей `path_to_a`/`path_to_b` после ≥ 1 ошибки (защита от `OOM`).
const MAX_TOTAL_PATH_NODES: usize = 65_536;

/// Запись найденного корневого конфликта `DisjointWith`: `(root, a, b, path_to_a, path_to_b)`.
pub(super) type DisjointHit<Id> = (Id, Id, Id, Vec<Id>, Vec<Id>);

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
    c_idx: &HashMap<ClassId, usize>,
    roles: &[&RoleDefinition],
    r_idx: &HashMap<RoleId, usize>,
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

/// Итеративный `Tarjan SCC` на `CSR` (0 рекурсии, 0 аллокаций на валидных `DAG`).
pub(super) fn tarjan_scc(csr: &CsrGraph) -> Vec<Vec<usize>> {
    let n = csr.offsets.len().saturating_sub(1);
    if n == 0 {
        return Vec::new();
    }
    // Состояние обхода Тарьяна: номер входа, минимально достижимый индекс и флаг стека.
    let (mut idx, mut low, mut on) = (vec![u32::MAX; n], vec![0u32; n], vec![false; n]);
    // Стек активных вершин `SCC` и явный стек кадров обхода `(вершина, позиция ребра)`.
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
                    // Быстрый путь: `SCC` из 1 узла без петли `u -> u` не аллоцирует `Vec`.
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

/// Проверяет симметрию `equivalent_to` за $O(E)$ и строгие рёбра/циклы в плоской конденсации.
fn check_equiv_cycles(
    active: &[&ClassDefinition],
    id_to_idx: &HashMap<ClassId, usize>,
    cls_csr: &CsrGraph,
    issues: &mut Vec<TBoxIssue>,
) -> bool {
    use TBoxIssueKind as K;
    if !active.iter().any(|c| !c.equivalent_to.is_empty()) {
        return false;
    }
    let n = active.len();
    // 1. Индекс активных направленных пар `equivalent_to` для $O(1)$-проверки симметрии.
    let mut directed_eq: HashSet<(usize, usize)> = HashSet::new();
    for (u, cls) in active.iter().enumerate() {
        for &eq_id in &cls.equivalent_to {
            if eq_id != cls.id
                && let Some(&v) = id_to_idx.get(&eq_id)
            {
                directed_eq.insert((u, v));
            }
        }
    }

    // 2. Объединение компонент `DSU` и дедуплицированная проверка симметрии `equivalent_to`.
    let (mut dsu, mut seen_targets): (Vec<usize>, HashSet<ClassId>) =
        ((0..n).collect(), HashSet::new());
    for (u, cls) in active.iter().enumerate() {
        if cls.equivalent_to.is_empty() {
            continue;
        }
        seen_targets.clear();
        for &eq_id in &cls.equivalent_to {
            if eq_id == cls.id || !seen_targets.insert(eq_id) {
                continue;
            }
            let sym = id_to_idx.get(&eq_id).is_some_and(|&v| {
                let (ra, rb) = (dsu_find(&mut dsu, u), dsu_find(&mut dsu, v));
                if ra != rb {
                    dsu[rb] = ra;
                }
                directed_eq.contains(&(v, u))
            });
            if !sym {
                issues.push(TBoxIssue::error(K::AsymmetricEquivalence {
                    from: cls.id,
                    to: eq_id,
                }));
            }
        }
    }

    // 3. Плоское назначение идентификаторов компонент и их размеров без `Vec<Vec<_>>`.
    let (mut root_to_comp, mut comp_of, mut comp_size) =
        (vec![usize::MAX; n], vec![0usize; n], Vec::<usize>::new());
    for (u, slot) in comp_of.iter_mut().enumerate() {
        let r = dsu_find(&mut dsu, u);
        let c = if root_to_comp[r] == usize::MAX {
            let next = comp_size.len();
            comp_size.push(0);
            root_to_comp[r] = next;
            next
        } else {
            root_to_comp[r]
        };
        *slot = c;
        comp_size[c] += 1;
    }

    // 4. Двухпроходное построение плоского `CSR` графа компонент и поиск внутренних строгих рёбер.
    let (comp_csr, bad_int) = build_condensed_csr(&comp_of, comp_size.len(), cls_csr);
    let equiv_sccs: Vec<Vec<usize>> = tarjan_scc(&comp_csr)
        .into_iter()
        .filter(|scc| scc.iter().any(|&c| comp_size[c] > 1))
        .collect();
    if bad_int.is_empty() && equiv_sccs.is_empty() {
        return false;
    }

    // 5. Ленивый сбор `ClassId` только для компонент, участвующих в найденных дефектах.
    let mut involved: HashMap<usize, Vec<ClassId>> = HashMap::new();
    for &c in bad_int.iter().chain(equiv_sccs.iter().flatten()) {
        involved.entry(c).or_default();
    }
    for (u, &c) in comp_of.iter().enumerate() {
        if let Some(bucket) = involved.get_mut(&c) {
            bucket.push(active[u].id);
        }
    }
    let mut sorted_bad: Vec<usize> = bad_int.into_iter().collect();
    sorted_bad.sort_unstable();
    for c in sorted_bad {
        if let Some(mut classes) = involved.get(&c).cloned() {
            classes.sort_unstable();
            issues.push(TBoxIssue::error(K::EquivalenceInheritanceCycle(classes)));
        }
    }
    for scc in equiv_sccs {
        let mut classes: Vec<ClassId> = scc
            .iter()
            .filter_map(|c| involved.get(c))
            .flatten()
            .copied()
            .collect();
        classes.sort_unstable();
        issues.push(TBoxIssue::error(K::EquivalenceInheritanceCycle(classes)));
    }
    true
}

/// Двухпроходно строит плоский дедуплицированный `CSR`-граф компонент и собирает компоненты
/// со строгим ребром наследования внутри (`cu == cp && u != p`).
fn build_condensed_csr(
    comp_of: &[usize],
    num_comps: usize,
    cls_csr: &CsrGraph,
) -> (CsrGraph, HashSet<usize>) {
    let (mut bad_int, mut counts) = (HashSet::new(), vec![0usize; num_comps]);
    for (u, &cu) in comp_of.iter().enumerate() {
        for &p in &cls_csr.edges[cls_csr.offsets[u]..cls_csr.offsets[u + 1]] {
            let cp = comp_of[p];
            if cu == cp {
                if u != p {
                    bad_int.insert(cu);
                }
            } else {
                counts[cu] += 1;
            }
        }
    }
    let mut raw_offsets = Vec::with_capacity(num_comps + 1);
    raw_offsets.push(0usize);
    let mut total_edges = 0usize;
    for &cnt in &counts {
        total_edges += cnt;
        raw_offsets.push(total_edges);
    }
    let (mut cursor, mut raw_edges) =
        (raw_offsets[..num_comps].to_vec(), vec![0usize; total_edges]);
    for (u, &cu) in comp_of.iter().enumerate() {
        for &p in &cls_csr.edges[cls_csr.offsets[u]..cls_csr.offsets[u + 1]] {
            let cp = comp_of[p];
            if cu != cp {
                let pos = cursor[cu];
                raw_edges[pos] = cp;
                cursor[cu] = pos + 1;
            }
        }
    }

    // Сортировка и уплотнение каждого среза смежности на месте без выделения временных буферов.
    let mut write_pos = 0usize;
    let mut offsets = Vec::with_capacity(num_comps + 1);
    offsets.push(0usize);
    for win in raw_offsets.windows(2) {
        let (start, end) = (win[0], win[1]);
        raw_edges[start..end].sort_unstable();
        let (mut prev, mut read_pos) = (usize::MAX, start);
        while read_pos < end {
            let dst = raw_edges[read_pos];
            if dst != prev {
                raw_edges[write_pos] = dst;
                write_pos += 1;
                prev = dst;
            }
            read_pos += 1;
        }
        offsets.push(write_pos);
    }
    raw_edges.truncate(write_pos);
    (
        CsrGraph {
            offsets,
            edges: raw_edges,
        },
        bad_int,
    )
}

/// Проверяет, является ли класс `cid` корневой точкой множества `set` с учётом `equivalent_to`.
pub(super) fn is_class_root_in(
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    cid: ClassId,
    set: &RoaringBitmap,
) -> bool {
    if let Some(eq_bm) = closure.equiv_group_of(cid) {
        eq_bm.iter().all(|raw| {
            graph.class(ClassId(raw)).is_some_and(|m| {
                !m.parents
                    .iter()
                    .any(|e| !eq_bm.contains(e.parent.0) && set.contains(e.parent.0))
            })
        })
    } else {
        graph.class(cid).is_some_and(|c| {
            !c.parents
                .iter()
                .any(|e| e.parent != cid && set.contains(e.parent.0))
        })
    }
}

/// Обобщённый поиск корневых точек конфликта `DisjointWith` с фильтрацией `join_nodes`,
/// Fail-Closed лимитами `CPU`/`OOM` и направленным `BFS`.
#[allow(clippy::too_many_arguments)]
pub(super) fn find_disjoint_roots<'a, Id: Copy + Ord + Hash>(
    pairs: &[(Id, Id)],
    join_nodes: &RoaringBitmap,
    desc_of: impl Fn(Id) -> Option<&'a RoaringBitmap>,
    raw_of: fn(Id) -> u32,
    from_raw: fn(u32) -> Id,
    is_root: impl Fn(Id, &RoaringBitmap) -> bool,
    neighbors: impl Fn(Id, Id, &mut Vec<Id>),
) -> Vec<DisjointHit<Id>> {
    let (mut per_root, mut hits) = (HashMap::<Id, usize>::new(), Vec::new());
    let (mut scans, mut total_path_nodes) = (0usize, 0usize);
    for &(a, b) in pairs {
        if hits.len() >= MAX_TOTAL_DISJOINT_ISSUES
            || (!hits.is_empty()
                && (scans >= MAX_DISJOINT_SCANS || total_path_nodes >= MAX_TOTAL_PATH_NODES))
        {
            break;
        }
        let (Some(da), Some(db)) = (desc_of(a), desc_of(b)) else {
            continue;
        };
        if da.is_disjoint(db) {
            continue;
        }
        let conflict = da & db;
        // Потенциальными корнями `da ∩ db` могут быть только точки слияния `join_nodes` и сами `{a, b}`.
        let mut cands = &conflict & join_nodes;
        for end in [raw_of(a), raw_of(b)] {
            if conflict.contains(end) {
                cands.insert(end);
            }
        }
        for root in cands.iter().map(from_raw) {
            scans = scans.saturating_add(1);
            if hits.len() >= MAX_TOTAL_DISJOINT_ISSUES
                || (!hits.is_empty()
                    && (scans >= MAX_DISJOINT_SCANS || total_path_nodes >= MAX_TOTAL_PATH_NODES))
            {
                break;
            }
            let cnt = per_root.get(&root).copied().unwrap_or(0);
            if cnt >= MAX_DISJOINT_ISSUES_PER_ROOT || !is_root(root, &conflict) {
                continue;
            }
            let pa = bfs_path_up(root, a, |u, out| neighbors(u, a, out));
            let pb = bfs_path_up(root, b, |u, out| neighbors(u, b, out));
            total_path_nodes = total_path_nodes.saturating_add(pa.len() + pb.len());
            hits.push((root, a, b, pa, pb));
            per_root.insert(root, cnt + 1);
        }
    }
    hits
}

/// Обобщённый короткий направленный `BFS` вверх по иерархии от `start` к `target` (`SipHash`).
fn bfs_path_up<Id: Copy + Ord + Hash>(
    start: Id,
    target: Id,
    mut neighbors: impl FnMut(Id, &mut Vec<Id>),
) -> Vec<Id> {
    if start == target {
        return vec![start];
    }
    let (mut q, mut prev, mut seen) = (VecDeque::from([start]), HashMap::new(), HashSet::new());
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
