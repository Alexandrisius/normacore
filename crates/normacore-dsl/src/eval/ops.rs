//! Арифметика `SI`, аффинная `Temperature`, `Round`, сравнения и `MeetsFireRating` оценщика `Core IR`.

use std::borrow::Cow;
use std::cmp::Ordering;

use normacore_core::{
    ExactRational, MathError, PhysicalQuantity as Pq, RoundMode, UnitError, UnitOfMeasure as Uom,
    convert_exact,
};

use crate::eval::value::{
    EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv, eval_and, eval_implies, eval_not, eval_or,
};
use crate::ir::{AggregateOp as Ao, BinaryOp as Bo, LiteralValue as Lit, UnaryOp};
use crate::tables::axis_ops::{check_qty_unit, check_rational_bits, to_i64_if_fits};
use crate::typecheck::si_mul_div;

/// Заимствованное числовое значение (`RuntimeValue`/`LiteralValue`) для операций без клонов.
#[derive(Clone, Copy)]
enum NumRef<'a> {
    Int(i64),
    Rat(&'a ExactRational),
    Qty(&'a ExactRational, Pq, Uom),
}

impl<'a> NumRef<'a> {
    /// Проверяет инварианты `(quantity, unit)` и лимит битности `ExactRational`.
    fn check(self) -> Result<(), Ee> {
        match self {
            Self::Int(_) => Ok(()),
            Self::Rat(r) => check_rational_bits(r),
            Self::Qty(v, q, u) => check_qty_unit(q, u).and_then(|()| check_rational_bits(v)),
        }
    }
    /// Извлекает безразмерный скаляр (`Int`/`Rational`) без клонирования `ExactRational`.
    fn scalar(self) -> Option<Cow<'a, ExactRational>> {
        match self {
            Self::Int(i) => Some(Cow::Owned(ExactRational::from_i64(i))),
            Self::Rat(r) => Some(Cow::Borrowed(r)),
            Self::Qty(..) => None,
        }
    }
    /// Приводит число к целевой единице `to` без лишнего клонирования `ExactRational`.
    fn to_unit(self, to: Uom) -> Result<Cow<'a, ExactRational>, Ee> {
        match self {
            Self::Qty(v, _, u) if u == to => Ok(Cow::Borrowed(v)),
            Self::Qty(v, _, u) => convert_checked(v, u, to).map(Cow::Owned),
            Self::Rat(r) => Ok(Cow::Borrowed(r)),
            Self::Int(i) => Ok(Cow::Owned(ExactRational::from_i64(i))),
        }
    }
}

/// Собирает значение `RuntimeValue::Quantity` без многострочного бойлерплейта.
const fn mk_qty(value: ExactRational, quantity: Pq, unit: Uom) -> Rv {
    Rv::Quantity {
        value,
        quantity,
        unit,
    }
}
/// Строит ошибку несовместимости физических размерностей `SI`.
const fn unit_err(from: Pq, to: Pq) -> Ee {
    Ee::Unit(UnitError::IncompatibleQuantities { from, to })
}
/// Проверяет инварианты числового значения (`(quantity, unit)` и лимит битности `ExactRational`).
pub(crate) fn check_rv_invariants(v: &Rv) -> Result<(), Ee> {
    rv_num(v).map_or(Ok(()), NumRef::check)
}
/// Валидирует литерал `LiteralValue` в рантайме (`SI`, битность `ExactRational` и `validate`).
pub(crate) fn validate_literal_rt(lit: &Lit) -> Result<(), Ee> {
    lit_info(lit).0.map_or_else(
        || lit.validate().map_err(|e| Ee::External(e.to_string())),
        NumRef::check,
    )
}
/// Валидирует литерал `LiteralValue` и переводит его в `RuntimeValue`.
pub(crate) fn eval_literal(lit: &Lit) -> Result<Rv, Ee> {
    validate_literal_rt(lit).map(|()| Rv::from_literal(lit))
}
/// Проверяет и канонизует ключ группировки `group_by` (`SI`, битность и каноническая единица).
pub(crate) fn canonicalize_group_key(kv: Rv) -> Result<Rv, Ee> {
    check_rv_invariants(&kv)?;
    match kv {
        Rv::Quantity {
            value,
            quantity,
            unit,
        } => {
            let c = quantity.canonical_unit();
            Ok(mk_qty(convert_checked(&value, unit, c)?, quantity, c))
        }
        other => Ok(other),
    }
}
/// Извлекает `bool` из `EvalVal<RuntimeValue>`, сохраняя `Missing` и `Err`.
pub(crate) fn to_bool(v: Ev<Rv>, op: &'static str) -> Ev<bool> {
    match v {
        Ev::Ok(rv) => rv.as_bool(op).map_or_else(Ev::Err, Ev::Ok),
        Ev::Missing => Ev::Missing,
        Ev::Err(e) => Ev::Err(e),
    }
}
/// Конструктор безопасной ошибки `EvalError::TypeMismatch` (без дампа пользовательских данных).
pub(crate) fn tm_err(op: &'static str, details: impl Into<String>) -> Ee {
    Ee::TypeMismatch {
        op,
        details: details.into(),
    }
}
/// Формирует безопасный `TypeMismatch` для несовместимой пары типов по их именам.
fn pair_tm(op: &'static str, left: &str, right: &str) -> Ee {
    tm_err(op, format!("{left} и {right}"))
}
/// Конвертирует физическое значение в целевую единицу `SI` с проверкой лимита битности.
fn convert_checked(v: &ExactRational, from: Uom, to: Uom) -> Result<ExactRational, Ee> {
    let c = convert_exact(v, from, to)?;
    check_rational_bits(&c).map(|()| c)
}

/// Выполняет унарную операцию `Not`, `Neg` или `Abs` с проверкой `SI` и битности.
pub(crate) fn eval_unary(op: UnaryOp, val: Ev<Rv>) -> Ev<Rv> {
    if op == UnaryOp::Not {
        return eval_not(to_bool(val, "not")).map(Rv::Bool);
    }
    let Ev::Ok(rv) = val else { return val };
    let (neg, name) = (
        op == UnaryOp::Neg,
        if op == UnaryOp::Neg { "neg" } else { "abs" },
    );
    let apply_r = |r: &ExactRational| -> Result<ExactRational, Ee> {
        let out = if neg { -r } else { r.abs() };
        check_rational_bits(&out).map(|()| out)
    };
    let res = check_rv_invariants(&rv).and_then(|()| match rv_num(&rv) {
        Some(NumRef::Int(n)) => (if neg {
            n.checked_neg()
        } else {
            n.checked_abs()
        })
        .map(Rv::Int)
        .ok_or(Ee::IntOverflow),
        Some(NumRef::Rat(r)) => apply_r(r).map(Rv::Rational),
        Some(NumRef::Qty(_, Pq::Temperature, _)) => Err(Ee::InvalidTemperatureOp(name)),
        Some(NumRef::Qty(v, q, u)) => apply_r(v).map(|x| mk_qty(x, q, u)),
        None => Err(tm_err(name, rv.kind_name())),
    });
    res.map_or_else(Ev::Err, Ev::Ok)
}

/// Выполняет явное округление `Round`, единое в `Rust VM` и `Z3`, с проверкой шага и битности.
pub(crate) fn eval_round(
    val: Ev<Rv>,
    step: &ExactRational,
    unit: Option<Uom>,
    mode: RoundMode,
) -> Ev<Rv> {
    if !step.is_positive() {
        return Ev::Err(Ee::Math(MathError::NonPositiveRoundStep));
    }
    if let Err(e) = check_rational_bits(step) {
        return Ev::Err(e);
    }
    let Ev::Ok(rv) = val else { return val };
    let round_r = |x: &ExactRational| -> Result<ExactRational, Ee> {
        let out = x.round_to_step(step, mode)?;
        check_rational_bits(&out).map(|()| out)
    };
    let res = check_rv_invariants(&rv).and_then(|()| match (rv_num(&rv), unit) {
        (Some(NumRef::Qty(v, q, src)), u) => {
            if q == Pq::Temperature && !matches!(u, Some(Uom::Celsius | Uom::Fahrenheit)) {
                return Err(Ee::TemperatureRoundRequiresUnit);
            }
            let dst = u.unwrap_or_else(|| q.canonical_unit());
            check_qty_unit(q, dst)?;
            round_r(&convert_checked(v, src, dst)?).map(|x| mk_qty(x, q, dst))
        }
        (Some(n), Some(dst)) => {
            let q = dst.quantity();
            let from = match q {
                Pq::Count => Uom::Piece,
                Pq::Dimensionless | Pq::Slope => Uom::Ratio,
                _ => return Err(unit_err(Pq::Dimensionless, q)),
            };
            let raw = n.to_unit(from)?;
            round_r(&convert_checked(raw.as_ref(), from, dst)?).map(|x| mk_qty(x, q, dst))
        }
        (Some(n), None) => {
            let raw = n.to_unit(Uom::Ratio)?;
            round_r(raw.as_ref()).and_then(|x| {
                if step.is_integer() {
                    to_i64_if_fits(&x).map(Rv::Int).ok_or(Ee::IntOverflow)
                } else {
                    Ok(Rv::Rational(x))
                }
            })
        }
        (None, _) => Err(tm_err("round", rv.kind_name())),
    });
    res.map_or_else(Ev::Err, Ev::Ok)
}

/// Диспетчеризует бинарный оператор в алгебре `K_3 + Err`.
pub(crate) fn eval_binary(op: Bo, left: Ev<Rv>, right: Ev<Rv>) -> Ev<Rv> {
    match op {
        Bo::And => eval_and(to_bool(left, "and"), to_bool(right, "and")).map(Rv::Bool),
        Bo::Or => eval_or(to_bool(left, "or"), to_bool(right, "or")).map(Rv::Bool),
        Bo::Implies => {
            eval_implies(to_bool(left, "implies"), to_bool(right, "implies")).map(Rv::Bool)
        }
        Bo::Add | Bo::Sub | Bo::Mul | Bo::Div => match (left, right) {
            (Ev::Err(e), _) | (_, Ev::Err(e)) => Ev::Err(e),
            (Ev::Missing, _) | (_, Ev::Missing) => Ev::Missing,
            (Ev::Ok(l), Ev::Ok(r)) => eval_arith(op, &l, &r).map_or_else(Ev::Err, Ev::Ok),
        },
        _ => eval_cmp(op, left, right).map(Rv::Bool),
    }
}

/// Проверяет совместимость размерностей `SI` (`Dimensionless` <-> `Slope`).
fn qty_compat(a: Pq, b: Pq) -> bool {
    a == b
        || matches!(
            (a, b),
            (Pq::Dimensionless, Pq::Slope) | (Pq::Slope, Pq::Dimensionless)
        )
}
/// Извлекает заимствованное числовое представление `RuntimeValue`.
const fn rv_num(v: &Rv) -> Option<NumRef<'_>> {
    match v {
        Rv::Int(n) => Some(NumRef::Int(*n)),
        Rv::Rational(r) => Some(NumRef::Rat(r)),
        Rv::Quantity {
            value,
            quantity,
            unit,
        } => Some(NumRef::Qty(value, *quantity, *unit)),
        _ => None,
    }
}

/// Извлекает заимствованное числовое представление (если число) и имя типа литерала `LiteralValue`.
const fn lit_info(lit: &Lit) -> (Option<NumRef<'_>>, &'static str) {
    match lit {
        Lit::Int(n) => (Some(NumRef::Int(*n)), "Int"),
        Lit::Rational(r) => (Some(NumRef::Rat(r)), "Rational"),
        Lit::Quantity {
            value,
            quantity,
            unit,
        } => (Some(NumRef::Qty(value, *quantity, *unit)), "Quantity"),
        Lit::Bool(_) => (None, "Bool"),
        Lit::String(_) => (None, "String"),
        Lit::Enum(_) => (None, "Enum"),
        Lit::Date(_) => (None, "Date"),
        Lit::FireRating(_) => (None, "FireRating"),
        Lit::Class(_) => (None, "Class"),
    }
}

/// Выравнивает размерности `SI` пары чисел (когда хотя бы одно — `Quantity`) с проверкой промоута.
fn align_qtys(
    l: NumRef<'_>,
    r: NumRef<'_>,
    op: &'static str,
    kinds: (&str, &str),
) -> Result<(Pq, Pq), Ee> {
    match (l, r) {
        (NumRef::Qty(_, lq, _), NumRef::Qty(_, rq, _)) => Ok((lq, rq)),
        (NumRef::Qty(_, q, _), NumRef::Int(_) | NumRef::Rat(_))
        | (NumRef::Int(_) | NumRef::Rat(_), NumRef::Qty(_, q, _))
            if matches!(q, Pq::Dimensionless | Pq::Slope | Pq::Count) =>
        {
            Ok((q, q))
        }
        _ => Err(pair_tm(op, kinds.0, kinds.1)),
    }
}

/// Выполняет арифметику `+`, `-`, `*`, `/` с учётом `SI`, аффинной `Temperature` и битности.
fn eval_arith(op: Bo, left: &Rv, right: &Rv) -> Result<Rv, Ee> {
    check_rv_invariants(left)?;
    check_rv_invariants(right)?;
    let name = match op {
        Bo::Add => "add",
        Bo::Sub => "sub",
        Bo::Mul => "mul",
        _ => "div",
    };
    if let (Rv::Int(a), Rv::Int(b)) = (left, right) {
        return match op {
            Bo::Add => a.checked_add(*b).map(Rv::Int).ok_or(Ee::IntOverflow),
            Bo::Sub => a.checked_sub(*b).map(Rv::Int).ok_or(Ee::IntOverflow),
            Bo::Mul => a.checked_mul(*b).map(Rv::Int).ok_or(Ee::IntOverflow),
            _ if *b == 0 => Err(Ee::DivisionByZero),
            _ => Ok(Rv::Rational(ExactRational::new((*a).into(), (*b).into())?)),
        };
    }
    let ks = (left.kind_name(), right.kind_name());
    let (ln, rn) = rv_num(left)
        .zip(rv_num(right))
        .ok_or_else(|| pair_tm(name, ks.0, ks.1))?;
    let apply = |a: &ExactRational, b: &ExactRational| -> Result<ExactRational, Ee> {
        let out = match op {
            Bo::Add => a + b,
            Bo::Sub => a - b,
            Bo::Mul => a * b,
            _ => a.checked_div(b).map_err(|_| Ee::DivisionByZero)?,
        };
        check_rational_bits(&out).map(|()| out)
    };
    if let Some((a, b)) = ln.scalar().zip(rn.scalar()) {
        return apply(a.as_ref(), b.as_ref()).map(Rv::Rational);
    }
    if matches!(op, Bo::Add | Bo::Sub) {
        let (lq, rq) = align_qtys(ln, rn, name, ks)?;
        let (k, kd) = (Uom::Kelvin, Uom::KelvinDelta);
        let (a_u, b_u, res_q, res_u) = match (lq, rq) {
            (Pq::Temperature, Pq::Temperature) if op == Bo::Sub => (k, k, Pq::TemperatureDelta, kd),
            (Pq::Temperature, Pq::TemperatureDelta) => (k, kd, Pq::Temperature, k),
            (Pq::TemperatureDelta, Pq::Temperature) if op == Bo::Add => (kd, k, Pq::Temperature, k),
            (Pq::Temperature | Pq::TemperatureDelta, Pq::Temperature) => {
                return Err(Ee::InvalidTemperatureOp(name));
            }
            _ if qty_compat(lq, rq) => {
                let q = if lq == Pq::Slope { lq } else { rq };
                let c = q.canonical_unit();
                (c, c, q, c)
            }
            _ => return Err(unit_err(lq, rq)),
        };
        return apply(ln.to_unit(a_u)?.as_ref(), rn.to_unit(b_u)?.as_ref())
            .map(|v| mk_qty(v, res_q, res_u));
    }
    let q_of = |n| match n {
        NumRef::Qty(_, q, _) => q,
        _ => Pq::Dimensionless,
    };
    let (lq, rq) = (q_of(ln), q_of(rn));
    if lq == Pq::Temperature || rq == Pq::Temperature {
        return Err(Ee::InvalidTemperatureOp(name));
    }
    let (lc, rc) = (
        ln.to_unit(lq.canonical_unit())?,
        rn.to_unit(rq.canonical_unit())?,
    );
    if op == Bo::Div && rc.is_zero() {
        return Err(Ee::DivisionByZero);
    }
    let res_q = si_mul_div(op == Bo::Mul, lq, rq).ok_or_else(|| unit_err(lq, rq))?;
    apply(lc.as_ref(), rc.as_ref()).map(|v| mk_qty(v, res_q, res_q.canonical_unit()))
}

/// Сравнивает `RuntimeValue` и `LiteralValue` на равенство по ссылке без heap-аллокаций.
pub(crate) fn eval_eq_literal(v: &Rv, lit: &Lit) -> Result<bool, Ee> {
    validate_literal_rt(lit)?;
    check_rv_invariants(v)?;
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
    compare_ordered(left, right, "cmp").map(|o| match op {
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
/// Сравнивает `v` с границами `[lo, hi]` в `K_3 + Err` с проверкой инвариантов всех операндов.
pub(crate) fn eval_in_range(v: Ev<Rv>, lo: Ev<Rv>, hi: Ev<Rv>, i0: bool, i1: bool) -> Ev<Rv> {
    for x in [&v, &lo, &hi] {
        match x {
            Ev::Err(e) => return Ev::Err(e.clone()),
            Ev::Ok(rv) => {
                if let Err(e) = check_rv_invariants(rv) {
                    return Ev::Err(e);
                }
            }
            Ev::Missing => {}
        }
    }
    let Ev::Ok(rv) = v else { return Ev::Missing };
    let cmp = |op, b: Ev<Rv>| match b {
        Ev::Ok(bv) => eval_cmp_ref(op, &rv, &bv).map_or_else(Ev::Err, Ev::Ok),
        Ev::Missing => Ev::Missing,
        Ev::Err(e) => Ev::Err(e),
    };
    let (o0, o1) = (
        if i0 { Bo::Ge } else { Bo::Gt },
        if i1 { Bo::Le } else { Bo::Lt },
    );
    eval_and(cmp(o0, lo), cmp(o1, hi)).map(Rv::Bool)
}
/// Выполняет один шаг числовой агрегации `Sum`, `Min` или `Max` с проверкой `SI` и битности.
pub(crate) fn step_num_agg(op: Ao, acc: Option<Rv>, v: Rv) -> Result<Rv, Ee> {
    check_rv_invariants(&v)?;
    match (acc, op) {
        (None, Ao::Sum) => match rv_num(&v) {
            Some(NumRef::Int(_) | NumRef::Rat(_)) => Ok(v),
            Some(NumRef::Qty(_, Pq::Temperature, _)) => Err(Ee::InvalidTemperatureOp("sum")),
            Some(NumRef::Qty(val, q, u)) => convert_checked(val, u, q.canonical_unit()).map(|_| v),
            None => Err(tm_err("aggregate.sum", v.kind_name())),
        },
        (None, _) => compare_ordered(&v, &v, "aggregate.ord").map(|_| v),
        (Some(p), Ao::Sum) => eval_arith(Bo::Add, &p, &v),
        (Some(p), Ao::Min) => {
            compare_ordered(&v, &p, "aggregate.min").map(|o| if o.is_lt() { v } else { p })
        }
        (Some(p), Ao::Max) => {
            compare_ordered(&v, &p, "aggregate.max").map(|o| if o.is_gt() { v } else { p })
        }
        _ => Ok(v),
    }
}
/// Сравнивает пару заимствованных чисел (`Int`, `Rational`, `Quantity`) без клонов.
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
    let (lq, rq) = align_qtys(l, r, op, ks)?;
    if !qty_compat(lq, rq) {
        return Err(unit_err(lq, rq));
    }
    let c = lq.canonical_unit();
    Ok(l.to_unit(c)?.as_ref().cmp(r.to_unit(c)?.as_ref()))
}
/// Сравнивает упорядоченные значения (`Int`, `Rational`, совместимые `Quantity`, `Date`).
fn compare_ordered(left: &Rv, right: &Rv, op: &'static str) -> Result<Ordering, Ee> {
    check_rv_invariants(left)?;
    check_rv_invariants(right)?;
    if let (Rv::Date(a), Rv::Date(b)) = (left, right) {
        return Ok(a.cmp(b));
    }
    let ks = (left.kind_name(), right.kind_name());
    rv_num(left).zip(rv_num(right)).map_or_else(
        || Err(pair_tm(op, ks.0, ks.1)),
        |(a, b)| compare_num_parts(a, b, op, ks),
    )
}
