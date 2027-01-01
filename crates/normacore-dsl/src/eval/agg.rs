//! Оценка агрегаций `Expr::Aggregate` (плоских и с `group_by`) в строгой алгебре `K_3 + Err`.

use std::collections::HashMap;

use normacore_core::{
    EntityId, ExactRational, PhysicalQuantity as Pq, PropId, UnitOfMeasure as Uom,
};

use crate::eval::cmp::step_num_agg;
use crate::eval::evaluator::{ExprEnv, VarEnv};
use crate::eval::ops::{canonicalize_group_key, tm_err, to_bool};
use crate::eval::value::{
    EvalBudget, EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv, eval_and, eval_implies, eval_or,
};
use crate::ir::{AggregateOp as Ao, Expr};

/// Внутренний кортеж параметров агрегата (`op`, имя переменной, фильтр, тело).
pub(crate) type AggSpec<'a> = (Ao, &'a str, Option<&'a Expr>, Option<&'a Expr>);

/// Валидирует заголовок `Expr::Aggregate` в рантайме до выборки сущностей (`Fail-Closed`).
pub(crate) fn validate_agg_header_rt(
    op: Ao,
    has_group_by: bool,
    has_body: bool,
    ru: Option<Uom>,
) -> Result<(), Ee> {
    if has_group_by && !matches!(op, Ao::All | Ao::Any) {
        return Err(Ee::InvalidGroupByAggregate);
    }
    if op == Ao::Count && has_body {
        return Err(tm_err("aggregate", "агрегат Count не принимает body"));
    }
    if op != Ao::Count && !has_body {
        return Err(tm_err("aggregate", format!("нет body для {op:?}")));
    }
    if op != Ao::Sum && ru.is_some() {
        return Err(tm_err("aggregate", "result_unit допустим только для Sum"));
    }
    if op == Ao::Sum && ru.is_some_and(|u| u.quantity() == Pq::Temperature) {
        return Err(Ee::InvalidTemperatureOp("sum"));
    }
    Ok(())
}

/// Вычисляет групповой логический агрегат `All`/`Any` с `group_by` в строгой алгебре `K_3 + Err`.
///
/// Для `Any + group_by` используется семантика открытого 3-tag домена ключей `DRT-Full`
/// (без предположения конечности домена вроде 2-значного `ScalarBool`), что должно
/// тождественно воспроизводиться SMT-кодером `normacore-formal` (инвариант I9).
pub(crate) fn eval_grouped_agg(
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
pub(crate) fn eval_agg_slice(
    (op, var, filter, body): AggSpec<'_>,
    ru: Option<Uom>,
    ents: &[EntityId],
    env: ExprEnv<'_>,
    depth: usize,
    b: &mut EvalBudget,
) -> Ev<Rv> {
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
            (_, Ev::Ok(v)) => match step_num_agg(op, ru, vacc, v) {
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
