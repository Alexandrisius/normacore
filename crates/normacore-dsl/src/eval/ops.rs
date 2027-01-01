//! Арифметика `SI`, аффинная `Temperature`, `Round`, валидация литералов и канонизация ключей `Core IR`.

use std::borrow::Cow;

use normacore_core::{
    ExactRational, MathError, PhysicalQuantity as Pq, RoundMode, UnitError, UnitOfMeasure as Uom,
    convert_exact,
};

use crate::eval::cmp::eval_cmp;
use crate::eval::value::{
    EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv, eval_and, eval_implies, eval_not, eval_or,
};
use crate::ir::{BinaryOp as Bo, LiteralValue as Lit, UnaryOp};
use crate::tables::axis_ops::{check_qty_unit, check_rational_bits, to_i64_if_fits};
use crate::typecheck::si_mul_div;

/// Заимствованное числовое значение (`RuntimeValue`/`LiteralValue`) для операций без клонов.
#[derive(Clone, Copy)]
pub(crate) enum NumRef<'a> {
    Int(i64),
    Rat(&'a ExactRational),
    Qty(&'a ExactRational, Pq, Uom),
}

impl<'a> NumRef<'a> {
    /// Проверяет инварианты `(quantity, unit)` и лимит битности `ExactRational`.
    pub(crate) fn check(self) -> Result<(), Ee> {
        match self {
            Self::Int(_) => Ok(()),
            Self::Rat(r) => check_rational_bits(r),
            Self::Qty(v, q, u) => check_qty_unit(q, u).and_then(|()| check_rational_bits(v)),
        }
    }

    /// Извлекает безразмерный скаляр (`Int`/`Rational`) без клонирования `ExactRational`.
    pub(crate) fn scalar(self) -> Option<Cow<'a, ExactRational>> {
        match self {
            Self::Int(i) => Some(Cow::Owned(ExactRational::from_i64(i))),
            Self::Rat(r) => Some(Cow::Borrowed(r)),
            Self::Qty(..) => None,
        }
    }

    /// Приводит число к целевой единице `to` без лишнего клонирования `ExactRational`.
    pub(crate) fn to_unit(self, to: Uom) -> Result<Cow<'a, ExactRational>, Ee> {
        match self {
            Self::Qty(v, _, u) if u == to => Ok(Cow::Borrowed(v)),
            Self::Qty(v, _, u) => convert_checked(v, u, to).map(Cow::Owned),
            Self::Rat(r) => Ok(Cow::Borrowed(r)),
            Self::Int(i) => Ok(Cow::Owned(ExactRational::from_i64(i))),
        }
    }
}

/// Собирает значение `RuntimeValue::Quantity` без многострочного бойлерплейта.
pub(crate) const fn mk_qty(value: ExactRational, quantity: Pq, unit: Uom) -> Rv {
    Rv::Quantity {
        value,
        quantity,
        unit,
    }
}

/// Строит ошибку несовместимости физических размерностей `SI`.
pub(crate) const fn unit_err(from: Pq, to: Pq) -> Ee {
    Ee::Unit(UnitError::IncompatibleQuantities { from, to })
}

/// Проверяет совместимость размерностей `SI` (`Dimensionless` <-> `Slope`).
pub(crate) fn qty_compat(a: Pq, b: Pq) -> bool {
    a == b
        || matches!(
            (a, b),
            (Pq::Dimensionless, Pq::Slope) | (Pq::Slope, Pq::Dimensionless)
        )
}

/// Извлекает заимствованное числовое представление `RuntimeValue`.
pub(crate) const fn rv_num(v: &Rv) -> Option<NumRef<'_>> {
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
pub(crate) const fn lit_info(lit: &Lit) -> (Option<NumRef<'_>>, &'static str) {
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

/// Проверяет инварианты числового значения (`(quantity, unit)` и лимит битности `ExactRational`).
pub(crate) fn check_rv_invariants(v: &Rv) -> Result<(), Ee> {
    rv_num(v).map_or(Ok(()), NumRef::check)
}

/// Валидирует литерал `LiteralValue` в рантайме (`SI`, битность до/после канонизации и `validate`).
pub(crate) fn validate_literal_rt(lit: &Lit) -> Result<(), Ee> {
    match lit_info(lit).0 {
        Some(n @ NumRef::Qty(v, q, u)) => {
            n.check()?;
            let c = q.canonical_unit();
            if u != c && !v.is_small() {
                convert_checked(v, u, c)?;
            }
            Ok(())
        }
        Some(n) => n.check(),
        None => lit.validate().map_err(|e| Ee::External(e.to_string())),
    }
}

/// Валидирует литерал `LiteralValue` и переводит его в `RuntimeValue`.
pub(crate) fn eval_literal(lit: &Lit) -> Result<Rv, Ee> {
    validate_literal_rt(lit).map(|()| Rv::from_literal(lit))
}

/// Проверяет и канонизует ключ группировки `group_by` для тождества `Rust VM == Z3`.
///
/// Числа безразмерного/штучного класса эквивалентности (`Int`, `Rational`, `Dimensionless`,
/// `Slope`, `Count`) сводятся к `RuntimeValue::Rational` в канонической единице (`Ratio`/`Piece`),
/// остальные физические величины — к канонической единице СИ без лишней конвертации.
pub(crate) fn canonicalize_group_key(kv: Rv) -> Result<Rv, Ee> {
    check_rv_invariants(&kv)?;
    match kv {
        Rv::Int(n) => Ok(Rv::Rational(ExactRational::from_i64(n))),
        Rv::Quantity {
            value,
            quantity: Pq::Dimensionless | Pq::Slope,
            unit,
        } => Ok(Rv::Rational(if unit == Uom::Ratio {
            value
        } else {
            convert_checked(&value, unit, Uom::Ratio)?
        })),
        Rv::Quantity {
            value,
            quantity: Pq::Count,
            unit,
        } => Ok(Rv::Rational(if unit == Uom::Piece {
            value
        } else {
            convert_checked(&value, unit, Uom::Piece)?
        })),
        Rv::Quantity {
            value,
            quantity,
            unit,
        } => {
            let c = quantity.canonical_unit();
            let v = if unit == c {
                value
            } else {
                convert_checked(&value, unit, c)?
            };
            Ok(mk_qty(v, quantity, c))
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
pub(crate) fn pair_tm(op: &'static str, left: &str, right: &str) -> Ee {
    tm_err(op, format!("{left} и {right}"))
}

/// Конвертирует физическое значение в целевую единицу `SI` с проверкой лимита битности.
pub(crate) fn convert_checked(v: &ExactRational, from: Uom, to: Uom) -> Result<ExactRational, Ee> {
    let c = convert_exact(v, from, to)?;
    check_rational_bits(&c).map(|()| c)
}

/// Выравнивает размерности `SI` пары чисел (когда хотя бы одно — `Quantity`) с проверкой промоута.
pub(crate) fn align_qtys(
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

/// Выполняет арифметику `+`, `-`, `*`, `/` с учётом `SI`, аффинной `Temperature` и битности.
pub(crate) fn eval_arith(op: Bo, left: &Rv, right: &Rv) -> Result<Rv, Ee> {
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
