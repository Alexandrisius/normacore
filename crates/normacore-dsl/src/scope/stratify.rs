//! Автоматическое извлечение зависимостей `PropId` и итеративная стратификация Кана
//! для производных свойств `DerivedProperties`.

use std::collections::{HashMap, HashSet};

use normacore_core::{OntologyGraph, PropId};

use crate::ir::{
    DerivedPropertyDef, Expr, MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_META_LIST_ITEMS,
    MAX_TABLES_PER_PKG, SmartTable,
};
use crate::scope::inherit::ScopeError;
use crate::typecheck::profile::for_each_table_expr;

/// Прямые зависимости одной таблицы: `(PropId, индексы вызываемых таблиц, переполнение)`.
type DirectDeps = (Vec<PropId>, Vec<usize>, bool);
/// Кэшированный итог транзитивных зависимостей таблицы: `(PropId, переполнение)`.
type MemoDeps = (Vec<PropId>, bool);

/// Ленивый мемоизированный кэш прямых и транзитивных зависимостей `PropId` по `SmartTable`.
struct TableDepCache<'a> {
    tables: &'a [SmartTable],
    idx: HashMap<&'a str, usize>,
    direct: Vec<Option<DirectDeps>>,
    memo: Vec<Option<MemoDeps>>,
    /// Переиспользуемое состояние Tarjan SCC `(index, lowlink, on_stack)` (`O(T)` за весь проход).
    tarjan_st: Vec<(u32, u32, bool)>,
    tarjan_next: u32,
}

impl<'a> TableDepCache<'a> {
    /// Строит индекс таблиц по имени и пустые слоты без сканирования ячеек.
    fn new(tables: &'a [SmartTable]) -> Self {
        let idx = tables
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.as_str(), i))
            .collect();
        let n = tables.len();
        Self {
            tables,
            idx,
            direct: vec![None; n],
            memo: vec![None; n],
            tarjan_st: vec![(0, 0, false); n],
            tarjan_next: 0,
        }
    }
    /// Лениво сканирует таблицу `i` ровно 1 раз с ранним выходом при достижении `257` `PropId`.
    fn ensure_direct(&mut self, i: usize) {
        if self.direct[i].is_some() {
            return;
        }
        let (mut ps, mut cs, mut st, mut ov) = (HashSet::new(), HashSet::new(), Vec::new(), false);
        for_each_table_expr(&self.tables[i], |x, _| {
            if !ov {
                st.clear();
                st.push(x);
                ov = drain_expr_refs(&mut st, Some((&mut ps, MAX_META_LIST_ITEMS + 1)), &mut cs);
            }
        });
        let entry = if ov {
            (Vec::new(), Vec::new(), true)
        } else {
            let called = cs
                .into_iter()
                .filter_map(|id| self.idx.get(id).copied())
                .collect();
            (ps.into_iter().collect(), called, false)
        };
        self.direct[i] = Some(entry);
    }
    /// Возвращает транзитивные `PropId` таблицы `start` и флаг переполнения лимита `256`.
    fn transitive_props(&mut self, start: usize) -> (&[PropId], bool) {
        if self.memo[start].is_none() {
            self.compute_scc_from(start);
        }
        self.memo[start]
            .as_ref()
            .map_or((&[][..], false), |(ps, ov)| (ps.as_slice(), *ov))
    }
    /// Итеративный Tarjan SCC по достижимому из `start` некэшированному подграфу таблиц.
    fn compute_scc_from(&mut self, start: usize) {
        self.ensure_direct(start);
        if let Some((ps, cs, ov)) = self.direct[start].as_mut()
            && cs.is_empty()
        {
            self.memo[start] = Some((std::mem::take(ps), *ov));
            return;
        }
        self.tarjan_next = self.tarjan_next.saturating_add(1);
        let root_id = self.tarjan_next;
        self.tarjan_st[start] = (root_id, root_id, true);
        let (mut tarjan, mut dfs) = (vec![start], vec![(start, 0usize)]);
        while let Some(&(u, ei)) = dfs.last() {
            if let Some(w) = self.direct[u].as_ref().and_then(|d| d.1.get(ei).copied()) {
                if let Some(top) = dfs.last_mut() {
                    top.1 += 1;
                }
                if self.memo[w].is_some() {
                    continue;
                }
                if self.tarjan_st[w].0 != 0 {
                    if self.tarjan_st[w].2 {
                        self.tarjan_st[u].1 = self.tarjan_st[u].1.min(self.tarjan_st[w].0);
                    }
                } else {
                    self.ensure_direct(w);
                    self.tarjan_next = self.tarjan_next.saturating_add(1);
                    let id = self.tarjan_next;
                    self.tarjan_st[w] = (id, id, true);
                    tarjan.push(w);
                    dfs.push((w, 0));
                }
            } else {
                dfs.pop();
                let (u_idx, u_low, _) = self.tarjan_st[u];
                if let Some(&(p, _)) = dfs.last() {
                    self.tarjan_st[p].1 = self.tarjan_st[p].1.min(u_low);
                }
                if u_low == u_idx {
                    let mut comp = Vec::new();
                    while let Some(x) = tarjan.pop() {
                        self.tarjan_st[x].2 = false;
                        comp.push(x);
                        if x == u {
                            break;
                        }
                    }
                    self.finish_scc(&comp);
                }
            }
        }
    }
    /// Объединяет прямые и дочерние `PropId` для закрытой SCC `comp` с отсечкой `257`.
    fn finish_scc(&mut self, comp: &[usize]) {
        let (mut acc, mut ov) = (HashSet::new(), false);
        let mut add = |xs: &[PropId]| {
            xs.iter().any(|&p| {
                acc.insert(p);
                acc.len() > MAX_META_LIST_ITEMS
            })
        };
        for &u in comp {
            if let Some((ref dp, ref dc, d_ov)) = self.direct[u] {
                ov = d_ov
                    || add(dp)
                    || dc
                        .iter()
                        .any(|&c| self.memo[c].as_ref().is_some_and(|(p, o)| *o || add(p)));
                if ov {
                    break;
                }
            }
        }
        let props = if ov {
            Vec::new()
        } else {
            acc.into_iter().collect()
        };
        if let Some((&last, init)) = comp.split_last() {
            for &x in init {
                self.memo[x] = Some((props.clone(), ov));
            }
            self.memo[last] = Some((props, ov));
        }
    }
}

/// Стратифицирует `DerivedProperties` по слоям `1..=MAX_DERIVED_LAYERS` (поверх Layer 0).
pub fn stratify_derived(
    derived: &[DerivedPropertyDef],
    tables: &[SmartTable],
    graph: &OntologyGraph,
) -> Result<Vec<DerivedPropertyDef>, ScopeError> {
    use ScopeError as E;
    let (n, nt) = (derived.len(), tables.len());
    if n > MAX_DERIVED_PER_PKG {
        return Err(E::TooManyDerivedProperties {
            actual: n,
            max: MAX_DERIVED_PER_PKG,
        });
    }
    if nt > MAX_TABLES_PER_PKG {
        return Err(E::TooManyTables {
            actual: nt,
            max: MAX_TABLES_PER_PKG,
        });
    }
    if derived.is_empty() {
        return Ok(Vec::new());
    }
    let mut id_to_idx = HashMap::with_capacity(n);
    for (idx, def) in derived.iter().enumerate() {
        if id_to_idx.insert(def.prop_id, idx).is_some() {
            return Err(E::DuplicateDerivedProperty(def.prop_id));
        }
        let pd = graph
            .property(def.prop_id)
            .ok_or(E::UnknownDerivedProperty(def.prop_id))?;
        if !pd.is_derived {
            return Err(E::PropertyNotMarkedDerived(def.prop_id));
        }
    }
    let (cap, max) = (MAX_META_LIST_ITEMS + 1, MAX_META_LIST_ITEMS);
    let (mut cache, mut all_deps): (Option<TableDepCache<'_>>, _) = (None, Vec::with_capacity(n));
    let (mut d_deps, mut dependents, mut deg) =
        (vec![Vec::new(); n], vec![Vec::new(); n], vec![0usize; n]);
    for (u, def) in derived.iter().enumerate() {
        let (mut props, mut called) = (HashSet::new(), HashSet::new());
        let mut ov = drain_expr_refs(&mut vec![&def.expr], Some((&mut props, cap)), &mut called);
        if !ov && !called.is_empty() {
            let c = cache.get_or_insert_with(|| TableDepCache::new(tables));
            ov = called.into_iter().any(|tid| {
                c.idx.get(tid).copied().is_some_and(|ti| {
                    let (tps, t_ov) = c.transitive_props(ti);
                    t_ov || tps.iter().any(|&p| {
                        props.insert(p);
                        props.len() > max
                    })
                })
            });
        }
        if ov || props.len() > max {
            return Err(E::TooManyDependencies {
                prop_id: def.prop_id,
                actual: cap,
                max,
            });
        }
        let mut deps: Vec<PropId> = props.into_iter().collect();
        deps.sort_unstable();
        for &pid in &deps {
            if let Some(&v) = id_to_idx.get(&pid) {
                d_deps[u].push(v);
                dependents[v].push(u);
                deg[u] += 1;
            }
        }
        all_deps.push(deps);
    }
    let (mut layers, mut head) = (vec![1u16; n], 0usize);
    let mut queue: Vec<usize> = (0..n).filter(|&u| deg[u] == 0).collect();
    while let Some(&v) = queue.get(head) {
        head += 1;
        let next = layers[v].saturating_add(1);
        for &u in &dependents[v] {
            layers[u] = layers[u].max(next);
            deg[u] = deg[u].saturating_sub(1);
            if deg[u] == 0 {
                queue.push(u);
            }
        }
    }
    if head < n {
        let cyc = extract_cycle_indices(&d_deps, &deg, |a, b| {
            derived[a].prop_id.cmp(&derived[b].prop_id)
        });
        return Err(E::DerivedCycle(
            cyc.into_iter().map(|i| derived[i].prop_id).collect(),
        ));
    }
    let mut out = Vec::with_capacity(n);
    for (i, (def, deps)) in derived.iter().zip(all_deps).enumerate() {
        let layer = layers[i];
        if layer > MAX_DERIVED_LAYERS {
            return Err(E::MaxDerivedLayersExceeded {
                prop_id: def.prop_id,
                layer,
                max: MAX_DERIVED_LAYERS,
            });
        }
        let mut upd = def.clone();
        (upd.layer, upd.depends_on) = (layer, deps);
        out.push(upd);
    }
    out.sort_by_key(|d| (d.layer, d.prop_id));
    Ok(out)
}

/// Итеративно обходит стек выражений, собирая до `cap` уникальных `PropId` и имена таблиц.
/// Возвращает `true`, если число уникальных `PropId` достигло потолка `cap`.
pub(crate) fn drain_expr_refs<'a>(
    stack: &mut Vec<&'a Expr>,
    mut props: Option<(&mut HashSet<PropId>, usize)>,
    called: &mut HashSet<&'a str>,
) -> bool {
    use Expr as E;
    let mut overflow = props.as_ref().is_some_and(|(s, c)| s.len() >= *c);
    if overflow {
        stack.clear();
        return true;
    }
    let mut rec = |p: PropId| -> bool {
        if let Some((set, cap)) = props.as_mut() {
            if set.len() < *cap {
                set.insert(p);
            }
            overflow |= set.len() >= *cap;
        }
        overflow
    };
    while let Some(node) = stack.pop() {
        match node {
            E::SelfProp(p) | E::VarProp { prop: p, .. } | E::RelatedProp { prop: p, .. } => {
                if rec(*p) {
                    stack.clear();
                    return true;
                }
            }
            E::Unary { expr, .. } | E::Round { expr, .. } | E::InSet { expr, .. } => {
                stack.push(expr);
            }
            E::Binary { left, right, .. } => stack.extend([&**right, &**left]),
            E::If {
                cond: x,
                then_branch: y,
                else_branch: z,
            }
            | E::InRange {
                expr: x,
                min: y,
                max: z,
                ..
            } => stack.extend([&**z, &**y, &**x]),
            E::TableLookup { table_id, args } => {
                stack.extend(args);
                called.insert(table_id.as_str());
            }
            E::Aggregate {
                group_by,
                filter,
                body,
                ..
            } => {
                if let Some(p) = *group_by
                    && rec(p)
                {
                    stack.clear();
                    return true;
                }
                stack.extend(body.as_deref().into_iter().chain(filter.as_deref()));
            }
            E::SpatialCall { params, .. } => stack.extend(params.iter().map(|(_, p)| p)),
            _ => {}
        }
    }
    overflow
}

/// Выделяет конкретный элементарный цикл индексов вершин с ненулевой входящей степенью.
pub(crate) fn extract_cycle_indices(
    deps: &[Vec<usize>],
    deg: &[usize],
    cmp: impl Fn(usize, usize) -> std::cmp::Ordering,
) -> Vec<usize> {
    let pick =
        |it: &mut dyn Iterator<Item = usize>| it.filter(|&i| deg[i] > 0).min_by(|&a, &b| cmp(a, b));
    let Some(mut cur) = pick(&mut (0..deg.len())) else {
        return Vec::new();
    };
    let (mut path, mut pos): (Vec<usize>, HashMap<usize, usize>) = (Vec::new(), HashMap::new());
    while !pos.contains_key(&cur) {
        pos.insert(cur, path.len());
        path.push(cur);
        let Some(next) = pick(&mut deps[cur].iter().copied()) else {
            return path;
        };
        cur = next;
    }
    pos.get(&cur)
        .copied()
        .map_or(path.clone(), |s| path[s..].to_vec())
}
