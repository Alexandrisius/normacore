//! Операции над осями, ключами `AxisKey`, диапазонами и числовыми модификаторами `SmartTables v3`.

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PhysicalQuantity, UnitOfMeasure, convert_exact,
};

use crate::eval::value::{EvalError as E, RuntimeValue as Rv};
use crate::ir::{
    AxisKey, LiteralValue as Lit, ModifierOp as Op, TableAxis, TableDomain as Dom, TableEntry,
};

/// Формирует безопасную ошибку `EvalError::TypeMismatch` (без сырого дампа данных).
pub(crate) fn type_err(op: &'static str, details: impl Into<String>) -> E {
    E::TypeMismatch {
        op,
        details: details.into(),
    }
}

/// Проверяет, принадлежит ли размерность `Dimensionless` или `Count`.
pub(crate) const fn is_dimless_or_count(q: PhysicalQuantity) -> bool {
    matches!(q, PhysicalQuantity::Dimensionless | PhysicalQuantity::Count)
}

/// Извлекает точное `i64` из `ExactRational`, если знаменатель равен `1` и число влезает в `i64`.
pub(crate) fn to_i64_if_fits(r: &ExactRational) -> Option<i64> {
    r.as_small_parts()
        .and_then(|(n, d)| (d == 1).then(|| i64::try_from(n).ok()).flatten())
}

/// Конвертирует аргумент числовой `RationalRange`-оси в `ExactRational` в единице `axis.unit`.
pub(crate) fn axis_arg_to_rational(arg: &Rv, axis: &TableAxis) -> Result<ExactRational, E> {
    if let Some(unit) = axis.unit {
        return arg.convert_to_unit(unit);
    }
    match arg {
        Rv::Rational(v) => Ok(v.clone()),
        Rv::Int(n) => Ok(ExactRational::from_i64(*n)),
        Rv::Quantity {
            value,
            quantity: PhysicalQuantity::Dimensionless | PhysicalQuantity::Count,
            unit,
        } => Ok(unit.to_canonical_affine().to_canonical(value)),
        other => Err(type_err(
            "axis_rational",
            format!("ось `{}` не принимает {}", axis.name, other.kind_name()),
        )),
    }
}

/// Конвертирует аргумент `IntRange`-оси в `Option<i64>` (`None` — целое за пределами `i64` → `OutOfDomain`).
pub(crate) fn axis_arg_to_int(arg: &Rv, axis: &TableAxis) -> Result<Option<i64>, E> {
    if let Some(unit) = axis.unit
        && unit != UnitOfMeasure::Piece
    {
        return Err(type_err(
            "axis_int",
            format!(
                "ось IntRange `{}` имеет недопустимую единицу {unit:?}",
                axis.name
            ),
        ));
    }
    match arg {
        Rv::Int(n) => Ok(Some(*n)),
        Rv::Rational(r) if r.is_integer() => Ok(to_i64_if_fits(r)),
        Rv::Quantity {
            value,
            quantity: PhysicalQuantity::Dimensionless | PhysicalQuantity::Count,
            unit,
        } => {
            let target = axis
                .unit
                .unwrap_or_else(|| unit.quantity().canonical_unit());
            let canon = convert_exact(value, *unit, target)?;
            if canon.is_integer() {
                Ok(to_i64_if_fits(&canon))
            } else {
                Err(type_err(
                    "axis_int",
                    format!("нецелое число на оси `{}`", axis.name),
                ))
            }
        }
        other => Err(type_err(
            "axis_int",
            format!(
                "ось IntRange `{}` не принимает {}",
                axis.name,
                other.kind_name()
            ),
        )),
    }
}

/// Конвертирует литеральный ключ `AxisKey::Exact` в `ExactRational` в единице `axis.unit`.
pub(crate) fn key_lit_to_rational(lit: &Lit, axis: &TableAxis) -> Result<ExactRational, E> {
    match lit {
        Lit::Rational(v) => Ok(v.clone()),
        Lit::Int(n) => Ok(ExactRational::from_i64(*n)),
        Lit::Quantity {
            value,
            quantity,
            unit,
        } => match axis.unit {
            Some(target) => Ok(convert_exact(value, *unit, target)?),
            None if is_dimless_or_count(*quantity) => {
                Ok(unit.to_canonical_affine().to_canonical(value))
            }
            None => Err(type_err(
                "axis_key",
                format!("размерный ключ на безразмерной оси `{}`", axis.name),
            )),
        },
        _ => Err(type_err(
            "axis_key",
            format!("нечисловой ключ на оси `{}`", axis.name),
        )),
    }
}

/// Извлекает координату записи по интерполируемой оси `axis_idx`.
pub(crate) fn entry_axis_coord(
    entry: &TableEntry,
    axis_idx: usize,
    axis: &TableAxis,
) -> Result<ExactRational, E> {
    let Some(AxisKey::Exact(lit)) = entry.keys.get(axis_idx) else {
        return Err(type_err(
            "interp_key",
            format!("ожидался Exact-ключ на оси `{}`", axis.name),
        ));
    };
    key_lit_to_rational(lit, axis)
}

/// Проверяет попадание `v` в рациональный интервал с флагами включительности границ.
pub(crate) fn in_rational_range(
    v: &ExactRational,
    min: &ExactRational,
    max: &ExactRational,
    inc_min: bool,
    inc_max: bool,
) -> bool {
    let lo = if inc_min { v >= min } else { v > min };
    let hi = if inc_max { v <= max } else { v < max };
    lo && hi
}

/// Применяет числовой `ModifierOp` к `ExactRational` без лишних клонов и с Fail-Closed проверками.
pub(crate) fn apply_rational_modifier(
    table_id: &str,
    v: &ExactRational,
    op: &Op,
) -> Result<ExactRational, E> {
    match op {
        Op::Scale(k) => {
            if !k.is_positive() {
                return Err(E::NonPositiveScale);
            }
            Ok(v * k)
        }
        Op::Add(d) => Ok(v + d),
        Op::Clamp { min, max } => {
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                return Err(E::EmptyClampedRange(table_id.to_owned()));
            }
            let after_lo = match min {
                Some(lo) if v < lo => lo,
                _ => v,
            };
            let after_hi = match max {
                Some(hi) if after_lo > hi => hi,
                _ => after_lo,
            };
            Ok(after_hi.clone())
        }
        Op::OverrideCell(_) => Ok(v.clone()),
    }
}

/// Применяет числовой `ModifierOp` к границам `Range` без лишних клонов и с Fail-Closed проверками.
pub(crate) fn apply_range_modifier(
    table_id: &str,
    min: ExactRational,
    max: ExactRational,
    op: &Op,
) -> Result<(ExactRational, ExactRational), E> {
    if min > max {
        return Err(E::InvalidRangeBounds);
    }
    let (lo, hi) = match op {
        Op::Scale(k) => {
            if !k.is_positive() {
                return Err(E::NonPositiveScale);
            }
            (&min * k, &max * k)
        }
        Op::Add(d) => (&min + d, &max + d),
        Op::Clamp {
            min: c_min,
            max: c_max,
        } => {
            let new_lo = match c_min {
                Some(c) if min < *c => c.clone(),
                _ => min,
            };
            let new_hi = match c_max {
                Some(c) if max > *c => c.clone(),
                _ => max,
            };
            (new_lo, new_hi)
        }
        Op::OverrideCell(_) => (min, max),
    };
    if lo > hi {
        return Err(E::EmptyClampedRange(table_id.to_owned()));
    }
    Ok((lo, hi))
}

/// Проверяет семантическую эквивалентность двух ключей одной не-интерполируемой оси.
pub(crate) fn axis_keys_equivalent(a: &AxisKey, b: &AxisKey, axis: &TableAxis) -> Result<bool, E> {
    if a == b {
        return Ok(true);
    }
    match (a, b) {
        (AxisKey::Exact(la), AxisKey::Exact(lb))
            if matches!(
                axis.domain,
                Dom::RationalRange { .. } | Dom::IntRange { .. }
            ) =>
        {
            Ok(key_lit_to_rational(la, axis)? == key_lit_to_rational(lb, axis)?)
        }
        (AxisKey::OntologyScope(sa), AxisKey::OntologyScope(sb)) => {
            Ok(scopes_structurally_eq(sa, sb))
        }
        _ => Ok(false),
    }
}

/// Сравнивает два `OntologyScope` с точностью до перестановки списков классов.
fn scopes_structurally_eq(a: &OntologyScope, b: &OntologyScope) -> bool {
    if a.include_subclasses != b.include_subclasses {
        return false;
    }
    let norm = |xs: &[ClassId]| {
        let mut v = xs.to_vec();
        v.sort_unstable();
        v.dedup();
        v
    };
    norm(&a.include_classes) == norm(&b.include_classes)
        && norm(&a.exclude_classes) == norm(&b.exclude_classes)
}
