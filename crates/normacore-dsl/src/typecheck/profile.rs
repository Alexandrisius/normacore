//! Вывод профиля формальной разрешимости `DecidabilityProfile` по решётке доминирования
//! с предвычисленным кэшем `ProfileCache` и однопроходным анализом выражений,
//! а также семантическая проверка таблиц `SmartTables`.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use normacore_core::{OntologyClosure, OntologyScope, PropId, PropertyType};

use crate::ir::{
    AxisKey, BinaryOp, CellValue, DecidabilityProfile, DerivedPropertyDef, Expr, InterpolationMode,
    LiteralValue, MAX_EXPR_DEPTH, ModifierOp, RuleBody, RuleIr, SmartTable, TableDomain,
};
use crate::scope::stratify::{drain_expr_refs, extract_cycle_indices};
use crate::typecheck::checker::scope_is_empty;
use crate::typecheck::{MAX_TYPECHECK_ERRORS, TypeError, prop_type_kind_name};

/// Добавляет ребро `v -> u` в обратный граф за `O(1)` без дублей при монотонном обходе `u`.
fn push_edge(adj: &mut Vec<usize>, u: usize) {
    if adj.last() != Some(&u) {
        adj.push(u);
    }
}
/// Предвычисленный кэш профилей `DecidabilityProfile` для всех правил пакета.
///
/// Строится за один линейный обход с распространением по 5-уровневой решётке (`O(V + E)`,
/// устойчив к циклам `Table <-> CrossRef <-> Rule`), позволяя читать профиль правила за `O(1)`.
pub(crate) struct ProfileCache(Vec<DecidabilityProfile>);
impl ProfileCache {
    /// Предвычисляет профили всех таблиц, производных свойств и правил пакета за один проход.
    pub(crate) fn build(
        tables: &[SmartTable],
        derived: &[DerivedPropertyDef],
        rules: &[RuleIr],
    ) -> Self {
        let ts: Vec<_> = tables.iter().collect();
        let ds: Vec<_> = derived.iter().collect();
        let rs: Vec<_> = rules.iter().collect();
        Self::build_from_refs(&ts, &ds, &rs)
    }
    /// Единая реализация построения кэша профилей из срезов ссылок на таблицы, производные и правила.
    fn build_from_refs(ts: &[&SmartTable], ds: &[&DerivedPropertyDef], rs: &[&RuleIr]) -> Self {
        use self::{DecidabilityProfile as Dp, InterpolationMode as Im};
        let (nt, nd, nr) = (ts.len(), ds.len(), rs.len());
        let ti: HashMap<_, _> = (0..nt).map(|i| (ts[i].id.as_str(), i)).collect();
        let di: HashMap<_, _> = (0..nd).map(|i| (ds[i].prop_id, nt + i)).collect();
        // Промежуточные вершины `clause_node(cid)` гарантируют линейное число рёбер `CrossRef`.
        let mut clause_idx: HashMap<&str, usize> = HashMap::new();
        for &r in rs {
            let next_id = nt + nd + nr + clause_idx.len();
            clause_idx.entry(r.clause_id.as_str()).or_insert(next_id);
        }
        let n = nt + nd + nr + clause_idx.len();
        let (mut prof, mut rev) = (vec![Dp::DecidableLinear; n], vec![Vec::new(); n]);
        let scan = |e: &Expr, u: usize, rev: &mut [Vec<usize>]| {
            let mut on_ref = |dep: RefDep<'_>| match dep {
                RefDep::Table(t) => {
                    if let Some(&v) = ti.get(t) {
                        push_edge(&mut rev[v], u);
                    }
                    Dp::DecidableTable
                }
                RefDep::Prop(p) => {
                    if let Some(&v) = di.get(&p) {
                        push_edge(&mut rev[v], u);
                    }
                    Dp::DecidableLinear
                }
            };
            analyze_expr_with(e, 1, &mut on_ref)
        };
        for (i, &t) in ts.iter().enumerate() {
            let is_bi = matches!(t.interpolation, Im::Interpolate2DBilinear { .. });
            let mut p = if is_bi {
                Dp::NonlinearBestEffort
            } else {
                Dp::DecidableTable
            };
            let interp = t.interpolation != Im::ExactMatch;
            let visit_cell = |c: &CellValue, is_e: bool, p: &mut Dp, rev: &mut [Vec<usize>]| match c
            {
                CellValue::Formula(x) => {
                    let (ep, k) = scan(x, i, rev);
                    *p = p.join(ep);
                    if is_e && interp && !k {
                        *p = p.join(Dp::NonlinearBestEffort);
                    }
                }
                CellValue::CrossRef(cid) => {
                    if let Some(&cn) = clause_idx.get(cid.as_str()) {
                        push_edge(&mut rev[cn], i);
                    }
                }
                _ => {}
            };
            for e in &t.entries {
                visit_cell(&e.cell, true, &mut p, &mut rev);
            }
            for m in &t.modifiers {
                p = p.join(scan(&m.when, i, &mut rev).0);
                if let ModifierOp::OverrideCell(c) = &m.op {
                    visit_cell(c, false, &mut p, &mut rev);
                }
            }
            prof[i] = p;
        }
        for (j, &d) in ds.iter().enumerate() {
            prof[nt + j] = scan(&d.expr, nt + j, &mut rev).0;
        }
        for (idx, &r) in rs.iter().enumerate() {
            let u = nt + nd + idx;
            if let Some(&cn) = clause_idx.get(r.clause_id.as_str()) {
                rev[u].push(cn);
            }
            let mut p = Dp::DecidableLinear;
            if let RuleBody::TableCheck { table_id, .. } = &r.body {
                p = p.join(Dp::DecidableTable);
                if let Some(&v) = ti.get(table_id.as_str()) {
                    push_edge(&mut rev[v], u);
                }
            }
            for_each_rule_expr(r, |e| p = p.join(scan(e, u, &mut rev).0));
            prof[u] = p;
        }
        // Распространение по 5-уровневой решётке: каждый узел повышается <= 4 раз (`O(V + E)`).
        let mut q: Vec<_> = (0..n).filter(|&v| prof[v] != Dp::DecidableLinear).collect();
        while let Some(v) = q.pop() {
            for &u in &rev[v] {
                let next = prof[u].join(prof[v]);
                if next != prof[u] {
                    prof[u] = next;
                    q.push(u);
                }
            }
        }
        let mut rules_prof = prof.split_off(nt + nd);
        rules_prof.truncate(nr);
        Self(rules_prof)
    }
    /// Возвращает предвычисленный `DecidabilityProfile` правила по индексу в пакете за `O(1)`.
    #[must_use]
    pub(crate) fn rule_profile_at(&self, idx: usize) -> DecidabilityProfile {
        use DecidabilityProfile::SpatialOracle as Sp;
        self.0.get(idx).copied().unwrap_or(Sp)
    }
}
/// Вызывает `f` для всех выражений `Expr` внутри `RuleIr` (кроме имени таблицы `TableCheck`).
fn for_each_rule_expr<'a>(rule: &'a RuleIr, mut f: impl FnMut(&'a Expr)) {
    rule.context
        .iter()
        .chain(&rule.exclude_when)
        .for_each(&mut f);
    match &rule.body {
        RuleBody::Assertion {
            target,
            alternatives,
        } => {
            f(target);
            alternatives.branches.iter().for_each(&mut f);
        }
        RuleBody::TableCheck {
            args,
            target_expr,
            alternatives,
            ..
        } => {
            args.iter().chain(&alternatives.branches).for_each(&mut f);
            f(target_expr);
        }
        RuleBody::ManualCheck { .. } => {}
    }
}
/// Вызывает `f(expr, is_entry)` для всех формул ячеек и условий/формул модификаторов `SmartTable`.
pub(crate) fn for_each_table_expr<'a>(t: &'a SmartTable, mut f: impl FnMut(&'a Expr, bool)) {
    for e in &t.entries {
        if let CellValue::Formula(x) = &e.cell {
            f(x, true);
        }
    }
    for m in &t.modifiers {
        f(&m.when, false);
        if let ModifierOp::OverrideCell(CellValue::Formula(x)) = &m.op {
            f(x, false);
        }
    }
}

/// Выводит `DecidabilityProfile` правила по решётке доминирования (обходит только достижимый граф):
/// `SpatialOracle > NonlinearBestEffort > AggregateBounded > DecidableTable > DecidableLinear`.
///
/// Ограничение: перекрёстные ссылки `CellValue::CrossRef` на другие правила пакета разрешаются
/// только на уровне `typecheck_package` (через `ProfileCache`), т.к. список остальных правил сюда не передаётся.
#[must_use]
pub fn infer_rule_profile<S1: BuildHasher, S2: BuildHasher>(
    rule: &RuleIr,
    tables: &HashMap<&str, &SmartTable, S1>,
    derived: &HashMap<PropId, &DerivedPropertyDef, S2>,
) -> DecidabilityProfile {
    let (mut st, mut seen_t, mut seen_d) = (Vec::new(), HashSet::new(), HashSet::new());
    let (mut qt, mut qd, mut ts, mut ds) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    if let RuleBody::TableCheck { table_id, .. } = &rule.body
        && seen_t.insert(table_id.as_str())
    {
        qt.push(table_id.as_str());
    }
    for_each_rule_expr(rule, |e| st.push(e));
    let (mut ps, mut cs) = (HashSet::new(), HashSet::new());
    loop {
        let _ = drain_expr_refs(&mut st, Some((&mut ps, usize::MAX)), &mut cs);
        qt.extend(cs.drain().filter(|t| seen_t.insert(t)));
        qd.extend(ps.drain().filter(|&p| seen_d.insert(p)));
        if qt.is_empty() && qd.is_empty() {
            break;
        }
        for tid in qt.drain(..) {
            if let Some(&t) = tables.get(tid) {
                ts.push(t);
                for_each_table_expr(t, |e, _| st.push(e));
            }
        }
        for pid in qd.drain(..) {
            if let Some(&d) = derived.get(&pid) {
                ds.push(d);
                st.push(&d.expr);
            }
        }
    }
    ProfileCache::build_from_refs(&ts, &ds, &[rule]).rule_profile_at(0)
}

/// Внутренняя ссылка из выражения на таблицу `SmartTable` или свойство `PropId`.
enum RefDep<'a> {
    Table(&'a str),
    Prop(PropId),
}
/// Линейный 1-проходный анализатор `(DecidabilityProfile, is_const)` с Fail-Closed глубиной.
fn analyze_expr_with<'e>(
    expr: &'e Expr,
    depth: usize,
    on_ref: &mut impl FnMut(RefDep<'e>) -> DecidabilityProfile,
) -> (DecidabilityProfile, bool) {
    use self::{DecidabilityProfile as Dp, Expr as E};
    if depth > MAX_EXPR_DEPTH {
        return (Dp::SpatialOracle, false);
    }
    let next = depth + 1;
    match expr {
        E::Literal(_) => (Dp::DecidableLinear, true),
        E::SelfProp(p) | E::VarProp { prop: p, .. } | E::RelatedProp { prop: p, .. } => {
            (on_ref(RefDep::Prop(*p)), false)
        }
        E::Unary { expr: inner, .. }
        | E::Round { expr: inner, .. }
        | E::InSet { expr: inner, .. } => analyze_expr_with(inner, next, on_ref),
        E::Binary { op, left, right } => {
            let (lp, lc) = analyze_expr_with(left, next, on_ref);
            let (rp, rc) = analyze_expr_with(right, next, on_ref);
            let mut prof = lp.join(rp);
            if (*op == BinaryOp::Mul && !lc && !rc) || (*op == BinaryOp::Div && !rc) {
                prof = prof.join(Dp::NonlinearBestEffort);
            }
            (prof, lc && rc)
        }
        E::If {
            cond: a,
            then_branch: b,
            else_branch: c,
        }
        | E::InRange {
            expr: a,
            min: b,
            max: c,
            ..
        } => {
            let (mut prof, mut is_const) = (Dp::DecidableLinear, true);
            for sub in [&**a, &**b, &**c] {
                let (sp, sk) = analyze_expr_with(sub, next, on_ref);
                (prof, is_const) = (prof.join(sp), is_const && sk);
            }
            (prof, is_const)
        }
        E::TableLookup { table_id, args } => {
            let mut prof = Dp::DecidableTable.join(on_ref(RefDep::Table(table_id.as_str())));
            for arg in args {
                prof = prof.join(analyze_expr_with(arg, next, on_ref).0);
            }
            (prof, false)
        }
        E::Aggregate {
            group_by,
            filter,
            body,
            ..
        } => {
            let base = Dp::AggregateBounded;
            let mut prof = group_by.map_or(base, |g| base.join(on_ref(RefDep::Prop(g))));
            for sub in filter.as_deref().into_iter().chain(body.as_deref()) {
                prof = prof.join(analyze_expr_with(sub, next, on_ref).0);
            }
            (prof, false)
        }
        E::SpatialCall { params, .. } => {
            for (_, arg) in params {
                let _ = analyze_expr_with(arg, next, on_ref);
            }
            (Dp::SpatialOracle, false)
        }
        _ => (Dp::DecidableLinear, false),
    }
}
/// Обнаруживает цикл взаимных вызовов `Table A -> Table B -> Table A` среди `SmartTable` пакета.
pub(crate) fn find_table_cycle(tables: &[SmartTable]) -> Option<Vec<String>> {
    let n = tables.len();
    let idx: HashMap<_, _> = (0..n).map(|i| (tables[i].id.as_str(), i)).collect();
    let (mut deps, mut rev, mut deg) = (vec![Vec::new(); n], vec![Vec::new(); n], vec![0usize; n]);
    let (mut st, mut cs) = (Vec::new(), HashSet::new());
    for (u, t) in tables.iter().enumerate() {
        st.clear();
        cs.clear();
        for_each_table_expr(t, |x, _| st.push(x));
        let _ = drain_expr_refs(&mut st, None, &mut cs);
        for v in cs.iter().filter_map(|&tid| idx.get(tid).copied()) {
            deps[u].push(v);
            rev[v].push(u);
            deg[u] += 1;
        }
    }
    let (mut q, mut head): (Vec<usize>, usize) = ((0..n).filter(|&i| deg[i] == 0).collect(), 0);
    while let Some(&v) = q.get(head) {
        head += 1;
        for &u in &rev[v] {
            deg[u] = deg[u].saturating_sub(1);
            if deg[u] == 0 {
                q.push(u);
            }
        }
    }
    if head == n {
        return None;
    }
    let cyc = extract_cycle_indices(&deps, &deg, |a, b| tables[a].id.cmp(&tables[b].id));
    Some(cyc.into_iter().map(|i| tables[i].id.clone()).collect())
}
/// Выполняет семантические проверки `SmartTable` поверх `SmartTable::validate()`.
pub(crate) fn validate_table_structure(
    t: &SmartTable,
    cl: &OntologyClosure,
    errs: &mut Vec<TypeError>,
) {
    let tid = t.id.as_str();
    let push = |es: &mut Vec<TypeError>, e| {
        if es.len() < MAX_TYPECHECK_ERRORS {
            es.push(e);
        }
    };
    let bad = |es: &mut Vec<TypeError>, reason: String| {
        let table_id = tid.to_owned();
        push(es, TypeError::InvalidTableDefinition { table_id, reason });
    };
    let chk_scope = |es: &mut Vec<TypeError>, lbl: &str, name: &str, sc: &OntologyScope| {
        for &c in sc.include_classes.iter().chain(&sc.exclude_classes) {
            if cl.ancestors_of(c).is_none() {
                push(es, TypeError::UnknownClass(c));
            }
        }
        if scope_is_empty(sc, cl) {
            bad(es, format!("пустая область {lbl} `{name}`"));
        }
    };
    let chk_cell = |es: &mut Vec<TypeError>, cell: &CellValue| match cell {
        CellValue::Value(LiteralValue::Class(c)) if cl.ancestors_of(*c).is_none() => {
            push(es, TypeError::UnknownClass(*c));
        }
        CellValue::Range { unit, .. } if !matches!(&t.output_type, PropertyType::Range { quantity: q, .. } if unit.is_none_or(|u| u.is_compatible_with(*q))) =>
        {
            let k = prop_type_kind_name(&t.output_type);
            bad(
                es,
                format!("ячейка Range требует PropertyType::Range, получено {k}"),
            );
        }
        _ => {}
    };
    let enum_sets: Vec<Option<HashSet<&str>>> = t
        .axes
        .iter()
        .map(|ax| match &ax.domain {
            TableDomain::Ontology(sc) => {
                chk_scope(errs, "Ontology-оси", &ax.name, sc);
                None
            }
            TableDomain::EnumSet { values } => Some(values.iter().map(String::as_str).collect()),
            _ => None,
        })
        .collect();
    for entry in &t.entries {
        if errs.len() >= MAX_TYPECHECK_ERRORS {
            break;
        }
        for ((key, ax), set) in entry.keys.iter().zip(&t.axes).zip(&enum_sets) {
            match (key, set) {
                (AxisKey::Exact(LiteralValue::Enum(s) | LiteralValue::String(s)), Some(hs))
                    if !hs.contains(s.as_str()) =>
                {
                    let ax_name = &ax.name;
                    bad(
                        errs,
                        format!("значение ячейки отсутствует в домене EnumSet оси `{ax_name}`"),
                    );
                }
                (AxisKey::Exact(LiteralValue::Class(c)), _) if cl.ancestors_of(*c).is_none() => {
                    push(errs, TypeError::UnknownClass(*c));
                }
                (AxisKey::OntologyScope(sc), _) => {
                    chk_scope(errs, "ключа OntologyScope на оси", &ax.name, sc);
                }
                _ => {}
            }
        }
        chk_cell(errs, &entry.cell);
    }
    for m in &t.modifiers {
        if errs.len() >= MAX_TYPECHECK_ERRORS {
            break;
        }
        if let ModifierOp::OverrideCell(cell) = &m.op {
            chk_cell(errs, cell);
        }
    }
}
