//! Поиск корневых точек противоречий `DisjointWith` с ленивой фильтрацией `join_nodes`,
//! кэшем групп `equivalent_to`, Fail-Closed лимитами `CPU`/`OOM` и направленным `BFS`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

use roaring::RoaringBitmap;

use crate::ids::ClassId;
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;

/// Лимит объяснений `DisjointWith` на один корневой класс/роль (защита от `OOM`).
const MAX_DISJOINT_ISSUES_PER_ROOT: usize = 8;
/// Суммарный лимит объяснений `DisjointWith` в одном отчёте (защита от `OOM`).
const MAX_TOTAL_DISJOINT_ISSUES: usize = 4_096;
/// Лимит итераций сканирования после нахождения ≥ 1 ошибки `DisjointWith` (защита от `CPU` `DoS`).
const MAX_DISJOINT_SCANS: usize = 250_000;
/// Лимит суммарной длины векторов путей `path_to_a`/`path_to_b` после ≥ 1 ошибки (защита от `OOM`).
const MAX_TOTAL_PATH_NODES: usize = 65_536;
/// Лимит операций обхода внутри `BFS` после нахождения ≥ 1 ошибки (защита от `CPU` `DoS`).
const MAX_TOTAL_BFS_OPS: usize = 500_000;

/// Запись найденного корневого конфликта `DisjointWith`: `(root, a, b, path_to_a, path_to_b)`.
pub(super) type DisjointHit<Id> = (Id, Id, Id, Vec<Id>, Vec<Id>);

/// Проверяет, является ли класс `cid` корневой точкой множества `set` с учётом `equivalent_to`.
///
/// Возвращает `(is_root, checked_edges)` — результат и число просмотренных родительских рёбер
/// для точного учёта в анти-`DoS` бюджете `scans`.
pub(super) fn is_class_root_in(
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    cid: ClassId,
    set: &RoaringBitmap,
) -> (bool, usize) {
    let mut checked = 0usize;
    if let Some(eq_bm) = closure.equiv_group_of(cid) {
        for raw in eq_bm {
            checked = checked.saturating_add(1);
            let Some(m) = graph.class(ClassId(raw)) else {
                return (false, checked);
            };
            for e in &m.parents {
                checked = checked.saturating_add(1);
                if !eq_bm.contains(e.parent.0) && set.contains(e.parent.0) {
                    return (false, checked);
                }
            }
        }
        (true, checked.max(1))
    } else {
        let Some(c) = graph.class(cid) else {
            return (false, 1);
        };
        for e in &c.parents {
            checked = checked.saturating_add(1);
            if e.parent != cid && set.contains(e.parent.0) {
                return (false, checked);
            }
        }
        (true, checked.max(1))
    }
}

/// Обобщённый поиск корневых точек конфликта `DisjointWith` с ленивой фильтрацией `join_nodes`,
/// кэшем корневости групп `equivalent_to`, Fail-Closed лимитами `CPU`/`OOM` и направленным `BFS`.
#[allow(clippy::too_many_arguments)]
pub(super) fn find_disjoint_roots<'a, Id: Copy + Ord + Hash>(
    pairs: &[(Id, Id)],
    mut build_joins: impl FnMut() -> RoaringBitmap,
    desc_of: impl Fn(Id) -> Option<&'a RoaringBitmap>,
    raw_of: fn(Id) -> u32,
    from_raw: fn(u32) -> Id,
    equiv_rep_of: impl Fn(Id) -> Option<u32>,
    is_root: impl Fn(Id, &RoaringBitmap) -> (bool, usize),
    neighbors: impl Fn(Id, Id, &mut Vec<Id>) -> usize,
) -> Vec<DisjointHit<Id>> {
    let (mut per_root, mut hits) = (HashMap::<Id, usize>::new(), Vec::new());
    let (mut scans, mut total_path_nodes, mut bfs_ops) = (0usize, 0usize, 0usize);
    let mut joins_cache: Option<RoaringBitmap> = None;
    let budget_exceeded = |hits_len: usize, s: usize, p: usize, b: usize| {
        hits_len >= MAX_TOTAL_DISJOINT_ISSUES
            || (hits_len >= 1
                && (s >= MAX_DISJOINT_SCANS || p >= MAX_TOTAL_PATH_NODES || b >= MAX_TOTAL_BFS_OPS))
    };
    for &(a, b) in pairs {
        if budget_exceeded(hits.len(), scans, total_path_nodes, bfs_ops) {
            break;
        }
        let (Some(da), Some(db)) = (desc_of(a), desc_of(b)) else {
            continue;
        };
        if da.is_disjoint(db) {
            continue;
        }
        let join_nodes = joins_cache.get_or_insert_with(&mut build_joins);
        let conflict = da & db;
        // Потенциальными корнями `da ∩ db` могут быть только точки слияния `join_nodes` и сами `{a, b}`.
        let mut cands = &conflict & &*join_nodes;
        for end in [raw_of(a), raw_of(b)] {
            if conflict.contains(end) {
                cands.insert(end);
            }
        }
        // Кэш `is_root` по представителю `equivalent_to` исключает $O(|eq|^2)$ внутри одной пары.
        let mut eq_root_cache: HashMap<u32, bool> = HashMap::new();
        for root in cands.iter().map(from_raw) {
            if budget_exceeded(hits.len(), scans, total_path_nodes, bfs_ops) {
                break;
            }
            let cnt = per_root.get(&root).copied().unwrap_or(0);
            if cnt >= MAX_DISJOINT_ISSUES_PER_ROOT {
                scans = scans.saturating_add(1);
                continue;
            }
            let (root_ok, checked) = if let Some(rep) = equiv_rep_of(root) {
                if let Some(&cached) = eq_root_cache.get(&rep) {
                    (cached, 1)
                } else {
                    let (ok, edges) = is_root(root, &conflict);
                    eq_root_cache.insert(rep, ok);
                    (ok, edges)
                }
            } else {
                is_root(root, &conflict)
            };
            scans = scans.saturating_add(checked.max(1));
            if !root_ok {
                continue;
            }
            let bfs_limit = (!hits.is_empty()).then_some(MAX_TOTAL_BFS_OPS);
            let Some(pa) = bfs_path_up(root, a, &mut bfs_ops, bfs_limit, |u, out| {
                neighbors(u, a, out)
            }) else {
                break;
            };
            let Some(pb) = bfs_path_up(root, b, &mut bfs_ops, bfs_limit, |u, out| {
                neighbors(u, b, out)
            }) else {
                break;
            };
            total_path_nodes = total_path_nodes.saturating_add(pa.len() + pb.len());
            hits.push((root, a, b, pa, pb));
            per_root.insert(root, cnt + 1);
        }
    }
    hits
}

/// Обобщённый короткий направленный `BFS` вверх по иерархии от `start` к `target` (`SipHash`).
///
/// Учитывает число **сырых** просмотренных рёбер до фильтрации в `bfs_ops`; при превышении
/// `ops_limit` (активируется только после ≥ 1 ошибки) возвращает `None`.
fn bfs_path_up<Id: Copy + Ord + Hash>(
    start: Id,
    target: Id,
    bfs_ops: &mut usize,
    ops_limit: Option<usize>,
    mut neighbors: impl FnMut(Id, &mut Vec<Id>) -> usize,
) -> Option<Vec<Id>> {
    if start == target {
        return Some(vec![start]);
    }
    let (mut q, mut prev, mut seen) = (VecDeque::from([start]), HashMap::new(), HashSet::new());
    seen.insert(start);
    let mut nexts = Vec::new();
    while let Some(cur) = q.pop_front() {
        nexts.clear();
        let raw_scanned = neighbors(cur, &mut nexts);
        *bfs_ops = bfs_ops.saturating_add(raw_scanned.max(1));
        if ops_limit.is_some_and(|lim| *bfs_ops >= lim) {
            return None;
        }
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
                return Some(path);
            }
            q.push_back(next);
        }
    }
    Some(vec![start, target])
}
