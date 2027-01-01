//! Трёхзначный оценщик выражений `Expr` (`K_3 + Err`) и вызовов `SmartTables`.
//!
//! Обеспечивает семантическое тождество `Rust VM == Z3` (`ExactRational`, `SI`, `DRT-Full`)
//! со сквозным бюджетом шагов `EvalBudget`, стековым zero-alloc `VarEnv` и `Fail-Closed` проверками.

use std::collections::HashMap;

use normacore_core::{
    ClimateParameterClass as Cpc, EntityId, ExactRational, Jurisdiction as Jur,
    LifecycleScope as Lc, PropertyType, UnitOfMeasure as Uom,
};

use crate::eval::agg::{eval_agg_slice, eval_grouped_agg, validate_agg_header_rt};
use crate::eval::cmp::{eval_eq_literal, eval_in_range};
use crate::eval::context::EvalContext;
use crate::eval::ops::{
    check_rv_invariants, eval_binary, eval_literal, eval_round, eval_unary, tm_err, to_bool,
    validate_literal_rt,
};
use crate::eval::value::{EvalBudget, EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv, eval_or};
use crate::ir::limits::sanitize_error_snippet;
use crate::ir::{
    Expr, MAX_EXPR_DEPTH, MAX_IDENTIFIER_LEN, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES,
    ProjectContextField as Pcf, SiteContextField as Scf, SpatialPredicateKind,
    TableEvalOutcome as Teo,
};
use crate::tables::axis_ops::check_rational_bits;
use crate::tables::eval::validate_axis_arg_type;

/// Санитизирует и усекает строковый идентификатор перед помещением в `EvalError`.
fn san(raw: &str) -> String {
    sanitize_error_snippet(raw, MAX_IDENTIFIER_LEN)
}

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
pub(crate) struct ExprEnv<'a>(
    pub(crate) EntityId,
    pub(crate) VarEnv<'a>,
    pub(crate) &'a dyn EvalContext,
);

impl ExprEnv<'_> {
    /// Рекурсивно оценивает подвыражение на глубине `depth` со сквозным `EvalBudget`.
    pub(crate) fn eval(self, expr: &Expr, depth: usize, budget: &mut EvalBudget) -> Ev<Rv> {
        eval_expr_inner(expr, self, depth, budget)
    }
}

/// Проверяет инварианты `(quantity, unit)` и битность `RuntimeValue` на границе `EvalContext`.
fn checked_ctx_rv(v: Ev<Rv>) -> Ev<Rv> {
    match v {
        Ev::Ok(rv) => match check_rv_invariants(&rv) {
            Ok(()) => Ev::Ok(rv),
            Err(e) => Ev::Err(e),
        },
        other => other,
    }
}

/// Проверяет результат 3D-оракула `ctx.eval_spatial` на инварианты и контракт `return_type()`.
fn validate_spatial_return(pred: SpatialPredicateKind, v: Ev<Rv>) -> Ev<Rv> {
    let v = checked_ctx_rv(v);
    let Ev::Ok(rv) = v else {
        return v;
    };
    let ok = match pred.return_type() {
        PropertyType::ScalarBool => matches!(rv, Rv::Bool(_)),
        PropertyType::ScalarQuantity { quantity, .. } => {
            matches!(rv, Rv::Quantity { quantity: q, .. } if q == quantity)
        }
        _ => false,
    };
    if ok {
        Ev::Ok(rv)
    } else {
        Ev::Err(tm_err(
            "spatial_call",
            format!("предикат {pred:?} не может вернуть {}", rv.kind_name()),
        ))
    }
}

/// Вычисляет параметры `Expr::SpatialCall` с проверкой лимита, инвариантов, `Err > Missing` и OOM.
fn eval_spatial_params(
    params: &[(String, Expr)],
    env: ExprEnv<'_>,
    depth: usize,
    budget: &mut EvalBudget,
) -> Ev<Vec<(String, Rv)>> {
    if params.len() > MAX_SPATIAL_PARAMS {
        return Ev::Err(tm_err("spatial_params", "превышен MAX_SPATIAL_PARAMS"));
    }
    let cap = params.len().min(budget.remaining());
    let (mut out, mut miss) = (Vec::with_capacity(cap), false);
    for (k, pe) in params {
        match env.eval(pe, depth, budget) {
            Ev::Err(e) => return Ev::Err(e),
            Ev::Missing => miss = true,
            Ev::Ok(v) => {
                if let Err(e) = check_rv_invariants(&v) {
                    return Ev::Err(e);
                }
                if !miss {
                    out.push((k.clone(), v));
                }
            }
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
        Expr::SelfProp(p) => checked_ctx_rv(ctx.get_prop(entity, *p)),
        Expr::SelfClass => ctx.entity_class(entity).map(Rv::Class),
        Expr::VarProp { var, prop } => env.1.get(var).map_or_else(
            || Ev::Err(Ee::UnboundVariable(san(var))),
            |eid| checked_ctx_rv(ctx.get_prop(eid, *prop)),
        ),
        Expr::RelatedProp { relation: r, prop } => match ctx.related_entities(entity, *r) {
            Ev::Err(e) => Ev::Err(e),
            Ev::Missing => Ev::Missing,
            Ev::Ok(v) => match *v.as_slice() {
                [] => Ev::Missing,
                [t] => checked_ctx_rv(ctx.get_prop(t, *prop)),
                _ => Ev::Err(Ee::AmbiguousRelatedEntity {
                    relation: *r,
                    count: v.len(),
                }),
            },
        },
        Expr::ProjectField(f) => eval_project_field(*f, ctx),
        Expr::SiteField(f) => eval_site_field(*f, ctx, budget),
        Expr::HasRole(r) => ctx.has_role(entity, *r).map(Rv::Bool),
        Expr::IsClass(c) => ctx.has_class(entity, *c).map(Rv::Bool),
        Expr::Unary { op, expr: s } => eval_unary(*op, env.eval(s, next, budget)),
        Expr::Binary { op, left, right } => {
            let l = env.eval(left, next, budget);
            if l.is_err() {
                return l;
            }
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
            let v = env.eval(s, next, budget);
            if v.is_err() {
                return v;
            }
            let lo = env.eval(min, next, budget);
            if lo.is_err() {
                return lo;
            }
            let hi = env.eval(max, next, budget);
            if hi.is_err() {
                return hi;
            }
            eval_in_range(v, lo, hi, *i0, *i1)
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
            if let Err(e) = validate_agg_header_rt(*op, gb.is_some(), body.is_some(), *ru) {
                return Ev::Err(e);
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
        } => match eval_spatial_params(params, env, next, budget) {
            Ev::Ok(out) => {
                validate_spatial_return(*p, ctx.eval_spatial(entity, *p, *l, ts.as_ref(), &out))
            }
            Ev::Missing => Ev::Missing,
            Ev::Err(e) => Ev::Err(e),
        },
    }
}

/// Вычисляет аргументы на стеке (`0` heap-аллокаций) и вызывает `SmartTable` со сквозным `EvalBudget`.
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
    if args.len() != tbl.axes.len() {
        return Ev::Err(Ee::WrongTableArity {
            table_id: san(&tbl.id),
            expected: tbl.axes.len(),
            actual: args.len(),
        });
    }
    if tbl.axes.len() > MAX_TABLE_AXES {
        return Ev::Err(tm_err("table_axes", "превышен MAX_TABLE_AXES"));
    }
    let cl = ctx.ontology_closure();
    let safe_id = || san(&tbl.id);
    let mut cb = |e: &Expr, d, b: &mut EvalBudget| ExprEnv(entity, vars, ctx).eval(e, d, b);
    let mut buf: [Rv; MAX_TABLE_AXES] = std::array::from_fn(|_| Rv::Bool(false));
    let mut miss = false;
    for (idx, arg) in args.iter().enumerate() {
        match cb(arg, depth, budget) {
            Ev::Err(e) => return Ev::Err(e),
            Ev::Missing => {
                if !miss {
                    let tid = safe_id();
                    for (prev_i, prev_v) in buf[..idx].iter().enumerate() {
                        if let Err(e) = validate_axis_arg_type(&tid, &tbl.axes[prev_i], prev_v, cl)
                        {
                            return Ev::Err(e);
                        }
                    }
                    miss = true;
                }
            }
            Ev::Ok(v) => {
                if let Err(e) = check_rv_invariants(&v) {
                    return Ev::Err(e);
                }
                if miss {
                    let tid = safe_id();
                    if let Err(e) = validate_axis_arg_type(&tid, &tbl.axes[idx], &v, cl) {
                        return Ev::Err(e);
                    }
                } else {
                    buf[idx] = v;
                }
            }
        }
    }
    if miss {
        return Ev::Missing;
    }
    crate::tables::evaluate_table_with_budget(tbl, &buf[..args.len()], cl, &mut cb, depth, budget)
}

/// Читает поле нормативного контекста проекта `ProjectContextData` с проверкой битности.
fn eval_project_field(f: Pcf, ctx: &dyn EvalContext) -> Ev<Rv> {
    let p = ctx.project_context();
    let en = |s: &str| Rv::Enum(s.to_owned());
    let is_a = p.climate_param_class == Cpc::ClassA;
    match f {
        Pcf::Jurisdiction => Ev::Ok(en(match p.jurisdiction {
            Jur::By => "BY",
            Jur::Ru => "RU",
            Jur::Eaeu => "EAEU",
        })),
        Pcf::ClimateRegion => Ev::Ok(Rv::String(p.climate_region.clone())),
        Pcf::ClimateParamClass => Ev::Ok(en(if is_a { "CLASS_A" } else { "CLASS_B" })),
        Pcf::LatitudeDeg => match check_rational_bits(&p.latitude_deg) {
            Ok(()) => Ev::Ok(Rv::quantity(p.latitude_deg.clone(), Uom::Degree)),
            Err(e) => Ev::Err(e),
        },
        Pcf::WindRegion => Ev::Ok(Rv::String(p.wind_region.clone())),
        Pcf::SnowRegion => Ev::Ok(Rv::String(p.snow_region.clone())),
        Pcf::SeismicIntensity => Ev::Ok(Rv::Int(i64::from(p.seismic_intensity))),
        Pcf::DesignStage => Ev::Ok(Rv::String(p.design_stage.clone())),
        Pcf::LifecycleScope => Ev::Ok(en(match p.lifecycle_scope {
            Lc::NewBuild => "NEW_BUILD",
            Lc::Reconstruction => "RECONSTRUCTION",
            Lc::Overhaul => "OVERHAUL",
        })),
        Pcf::RegulatoryBaselineDate => Ev::Ok(Rv::Date(p.regulatory_baseline_date)),
    }
}

/// Читает поле контекста площадки `SiteContextData` со списанием `EvalBudget` и проверкой битности.
fn eval_site_field(f: Scf, ctx: &dyn EvalContext, budget: &mut EvalBudget) -> Ev<Rv> {
    let s = ctx.site_context();
    match f {
        Scf::SiteId => Ev::Ok(Rv::String(s.site_id.clone())),
        Scf::MinNeighborDistanceM => {
            if let Err(e) = budget.consume_units(s.neighbors.len() / 64) {
                return Ev::Err(e);
            }
            let mut best: Option<&ExactRational> = None;
            for n in &s.neighbors {
                if let Err(e) = check_rational_bits(&n.distance_m) {
                    return Ev::Err(e);
                }
                if best.is_none_or(|cur| n.distance_m < *cur) {
                    best = Some(&n.distance_m);
                }
            }
            best.map_or(Ev::Missing, |d| Ev::Ok(Rv::quantity(d.clone(), Uom::Meter)))
        }
        Scf::NeighborCount => i64::try_from(s.neighbors.len())
            .map_or(Ev::Err(Ee::IntOverflow), |n| Ev::Ok(Rv::Int(n))),
        Scf::HasFireLanes => Ev::Ok(Rv::Bool(s.has_fire_lanes)),
        Scf::HasShadingBuildings => Ev::Ok(Rv::Bool(s.has_shading_buildings)),
    }
}
