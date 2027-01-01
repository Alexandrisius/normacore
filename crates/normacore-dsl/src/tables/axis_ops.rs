//! Операции над осями, ключами `AxisKey`, диапазонами и числовыми модификаторами `SmartTables v3`.

use normacore_core::{
    ClassId, ExactRational, PhysicalQuantity as Pq, UnitError, UnitOfMeasure, convert_exact,
};

use crate::eval::value::{EvalError as E, RuntimeValue as Rv};
use crate::ir::{
    AxisKey, LiteralValue as Lit, MAX_MODIFIER_RATIONAL_BITS, ModifierOp as Op, TableAxis,
    TableDomain as Dom, TableEntry,
};

/// Формирует безопасную ошибку `EvalError::TypeMismatch` (без сырого дампа данных).
pub(crate) fn type_err(op: &'static str, details: impl Into<String>) -> E {
    E::TypeMismatch {
        op,
        details: details.into(),
    }
}

/// Проверяет, принадлежит ли размерность безразмерному семейству (`Dimensionless | Slope | Count`).
pub(crate) const fn is_dimless_or_count(q: Pq) -> bool {
    matches!(q, Pq::Dimensionless | Pq::Slope | Pq::Count)
}

/// Проверяет инвариант совместимости пары `(quantity, unit)` в рантайме (`Fail-Closed`).
pub(crate) const fn check_qty_unit(quantity: Pq, unit: UnitOfMeasure) -> Result<(), E> {
    if unit.is_compatible_with(quantity) {
        Ok(())
    } else {
        Err(E::Unit(UnitError::IncompatibleQuantities {
            from: quantity,
            to: unit.quantity(),
        }))
    }
}

/// Проверяет битовую длину `BigRational` против экспоненциального роста в `Cumulative`-модификаторах.
pub(crate) fn check_rational_bits(r: &ExactRational) -> Result<(), E> {
    if r.is_small() {
        return Ok(());
    }
    let big = r.to_big_rational();
    let max_b = big.numer().bits().max(big.denom().bits());
    if max_b > MAX_MODIFIER_RATIONAL_BITS {
        Err(E::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    } else {
        Ok(())
    }
}

/// Извлекает точное `i64` из `ExactRational`, если знаменатель равен `1` и число влезает в `i64`.
pub(crate) fn to_i64_if_fits(r: &ExactRational) -> Option<i64> {
    r.as_small_parts()
        .and_then(|(n, d)| (d == 1).then(|| i64::try_from(n).ok()).flatten())
}

/// Конвертирует аргумент числовой `RationalRange`-оси в `ExactRational` с контролем битности.
pub(crate) fn axis_arg_to_rational(arg: &Rv, axis: &TableAxis) -> Result<ExactRational, E> {
    if let Rv::Rational(v) | Rv::Quantity { value: v, .. } = arg {
        check_rational_bits(v)?;
    }
    let out = if let Some(unit) = axis.unit {
        arg.convert_to_unit(unit)?
    } else {
        match arg {
            Rv::Rational(v) => v.clone(),
            Rv::Int(n) => ExactRational::from_i64(*n),
            Rv::Quantity {
                value,
                quantity: quantity @ (Pq::Dimensionless | Pq::Slope),
                unit,
            } => {
                check_qty_unit(*quantity, *unit)?;
                unit.to_canonical_affine().to_canonical(value)
            }
            other => {
                return Err(type_err(
                    "axis_rational",
                    format!("ось `{}` не принимает {}", axis.name, other.kind_name()),
                ));
            }
        }
    };
    check_rational_bits(&out)?;
    Ok(out)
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
    let as_int = |r: &ExactRational| -> Result<Option<i64>, E> {
        check_rational_bits(r)?;
        if r.is_integer() {
            Ok(to_i64_if_fits(r))
        } else {
            Err(type_err(
                "axis_int",
                format!("нецелое число на оси `{}`", axis.name),
            ))
        }
    };
    match arg {
        Rv::Int(n) => Ok(Some(*n)),
        Rv::Rational(r) => as_int(r),
        Rv::Quantity {
            value,
            quantity: Pq::Count,
            unit,
        } => {
            check_qty_unit(Pq::Count, *unit)?;
            check_rational_bits(value)?;
            let canon = convert_exact(value, *unit, axis.unit.unwrap_or(UnitOfMeasure::Piece))?;
            as_int(&canon)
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

/// Конвертирует литеральный ключ `AxisKey::Exact` в `ExactRational` с контролем битности.
pub(crate) fn key_lit_to_rational(lit: &Lit, axis: &TableAxis) -> Result<ExactRational, E> {
    let out = match lit {
        Lit::Rational(v) => v.clone(),
        Lit::Int(n) => ExactRational::from_i64(*n),
        Lit::Quantity {
            value,
            quantity,
            unit,
        } => {
            check_qty_unit(*quantity, *unit)?;
            check_rational_bits(value)?;
            match axis.unit {
                Some(target) => convert_exact(value, *unit, target)?,
                None if matches!(quantity, Pq::Dimensionless | Pq::Slope) => {
                    unit.to_canonical_affine().to_canonical(value)
                }
                None if *quantity == Pq::Count && matches!(axis.domain, Dom::IntRange { .. }) => {
                    convert_exact(value, *unit, UnitOfMeasure::Piece)?
                }
                None => {
                    return Err(type_err(
                        "axis_key",
                        format!("размерный ключ на безразмерной оси `{}`", axis.name),
                    ));
                }
            }
        }
        _ => {
            return Err(type_err(
                "axis_key",
                format!("нечисловой ключ на оси `{}`", axis.name),
            ));
        }
    };
    check_rational_bits(&out)?;
    Ok(out)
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

/// Проверяет числовой `ModifierOp` (`Scale > 0`, порядок границ `Clamp` и лимиты битности).
fn validate_num_op(table_id: &str, op: &Op) -> Result<(), E> {
    match op {
        Op::Scale(k) if !k.is_positive() => Err(E::NonPositiveScale),
        Op::Scale(k) | Op::Add(k) => check_rational_bits(k),
        Op::Clamp { min, max } => {
            min.as_ref().map_or(Ok(()), check_rational_bits)?;
            max.as_ref().map_or(Ok(()), check_rational_bits)?;
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                return Err(E::EmptyClampedRange(table_id.to_owned()));
            }
            Ok(())
        }
        Op::OverrideCell(_) => Ok(()),
    }
}

/// Применяет числовой `ModifierOp` к `ExactRational` с Fail-Closed проверками и лимитом битности.
pub(crate) fn apply_rational_modifier(
    table_id: &str,
    v: &ExactRational,
    op: &Op,
) -> Result<ExactRational, E> {
    check_rational_bits(v)?;
    validate_num_op(table_id, op)?;
    let out = match op {
        Op::Scale(k) => v * k,
        Op::Add(d) => v + d,
        Op::Clamp { min, max } => {
            let v1 = min.as_ref().filter(|lo| v < *lo).unwrap_or(v);
            max.as_ref().filter(|hi| v1 > *hi).unwrap_or(v1).clone()
        }
        Op::OverrideCell(_) => v.clone(),
    };
    check_rational_bits(&out)?;
    Ok(out)
}

/// Применяет числовой `ModifierOp` к границам `Range` с Fail-Closed проверками и лимитом битности.
pub(crate) fn apply_range_modifier(
    table_id: &str,
    min: ExactRational,
    max: ExactRational,
    op: &Op,
) -> Result<(ExactRational, ExactRational), E> {
    if min > max {
        return Err(E::InvalidRangeBounds);
    }
    check_rational_bits(&min)?;
    check_rational_bits(&max)?;
    validate_num_op(table_id, op)?;
    let (lo, hi) = match op {
        Op::Scale(k) => (&min * k, &max * k),
        Op::Add(d) => (&min + d, &max + d),
        Op::Clamp { min: lo, max: hi } => (
            lo.as_ref().filter(|c| min < **c).cloned().unwrap_or(min),
            hi.as_ref().filter(|c| max > **c).cloned().unwrap_or(max),
        ),
        Op::OverrideCell(_) => (min, max),
    };
    if lo > hi {
        return Err(E::EmptyClampedRange(table_id.to_owned()));
    }
    check_rational_bits(&lo)?;
    check_rational_bits(&hi)?;
    Ok((lo, hi))
}

/// Преднормализованный ключ не-интерполируемой оси для `O(1)`/`O(K)` сравнения без повторных сортировок.
pub(crate) enum AnchorAxisKey<'a> {
    Num(ExactRational),
    Str(&'a str),
    Scope {
        include: Vec<ClassId>,
        exclude: Vec<ClassId>,
        include_subclasses: bool,
    },
    Raw(&'a AxisKey),
}

impl<'a> AnchorAxisKey<'a> {
    /// Строит нормализованный якорь ключа оси один раз на срез.
    pub(crate) fn from_key(key: &'a AxisKey, axis: &TableAxis) -> Result<Self, E> {
        match key {
            AxisKey::Exact(lit)
                if matches!(
                    axis.domain,
                    Dom::RationalRange { .. } | Dom::IntRange { .. }
                ) =>
            {
                Ok(Self::Num(key_lit_to_rational(lit, axis)?))
            }
            AxisKey::Exact(Lit::Enum(s) | Lit::String(s)) => Ok(Self::Str(s.as_str())),
            AxisKey::Exact(Lit::Class(c)) => Ok(Self::Scope {
                include: vec![*c],
                exclude: Vec::new(),
                include_subclasses: true,
            }),
            AxisKey::OntologyScope(sc) => Ok(Self::Scope {
                include: norm_classes(&sc.include_classes),
                exclude: norm_classes(&sc.exclude_classes),
                include_subclasses: sc.include_subclasses,
            }),
            other => Ok(Self::Raw(other)),
        }
    }

    /// Проверяет семантическую эквивалентность ключа `key` преднормализованному якорю.
    pub(crate) fn matches(&self, key: &AxisKey, axis: &TableAxis) -> Result<bool, E> {
        match (self, key) {
            (Self::Raw(a), b) => Ok(*a == b),
            (Self::Num(a), AxisKey::Exact(lb)) => Ok(*a == key_lit_to_rational(lb, axis)?),
            (Self::Str(a), AxisKey::Exact(Lit::Enum(b) | Lit::String(b))) => Ok(*a == b.as_str()),
            (
                Self::Scope {
                    include,
                    exclude,
                    include_subclasses,
                },
                AxisKey::Exact(Lit::Class(c)),
            ) => Ok(*include_subclasses && exclude.is_empty() && include.as_slice() == [*c]),
            (
                Self::Scope {
                    include,
                    exclude,
                    include_subclasses,
                },
                AxisKey::OntologyScope(sc),
            ) => Ok(*include_subclasses == sc.include_subclasses
                && classes_eq_norm(include, &sc.include_classes)
                && classes_eq_norm(exclude, &sc.exclude_classes)),
            _ => Ok(false),
        }
    }
}

/// Нормализует список `ClassId` сортировкой и дедупликацией (один раз при создании якоря).
fn norm_classes(xs: &[ClassId]) -> Vec<ClassId> {
    let mut v = xs.to_vec();
    if v.len() > 1 {
        v.sort_unstable();
        v.dedup();
    }
    v
}

/// Сравнивает отсортированный уникальный срез `norm` со срезом `raw` без heap-аллокаций (`<= 512`).
fn classes_eq_norm(norm: &[ClassId], raw: &[ClassId]) -> bool {
    if raw == norm {
        return true;
    }
    if norm.len() <= 512 {
        let mut seen = [0u64; 8];
        let mut matched = 0usize;
        for c in raw {
            let Ok(pos) = norm.binary_search(c) else {
                return false;
            };
            let bit = 1u64 << (pos & 63);
            if seen[pos >> 6] & bit == 0 {
                seen[pos >> 6] |= bit;
                matched += 1;
            }
        }
        return matched == norm.len();
    }
    norm_classes(raw) == norm
}
