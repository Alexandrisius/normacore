//! Операции сравнения, `InSet`, `InRange`, `MeetsFireRating` и шага числовой агрегации `Core IR`.

use std::cmp::Ordering;

use normacore_core::{PhysicalQuantity as Pq, UnitOfMeasure as Uom};

use crate::eval::ops::{
    NumRef, align_qtys, check_rv_invariants, convert_checked, eval_arith, lit_info, pair_tm,
    qty_compat, rv_num, tm_err, unit_err, validate_literal_rt,
};
use crate::eval::value::{EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv, eval_and};
use crate::ir::{AggregateOp as Ao, BinaryOp as Bo, LiteralValue as Lit};

/// Сравнивает уже проверенный `RuntimeValue` и `LiteralValue` на равенство без heap-аллокаций.
///
/// Инвариант вызывающего: `check_rv_invariants(v)` уже выполнен один раз до цикла `Expr::InSet`.
pub(crate) fn eval_eq_literal(v: &Rv, lit: &Lit) -> Result<bool, Ee> {
    validate_literal_rt(lit)?;
    match (v, lit) {
        (Rv::Bool(a), Lit::Bool(b)) => Ok(a == b),
        (Rv::String(a), Lit::String(b)) | (Rv::Enum(a), Lit::Enum(b)) => Ok(a == b),
        (Rv::Class(a), Lit::Class(b)) => Ok(a == b),
        (Rv::Date(a), Lit::Date(b)) => Ok(a == b),
        (Rv::FireRating(a), Lit::FireRating(b)) => Ok(a == b),
        _ => {
            let (rn, rk) = lit_info(lit);
            let ks = (v.kind_name(), rk);
            rv_num(v).zip(rn).map_or_else(
                || Err(pair_tm("cmp", ks.0, ks.1)),
                |(a, b)| compare_num_parts(a, b, "cmp", ks).map(Ordering::is_eq),
            )
        }
    }
}

/// Сравнивает два `RuntimeValue` по ссылке без клонирования строк и рациональных чисел.
pub(crate) fn eval_cmp_ref(op: Bo, left: &Rv, right: &Rv) -> Result<bool, Ee> {
    check_rv_invariants(left)?;
    check_rv_invariants(right)?;
    eval_cmp_checked_ref(op, left, right)
}

/// Сравнивает два уже проверенных `RuntimeValue` по ссылке без повторного `check_rv_invariants`.
fn eval_cmp_checked_ref(op: Bo, left: &Rv, right: &Rv) -> Result<bool, Ee> {
    if op == Bo::MeetsFireRating {
        return match (left, right) {
            (Rv::FireRating(a), Rv::FireRating(b)) => Ok(a.meets(*b)),
            _ => Err(pair_tm(
                "meets_fire_rating",
                left.kind_name(),
                right.kind_name(),
            )),
        };
    }
    if matches!(op, Bo::Eq | Bo::Neq)
        && matches!(
            left,
            Rv::Bool(_) | Rv::String(_) | Rv::Enum(_) | Rv::Class(_) | Rv::FireRating(_)
        )
        && std::mem::discriminant(left) == std::mem::discriminant(right)
    {
        return Ok((left == right) == (op == Bo::Eq));
    }
    compare_ordered_checked(left, right, "cmp").map(|o| match op {
        Bo::Eq => o.is_eq(),
        Bo::Neq => o.is_ne(),
        Bo::Lt => o.is_lt(),
        Bo::Le => o.is_le(),
        Bo::Gt => o.is_gt(),
        Bo::Ge => o.is_ge(),
        _ => false,
    })
}

/// Сравнивает два `EvalVal<RuntimeValue>` по `Eq/Neq/Lt/Le/Gt/Ge/MeetsFireRating`.
pub(crate) fn eval_cmp(op: Bo, left: Ev<Rv>, right: Ev<Rv>) -> Ev<bool> {
    match (left, right) {
        (Ev::Err(e), _) | (_, Ev::Err(e)) => Ev::Err(e),
        (Ev::Missing, _) | (_, Ev::Missing) => Ev::Missing,
        (Ev::Ok(l), Ev::Ok(r)) => eval_cmp_ref(op, &l, &r).map_or_else(Ev::Err, Ev::Ok),
    }
}

/// Сравнивает `v` с границами `[lo, hi]` в `K_3 + Err` без клонов `Err` и повторных проверок.
pub(crate) fn eval_in_range(v: Ev<Rv>, lo: Ev<Rv>, hi: Ev<Rv>, i0: bool, i1: bool) -> Ev<Rv> {
    let check_opt = |x: Ev<Rv>| -> Result<Option<Rv>, Ee> {
        match x {
            Ev::Err(e) => Err(e),
            Ev::Missing => Ok(None),
            Ev::Ok(rv) => check_rv_invariants(&rv).map(|()| Some(rv)),
        }
    };
    let (v, lo, hi) = match (check_opt(v), check_opt(lo), check_opt(hi)) {
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return Ev::Err(e),
        (Ok(v), Ok(lo), Ok(hi)) => (v, lo, hi),
    };
    let Some(rv) = v else { return Ev::Missing };
    let cmp = |op, b: Option<Rv>| match b {
        Some(bv) => eval_cmp_checked_ref(op, &rv, &bv).map_or_else(Ev::Err, Ev::Ok),
        None => Ev::Missing,
    };
    let (o0, o1) = (
        if i0 { Bo::Ge } else { Bo::Gt },
        if i1 { Bo::Le } else { Bo::Lt },
    );
    eval_and(cmp(o0, lo), cmp(o1, hi)).map(Rv::Bool)
}

/// Проверяет совместимость элемента выборки `Sum` с заданной `result_unit` (если указана).
fn check_sum_result_unit(v: &Rv, ru: Uom) -> Result<(), Ee> {
    let rq = ru.quantity();
    match rv_num(v) {
        Some(NumRef::Qty(_, q, _)) if qty_compat(q, rq) => Ok(()),
        Some(NumRef::Qty(_, q, _)) => Err(unit_err(q, rq)),
        Some(NumRef::Int(_) | NumRef::Rat(_))
            if matches!(rq, Pq::Dimensionless | Pq::Slope | Pq::Count) =>
        {
            Ok(())
        }
        Some(NumRef::Int(_) | NumRef::Rat(_)) => Err(unit_err(Pq::Dimensionless, rq)),
        None => Err(tm_err("aggregate.sum", v.kind_name())),
    }
}

/// Выполняет один шаг числовой агрегации `Sum`, `Min` или `Max` с проверкой `SI` и битности.
pub(crate) fn step_num_agg(op: Ao, ru: Option<Uom>, acc: Option<Rv>, v: Rv) -> Result<Rv, Ee> {
    check_rv_invariants(&v)?;
    if op == Ao::Sum
        && let Some(u) = ru
    {
        check_sum_result_unit(&v, u)?;
    }
    match (acc, op) {
        (None, Ao::Sum) => match rv_num(&v) {
            Some(NumRef::Int(_) | NumRef::Rat(_)) => Ok(v),
            Some(NumRef::Qty(_, Pq::Temperature, _)) => Err(Ee::InvalidTemperatureOp("sum")),
            Some(NumRef::Qty(val, q, u)) => convert_checked(val, u, q.canonical_unit()).map(|_| v),
            None => Err(tm_err("aggregate.sum", v.kind_name())),
        },
        (None, _) => compare_ordered_checked(&v, &v, "aggregate.ord").map(|_| v),
        (Some(p), Ao::Sum) => eval_arith(Bo::Add, &p, &v),
        (Some(p), Ao::Min) => {
            compare_ordered_checked(&v, &p, "aggregate.min").map(|o| if o.is_lt() { v } else { p })
        }
        (Some(p), Ao::Max) => {
            compare_ordered_checked(&v, &p, "aggregate.max").map(|o| if o.is_gt() { v } else { p })
        }
        _ => Ok(v),
    }
}

/// Сравнивает пару заимствованных чисел (`Int`, `Rational`, `Quantity`) с fast-path для `Small`.
fn compare_num_parts(
    l: NumRef<'_>,
    r: NumRef<'_>,
    op: &'static str,
    ks: (&str, &str),
) -> Result<Ordering, Ee> {
    if let (NumRef::Int(a), NumRef::Int(b)) = (l, r) {
        return Ok(a.cmp(&b));
    }
    if let Some((a, b)) = l.scalar().zip(r.scalar()) {
        return Ok(a.as_ref().cmp(b.as_ref()));
    }
    // Монотонность конвертации единиц СИ позволяет сравнивать малые значения напрямую без `convert_exact`.
    if let (NumRef::Qty(lv, lq, lu), NumRef::Qty(rv, rq, ru)) = (l, r)
        && lu == ru
        && qty_compat(lq, rq)
        && lv.is_small()
        && rv.is_small()
    {
        return Ok(lv.cmp(rv));
    }
    let (lq, rq) = align_qtys(l, r, op, ks)?;
    if !qty_compat(lq, rq) {
        return Err(unit_err(lq, rq));
    }
    let c = lq.canonical_unit();
    Ok(l.to_unit(c)?.as_ref().cmp(r.to_unit(c)?.as_ref()))
}

/// Сравнивает уже проверенные упорядоченные значения (`Int`, `Rational`, `Quantity`, `Date`).
fn compare_ordered_checked(left: &Rv, right: &Rv, op: &'static str) -> Result<Ordering, Ee> {
    if let (Rv::Date(a), Rv::Date(b)) = (left, right) {
        return Ok(a.cmp(b));
    }
    let ks = (left.kind_name(), right.kind_name());
    rv_num(left).zip(rv_num(right)).map_or_else(
        || Err(pair_tm(op, ks.0, ks.1)),
        |(a, b)| compare_num_parts(a, b, op, ks),
    )
}
