//! Явные режимы округления `ExactRational` с тождественной семантикой для Rust VM и SMT-LIB2 `LIRA`.

use std::cmp::Ordering;

use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{Signed, Zero};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{ExactRational, MathError};

/// Режим явного округления (узел `Round` в Core IR, инварианты I8 и I9).
///
/// Все четыре режима имеют однозначную линейную формулу в SMT-LIB2 (`LIRA`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoundMode {
    /// Наибольшее целое `<= x` (математический `floor`, совпадает с SMT-LIB2 `to_int`).
    Floor,
    /// Наименьшее целое `>= x` (математический `ceil`).
    Ceil,
    /// Строительное/математическое округление половин от нуля (`1.5 -> 2`, `-1.5 -> -2`).
    HalfUp,
    /// Банковское округление половин к ближайшему чётному (`0.5 -> 0`, `1.5 -> 2`, `-0.5 -> 0`, `-1.5 -> -2`).
    HalfEven,
}

impl ExactRational {
    /// Округляет рациональное число до целого `BigInt` без риска переполнения `2 * rem` или `i128::MAX`.
    #[must_use]
    pub fn round_to_integer(&self, mode: RoundMode) -> BigInt {
        match self {
            Self::Small { num, den } => round_small_to_bigint(*num, *den, mode),
            Self::Big(b) => round_big_to_bigint(b, mode),
        }
    }

    /// Округляет число к сетке с явным положительным шагом `step` (например, `0.01`, `1`, `50`).
    ///
    /// Возвращает `Err(MathError::NonPositiveRoundStep)`, если `step <= 0`.
    pub fn round_to_step(&self, step: &Self, mode: RoundMode) -> Result<Self, MathError> {
        if !step.is_positive() {
            return Err(MathError::NonPositiveRoundStep);
        }
        let quotient = self.checked_div(step)?;
        let rounded_units = quotient.round_to_integer(mode);
        let units_rat = Self::from_big_canonical(BigRational::from_integer(rounded_units));
        Ok(units_rat.checked_mul_exact(step))
    }
}

/// Округляет каноническую `Small` дробь (`den > 0`) к целому `BigInt` без переполнений.
fn round_small_to_bigint(num: i128, den: i128, mode: RoundMode) -> BigInt {
    let q = num.div_euclid(den);
    let r = num.rem_euclid(den);
    if r == 0 {
        return BigInt::from(q);
    }

    // При `0 < r < den` величина `den - r` строго положительна и не переполняется.
    let add_one = match mode {
        RoundMode::Floor => false,
        RoundMode::Ceil => true,
        RoundMode::HalfUp => match r.cmp(&(den - r)) {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal => q >= 0,
        },
        RoundMode::HalfEven => match r.cmp(&(den - r)) {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal => q.rem_euclid(2) != 0,
        },
    };

    if add_one {
        match q.checked_add(1) {
            Some(next) => BigInt::from(next),
            None => BigInt::from(q) + BigInt::from(1u8),
        }
    } else {
        BigInt::from(q)
    }
}

/// Округляет произвольную `BigRational` (`denom > 0`) к целому `BigInt` по Евклидову делению.
fn round_big_to_bigint(value: &BigRational, mode: RoundMode) -> BigInt {
    let n = value.numer();
    let d = value.denom();
    let (q, r) = n.div_mod_floor(d);
    if r.is_zero() {
        return q;
    }

    let d_minus_r = d - &r;
    let add_one = match mode {
        RoundMode::Floor => false,
        RoundMode::Ceil => true,
        RoundMode::HalfUp => match r.cmp(&d_minus_r) {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal => !q.is_negative(),
        },
        RoundMode::HalfEven => match r.cmp(&d_minus_r) {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal => q.is_odd(),
        },
    };

    if add_one { q + BigInt::from(1u8) } else { q }
}
