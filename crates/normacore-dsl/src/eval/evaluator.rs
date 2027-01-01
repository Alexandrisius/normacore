//! Трёхзначный оценщик выражений `Expr` (`K_3 + Err`) и агрегаций `Expr::Aggregate`.
//!
//! Обеспечивает семантическое тождество `Rust VM == Z3` (`ExactRational`, `SI`, `DRT-Full`)
//! со сквозным бюджетом шагов `EvalBudget` и `Fail-Closed` проверкой литералов.

use std::collections::HashMap;

use normacore_core::{
    ClimateParameterClass as Cpc, EntityId, ExactRational, Jurisdiction as Jur,
    LifecycleScope as Lc, PhysicalQuantity as Pq, PropId, UnitOfMeasure as Uom,
};

use crate::eval::context::EvalContext;
use crate::eval::ops::{
    canonicalize_group_key, check_rv_invariants, eval_binary, eval_eq_literal, eval_in_range,
    eval_literal, eval_round, eval_unary, step_num_agg, tm_err, to_bool, validate_literal_rt,
};
use crate::eval::value::{
    EvalBudget, EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv, eval_and, eval_implies, eval_or,
};
use crate::ir::limits::sanitize_error_snippet;
use crate::ir::{
    AggregateOp as Ao, Expr, MAX_EXPR_DEPTH, MAX_IDENTIFIER_LEN, ProjectContextField as Pcf,
    SiteContextField as Scf, TableEvalOutcome as Teo,
};

/// Санитизирует и усекает строковый идентификатор перед помещением в `EvalError`.
fn san(raw: &str) -> String {
    sanitize_error_snippet(raw, MAX_IDENTIFIER_LEN)
}
/// Внутренний кортеж параметров агрегата (`op`, имя переменной, фильтр, тело).
type AggSpec<'a> = (Ao, &'a str, Option<&'a Expr>, Option<&'a Expr>);
/// Стековая заимствованная область видимости переменных `Aggregate` (0 heap-аллокаций).
#[derive(Clone, Copy)]
pub(crate) enum VarEnv<'a> {
    Empty,
    Map(&'a HashMap<String, EntityId>),
    Bind(&'a str, EntityId, &'a Self),
}
impl VarEnv<'_> {
    /// Ищет привязку переменной по цепочке вложенных областей `Aggregate`.
    fn get(mut self, name: &str) -> Option<EntityId> {
        loop {
            match self {
                Self::Empty => return None,
                Self::Map(m) => return m.get(name).copied(),
                Self::Bind(n, id, _) if n == name => return Some(id),
                Self::Bind(_, _, parent) => self = *parent,
            }
        }
    }
}
/// Компактная связка `(entity, vars, ctx)` для рекурсивного обхода выражений `Expr`.
#[derive(Clone, Copy)]
struct ExprEnv<'a>(EntityId, VarEnv<'a>, &'a dyn EvalContext);
impl ExprEnv<'_> {
    /// Рекурсивно оценивает подвыражение на глубине `depth` со сквозным `EvalBudget`.
    fn eval(self, expr: &Expr, depth: usize, budget: &mut EvalBudget) -> Ev<Rv> {
        eval_expr_inner(expr, self, depth, budget)
    }
}
/// Оценивает срез элементов с приоритетом `Err > Missing`.
fn eval_list<I, T>(items: &[I], mut f: impl FnMut(&I) -> Ev<T>) -> Ev<Vec<T>> {
    let (mut out, mut miss) = (Vec::with_capacity(items.len()), false);
    for item in items {
        match f(item) {
            Ev::Err(e) => return Ev::Err(e),
            Ev::Missing => miss = true,
            Ev::Ok(v) => out.push(v),
        }
    }
    if miss { Ev::Missing } else { Ev::Ok(out) }
}
/// Оценивает выражение `Core IR` на сущности `entity` со стандартным `EvalBudget`.
#[must_use]
pub fn evaluate_expr(expr: &Expr, entity: EntityId, ctx: &dyn EvalContext) -> Ev<Rv> {
    evaluate_expr_with_budget_no_vars(expr, entity, ctx, 1, &mut EvalBudget::default())
}
/// Оценивает выражение `Core IR` с картой переменных `vars` и стандартным `EvalBudget`.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn evaluate_expr_with_vars(
    expr: &Expr,
    entity: EntityId,
    vars: &HashMap<String, EntityId>,
    ctx: &dyn EvalContext,
    depth: usize,
) -> Ev<Rv> {
    evaluate_expr_with_budget(expr, entity, vars, ctx, depth, &mut EvalBudget::default())
}
/// Оценивает выражение `Core IR` со сквозным `EvalBudget` и контролем глубины `MAX_EXPR_DEPTH`.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn evaluate_expr_with_budget(
    expr: &Expr,
    entity: EntityId,
    vars: &HashMap<String, EntityId>,
    ctx: &dyn EvalContext,
    depth: usize,
    budget: &mut EvalBudget,
) -> Ev<Rv> {
    eval_expr_inner(expr, ExprEnv(entity, VarEnv::Map(vars), ctx), depth, budget)
}
/// Оценивает выражение `Core IR` без таблицы переменных и без аллокации `HashMap`.
pub(crate) fn evaluate_expr_with_budget_no_vars(
    expr: &Expr,
    entity: EntityId,
    ctx: &dyn EvalContext,
    depth: usize,
    budget: &mut EvalBudget,
) -> Ev<Rv> {
    eval_expr_inner(expr, ExprEnv(entity, VarEnv::Empty, ctx), depth, budget)
}
/// Внутренний рекурсивный оценщик `Expr` в строгой алгебре `K_3 + Err`.
fn eval_expr_inner(expr: &Expr, env: ExprEnv<'_>, depth: usize, budget: &mut EvalBudget) -> Ev<Rv> {
    if let Err(e) = budget.consume() {
        return Ev::Err(e);
    }
    let max = MAX_EXPR_DEPTH;
    if depth > max {
        return Ev::Err(Ee::MaxDepthExceeded { max });
    }
    let (entity, ctx, next) = (env.0, env.2, depth + 1);
    match expr {
        Expr::Literal(lit) => eval_literal(lit).map_or_else(Ev::Err, Ev::Ok),
        Expr::SelfProp(p) => ctx.get_prop(entity, *p),
        Expr::SelfClass => ctx.entity_class(entity).map(Rv::Class),
        Expr::VarProp { var, prop } => env.1.get(var).map_or_else(
            || Ev::Err(Ee::UnboundVariable(san(var))),
            |eid| ctx.get_prop(eid, *prop),
        ),
        Expr::RelatedProp { relation: r, prop } => match ctx.related_entities(entity, *r) {
            Ev::Err(e) => Ev::Err(e),
            Ev::Missing => Ev::Missing,
            Ev::Ok(v) => match *v.as_slice() {
                [] => Ev::Missing,
                [t] => ctx.get_prop(t, *prop),
                _ => Ev::Err(Ee::AmbiguousRelatedEntity {
                    relation: *r,
                    count: v.len(),
                }),
            },
        },
        Expr::ProjectField(f) => eval_project_field(*f, ctx),
        Expr::SiteField(f) => eval_site_field(*f, ctx),
        Expr::HasRole(r) => ctx.has_role(entity, *r).map(Rv::Bool),
        Expr::IsClass(c) => ctx.has_class(entity, *c).map(Rv::Bool),
        Expr::Unary { op, expr: s } => eval_unary(*op, env.eval(s, next, budget)),
        Expr::Binary { op, left, right } => {
            let l = env.eval(left, next, budget);
            eval_binary(*op, l, env.eval(right, next, budget))
        }
        Expr::Round {
            expr: s,
            step,
            unit: u,
            mode: m,
        } => eval_round(env.eval(s, next, budget), step, *u, *m),
        Expr::If {
            cond: c,
            then_branch: t,
            else_branch: e,
        } => match to_bool(env.eval(c, next, budget), "if") {
            Ev::Ok(true) => env.eval(t, next, budget),
            Ev::Ok(false) => env.eval(e, next, budget),
            Ev::Missing => Ev::Missing,
            Ev::Err(err) => Ev::Err(err),
        },
        Expr::InRange {
            expr: s,
            min,
            max,
            inclusive_min: i0,
            inclusive_max: i1,
        } => {
            let (v, lo) = (env.eval(s, next, budget), env.eval(min, next, budget));
            eval_in_range(v, lo, env.eval(max, next, budget), *i0, *i1)
        }
        Expr::InSet { expr: s, values } => {
            let v = match env.eval(s, next, budget) {
                Ev::Err(e) => return Ev::Err(e),
                Ev::Missing => None,
                Ev::Ok(rv) => match check_rv_invariants(&rv) {
                    Ok(()) => Some(rv),
                    Err(e) => return Ev::Err(e),
                },
            };
            let mut acc = Ev::Ok(false);
            for lit in values {
                if let Err(e) = budget.consume() {
                    return Ev::Err(e);
                }
                let eq = v.as_ref().map_or_else(
                    || validate_literal_rt(lit).map_or_else(Ev::Err, |()| Ev::Missing),
                    |x| eval_eq_literal(x, lit).map_or_else(Ev::Err, Ev::Ok),
                );
                acc = eval_or(acc, eq);
                if acc.is_err() {
                    break;
                }
            }
            acc.map(Rv::Bool)
        }
        Expr::TableLookup { table_id, args } => {
            match eval_table_call(table_id, args, entity, env.1, ctx, next, budget) {
                Ev::Ok(Teo::Value(v)) => Ev::Ok(v),
                Ev::Ok(_) => Ev::Err(Ee::NonScalarTableLookup(san(table_id))),
                Ev::Missing => Ev::Missing,
                Ev::Err(e) => Ev::Err(e),
            }
        }
        Expr::Aggregate {
            op,
            var,
            target_scope: ts,
            via_relation: vr,
            agg_scope: sc,
            group_by: gb,
            filter,
            body,
            result_unit: ru,
        } => {
            if gb.is_some() && !matches!(op, Ao::All | Ao::Any) {
                return Ev::Err(Ee::InvalidGroupByAggregate);
            }
            let ents = match ctx.aggregate_entities(entity, ts, *vr, *sc) {
                Ev::Ok(v) => v,
                Ev::Missing => return Ev::Missing,
                Ev::Err(e) => return Ev::Err(e),
            };
            let spec = (*op, var.as_str(), filter.as_deref(), body.as_deref());
            match *gb {
                Some(g) => eval_grouped_agg(spec, g, &ents, env, next, budget),
                None => eval_agg_slice(spec, *ru, &ents, env, next, budget),
            }
        }
        Expr::SpatialCall {
            predicate: p,
            locality: l,
            target_scope: ts,
            params,
        } => match eval_list(params, |(k, pe)| {
            env.eval(pe, next, budget).map(|v| (k.clone(), v))
        }) {
            Ev::Ok(out) => ctx.eval_spatial(entity, *p, *l, ts.as_ref(), &out),
            Ev::Missing => Ev::Missing,
            Ev::Err(e) => Ev::Err(e),
        },
    }
}
/// Вычисляет аргументы и вызывает `SmartTable` с приоритетом `Err > Missing` и сквозным `EvalBudget`.
pub(crate) fn eval_table_call(
    table_id: &str,
    args: &[Expr],
    entity: EntityId,
    vars: VarEnv<'_>,
    ctx: &dyn EvalContext,
    depth: usize,
    budget: &mut EvalBudget,
) -> Ev<Teo> {
    let Some(tbl) = ctx.get_table(table_id) else {
        return Ev::Err(Ee::UnknownTable(san(table_id)));
    };
    let mut cb = |e: &Expr, d, b: &mut EvalBudget| ExprEnv(entity, vars, ctx).eval(e, d, b);
    match eval_list(args, |a| cb(a, depth, budget)) {
        Ev::Ok(arg_vals) => {
            let cl = ctx.ontology_closure();
            crate::tables::evaluate_table_with_budget(tbl, &arg_vals, cl, &mut cb, depth, budget)
        }
        Ev::Missing => Ev::Missing,
        Ev::Err(e) => Ev::Err(e),
    }
}
/// Читает поле нормативного контекста проекта `ProjectContextData`.
fn eval_project_field(f: Pcf, ctx: &dyn EvalContext) -> Ev<Rv> {
    let p = ctx.project_context();
    let en = |s: &str| Rv::Enum(s.to_owned());
    let is_a = p.climate_param_class == Cpc::ClassA;
    Ev::Ok(match f {
        Pcf::Jurisdiction => en(match p.jurisdiction {
            Jur::By => "BY",
            Jur::Ru => "RU",
            Jur::Eaeu => "EAEU",
        }),
        Pcf::ClimateRegion => Rv::String(p.climate_region.clone()),
        Pcf::ClimateParamClass => en(if is_a { "CLASS_A" } else { "CLASS_B" }),
        Pcf::LatitudeDeg => Rv::quantity(p.latitude_deg.clone(), Uom::Degree),
        Pcf::WindRegion => Rv::String(p.wind_region.clone()),
        Pcf::SnowRegion => Rv::String(p.snow_region.clone()),
        Pcf::SeismicIntensity => Rv::Int(i64::from(p.seismic_intensity)),
        Pcf::DesignStage => Rv::String(p.design_stage.clone()),
        Pcf::LifecycleScope => en(match p.lifecycle_scope {
            Lc::NewBuild => "NEW_BUILD",
            Lc::Reconstruction => "RECONSTRUCTION",
            Lc::Overhaul => "OVERHAUL",
        }),
        Pcf::RegulatoryBaselineDate => Rv::Date(p.regulatory_baseline_date),
    })
}
/// Читает поле контекста площадки `SiteContextData`.
fn eval_site_field(f: Scf, ctx: &dyn EvalContext) -> Ev<Rv> {
    let s = ctx.site_context();
    match f {
        Scf::SiteId => Ev::Ok(Rv::String(s.site_id.clone())),
        Scf::MinNeighborDistanceM => s
            .min_neighbor_distance()
            .map_or(Ev::Missing, |d| Ev::Ok(Rv::quantity(d.clone(), Uom::Meter))),
        Scf::NeighborCount => i64::try_from(s.neighbors.len())
            .map_or(Ev::Err(Ee::IntOverflow), |n| Ev::Ok(Rv::Int(n))),
        Scf::HasFireLanes => Ev::Ok(Rv::Bool(s.has_fire_lanes)),
        Scf::HasShadingBuildings => Ev::Ok(Rv::Bool(s.has_shading_buildings)),
    }
}
/// Вычисляет групповой логический агрегат `All`/`Any` с `group_by` в строгой алгебре `K_3 + Err`.
fn eval_grouped_agg(
    (op, var, filter, body): AggSpec<'_>,
    gp: PropId,
    ents: &[EntityId],
    env: ExprEnv<'_>,
    depth: usize,
    b: &mut EvalBudget,
) -> Ev<Rv> {
    // Битовые флаги известной группы `Any`: заведомо непуста, истинна, возможны `true`/`false`.
    let (g_def, g_ok_t, g_pos_t, g_pos_f) = (1u8, 2u8, 4u8, 8u8);
    let Some(be) = body else {
        return Ev::Err(tm_err("aggregate", format!("нет body для {op:?}")));
    };
    let eval_b = |eid, e: &Expr, op_name, bg: &mut EvalBudget| -> Ev<bool> {
        bg.consume().map_or_else(Ev::Err, |()| {
            let sub = ExprEnv(env.0, VarEnv::Bind(var, eid, &env.1), env.2);
            to_bool(sub.eval(e, depth, bg), op_name)
        })
    };
    let (mut all_acc, mut groups) = (Ev::Ok(true), HashMap::<Rv, u8>::new());
    let (mut orphan_true, mut orphan_def_false, mut orphan_may_fail) = (0usize, false, false);
    for &eid in ents {
        let f_def = match filter.map(|f| eval_b(eid, f, "aggregate.filter", b)) {
            Some(Ev::Err(e)) => return Ev::Err(e),
            Some(Ev::Ok(false)) => continue,
            Some(Ev::Missing) => false,
            None | Some(Ev::Ok(true)) => true,
        };
        if let Err(e) = b.consume() {
            return Ev::Err(e);
        }
        let key = match env.2.get_prop(eid, gp) {
            Ev::Err(e) => return Ev::Err(e),
            Ev::Missing => None,
            Ev::Ok(kv) => match canonicalize_group_key(kv) {
                Ok(k) => Some(k),
                Err(e) => return Ev::Err(e),
            },
        };
        let bv_opt = match eval_b(eid, be, "aggregate.bool", b) {
            Ev::Err(e) => return Ev::Err(e),
            Ev::Ok(v) => Some(v),
            Ev::Missing => None,
        };
        if op == Ao::All {
            let mut step = bv_opt.map_or(Ev::Missing, Ev::Ok);
            if !f_def {
                step = eval_implies(Ev::Missing, step);
            }
            all_acc = eval_and(all_acc, step);
        } else if let Some(k) = key {
            *groups.entry(k).or_insert(0) |= match (f_def, bv_opt) {
                (true, Some(true)) => g_def | g_ok_t,
                (true, None) => g_def | g_pos_t,
                (true, Some(false)) => g_def,
                (false, Some(true)) => g_pos_t,
                (false, None) => g_pos_t | g_pos_f,
                (false, Some(false)) => g_pos_f,
            };
        } else {
            orphan_true += usize::from(bv_opt != Some(false));
            orphan_def_false |= f_def && bv_opt == Some(false);
            orphan_may_fail |= bv_opt != Some(true);
        }
    }
    if op == Ao::All {
        return all_acc.map(Rv::Bool);
    }
    let (mut must_rescue, mut any_can_true, mut known_unc) = (0usize, false, false);
    for &g in groups.values() {
        let (def, ok_t, pos_t) = (g & g_def != 0, g & g_ok_t != 0, g & g_pos_t != 0);
        must_rescue += usize::from(def && !ok_t && !pos_t);
        any_can_true |= ok_t || pos_t;
        known_unc |= !ok_t && (def || g & g_pos_f != 0);
    }
    if must_rescue > orphan_true || (orphan_def_false && orphan_true == 0 && !any_can_true) {
        Ev::Ok(Rv::Bool(false))
    } else if must_rescue == 0 && !known_unc && !orphan_may_fail {
        Ev::Ok(Rv::Bool(true))
    } else {
        Ev::Missing
    }
}
/// Выполняет коммутативную `K_3 + Err` свёртку агрегата по срезу сущностей со списанием `EvalBudget`.
fn eval_agg_slice(
    (op, var, filter, body): AggSpec<'_>,
    ru: Option<Uom>,
    ents: &[EntityId],
    env: ExprEnv<'_>,
    depth: usize,
    b: &mut EvalBudget,
) -> Ev<Rv> {
    if op == Ao::Sum && ru.is_some_and(|u| u.quantity() == Pq::Temperature) {
        return Ev::Err(Ee::InvalidTemperatureOp("sum"));
    }
    if op == Ao::Count && filter.is_none() {
        return b
            .consume_units(ents.len())
            .and_then(|()| i64::try_from(ents.len()).map_err(|_| Ee::IntOverflow))
            .map_or_else(Ev::Err, |n| Ev::Ok(Rv::Int(n)));
    }
    let (mut bacc, mut cnt, mut vacc, mut miss) = (Ev::Ok(op == Ao::All), 0usize, None, false);
    for &eid in ents {
        if let Err(e) = b.consume() {
            return Ev::Err(e);
        }
        let sub = ExprEnv(env.0, VarEnv::Bind(var, eid, &env.1), env.2);
        let fmiss = match filter.map(|f| to_bool(sub.eval(f, depth, b), "aggregate.filter")) {
            Some(Ev::Err(e)) => return Ev::Err(e),
            Some(Ev::Ok(false)) => continue,
            Some(Ev::Missing) if matches!(op, Ao::All | Ao::Any) => true,
            Some(Ev::Missing) => {
                miss = true;
                continue;
            }
            None | Some(Ev::Ok(true)) => false,
        };
        if op == Ao::Count {
            cnt += 1;
            continue;
        }
        let Some(be) = body else {
            return Ev::Err(tm_err("aggregate", format!("нет body для {op:?}")));
        };
        match (op, sub.eval(be, depth, b)) {
            (Ao::All | Ao::Any, bv) => {
                let bv = to_bool(bv, "aggregate.bool");
                bacc = match (op, fmiss) {
                    (Ao::All, true) => eval_and(bacc, eval_implies(Ev::Missing, bv)),
                    (Ao::All, false) => eval_and(bacc, bv),
                    (_, true) => eval_or(bacc, eval_and(Ev::Missing, bv)),
                    (_, false) => eval_or(bacc, bv),
                };
                if bacc.is_err() {
                    break;
                }
            }
            (_, Ev::Err(e)) => return Ev::Err(e),
            (_, Ev::Missing) => miss = true,
            (_, Ev::Ok(v)) => match step_num_agg(op, vacc, v) {
                Ok(u) => vacc = Some(u),
                Err(e) => return Ev::Err(e),
            },
        }
    }
    match op {
        Ao::All | Ao::Any => bacc.map(Rv::Bool),
        _ if miss => Ev::Missing,
        Ao::Count => i64::try_from(cnt).map_or(Ev::Err(Ee::IntOverflow), |n| Ev::Ok(Rv::Int(n))),
        Ao::Sum => {
            Ev::Ok(vacc.unwrap_or_else(|| {
                ru.map_or(Rv::Int(0), |u| Rv::quantity(ExactRational::zero(), u))
            }))
        }
        Ao::Min | Ao::Max => vacc.map_or(Ev::Missing, Ev::Ok),
    }
}
