//! Компактное хранение числовых параметров в Sparse Typed CSC (`ScaledI64` — ровно 8 байт, `ADR-0002`).

use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::ToPrimitive;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{ExactRational, MathError, RoundMode};

/// Минимальный допустимый десятичный показатель масштаба колонки CSC (`10^-18`).
pub const MIN_COLUMN_SCALE: i8 = -18;
/// Максимальный допустимый десятичный показатель масштаба колонки CSC (`10^18`).
pub const MAX_COLUMN_SCALE: i8 = 18;

/// Гарантия времени компиляции, что `ScaledI64` занимает ровно 8 байт в плотных колонках CSC.
const _: () = assert!(std::mem::size_of::<ScaledI64>() == 8);

/// Компактное 8-байтное масштабированное целое для хранения 50–100M параметров в CSC.
///
/// Реальное значение восстанавливается по формуле `value = raw * 10^scale` (`ColumnScale`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ScaledI64(pub i64);

/// Валидированный десятичный масштаб колонки CSC (`-18..=18`).
///
/// Жёсткая конвенция знака: `значение = raw * 10^scale`.
/// Например, `ColumnScale(-3)` означает шаг `0.001` (миллиметры в метрах: `raw = 1500` → `1.500 м`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ColumnScale(i8);

impl ColumnScale {
    /// Создаёт масштаб колонки с проверкой диапазона `-18..=18`.
    pub const fn new(scale: i8) -> Result<Self, MathError> {
        if scale < MIN_COLUMN_SCALE || scale > MAX_COLUMN_SCALE {
            return Err(MathError::InvalidColumnScale(scale));
        }
        Ok(Self(scale))
    }

    /// Возвращает показатель степени `10^scale`.
    #[must_use]
    pub const fn exponent(self) -> i8 {
        self.0
    }

    /// Возвращает `10^|scale|` как `u128` (для `|scale| <= 18` всегда помещается в `u128`).
    #[must_use]
    pub const fn factor_u128(self) -> u128 {
        let exp = self.0.unsigned_abs() as u32;
        10u128.pow(exp)
    }
}

/// Ячейка числовой колонки CSC с бесшовной поддержкой переполнения и непредставимых дробей.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ScaledColumnValue {
    /// Быстрое 8-байтное значение в основном плотном векторе колонки.
    Inline(ScaledI64),
    /// Редкая overflow-запись (переполнение `i64` или периодическая дробь вроде `1/3`).
    Overflow(ExactRational),
}

impl ScaledI64 {
    /// Преобразует `ScaledI64` с заданным масштабом `value = raw * 10^scale` в точное `ExactRational`.
    #[must_use]
    pub fn to_exact(self, scale: ColumnScale) -> ExactRational {
        if self.0 == 0 {
            return ExactRational::zero();
        }
        let exp = scale.exponent();
        let factor = scale.factor_u128();
        if exp >= 0 {
            // `|i64::MIN| * 10^18 <= 9.23e36 < 1.7e38 == i128::MAX`, переполнение невозможно.
            let neg = self.0 < 0;
            let mag = u128::from(self.0.unsigned_abs()) * factor;
            ExactRational::from_sign_and_reduced_u128(neg, mag, 1).unwrap_or_default()
        } else {
            let neg = self.0 < 0;
            let mag = u128::from(self.0.unsigned_abs());
            let g = super::rational::gcd_u128(mag, factor);
            ExactRational::from_sign_and_reduced_u128(neg, mag / g, factor / g).unwrap_or_default()
        }
    }

    /// Упаковывает `ExactRational` в `ScaledI64` строго без потери точности.
    ///
    /// Возвращает `Err(MathError::InexactScaling)` для непредставимых дробей (например, `1/3`)
    /// и `Err(MathError::ScaledOverflow)` при выходе за границы `i64`.
    pub fn from_exact_lossless(
        value: &ExactRational,
        scale: ColumnScale,
    ) -> Result<Self, MathError> {
        let scaled = shift_by_neg_scale(value, scale);
        if !scaled.is_integer() {
            return Err(MathError::InexactScaling);
        }
        let raw = scaled.numer().to_i64().ok_or(MathError::ScaledOverflow)?;
        Ok(Self(raw))
    }

    /// Упаковывает `ExactRational` в `ScaledI64` с явным режимом округления.
    pub fn from_exact_rounded(
        value: &ExactRational,
        scale: ColumnScale,
        mode: RoundMode,
    ) -> Result<Self, MathError> {
        let scaled = shift_by_neg_scale(value, scale);
        let scaled_rat = ExactRational::from_big_canonical(scaled);
        let rounded = scaled_rat.round_to_integer(mode);
        let raw = rounded.to_i64().ok_or(MathError::ScaledOverflow)?;
        Ok(Self(raw))
    }
}

impl ScaledColumnValue {
    /// Упаковывает `ExactRational` без потери точности: при невозможности inline уходит в `Overflow`.
    #[must_use]
    pub fn from_exact_lossless(value: &ExactRational, scale: ColumnScale) -> Self {
        match ScaledI64::from_exact_lossless(value, scale) {
            Ok(inline) => Self::Inline(inline),
            Err(_) => Self::Overflow(value.clone()),
        }
    }

    /// Восстанавливает точное `ExactRational` из значения колонки CSC.
    #[must_use]
    pub fn to_exact(&self, scale: ColumnScale) -> ExactRational {
        match self {
            Self::Inline(v) => v.to_exact(scale),
            Self::Overflow(r) => r.clone(),
        }
    }
}

/// Умножает `value` на `10^(-scale)` для получения сырого значения в единицах колонки.
fn shift_by_neg_scale(value: &ExactRational, scale: ColumnScale) -> BigRational {
    let big = value.to_big_rational();
    let factor = BigInt::from(scale.factor_u128());
    if scale.exponent() >= 0 {
        big / BigRational::from_integer(factor)
    } else {
        big * BigRational::from_integer(factor)
    }
}
