//! Компактное хранение числовых параметров в Sparse Typed CSC (`ScaledI64` — ровно 8 байт, `ADR-0002`).

use std::borrow::Cow;
use std::num::NonZeroI128;

use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::ToPrimitive;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};

use super::rational::{ExactRationalRepr, gcd_u128};
use super::rounding::round_small_i128;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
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

    /// Возвращает `10^|scale|` как `u64` (для `|scale| <= 18` всегда `<= 10^18 < u64::MAX`).
    #[must_use]
    pub const fn factor_u64(self) -> u64 {
        let exp = self.0.unsigned_abs() as u32;
        10u64.pow(exp)
    }

    /// Возвращает `10^|scale|` как `u128` (для гарантированного `|scale| <= 18` всегда `<= 10^18`).
    #[must_use]
    pub const fn factor_u128(self) -> u128 {
        self.factor_u64() as u128
    }
}

impl TryFrom<i8> for ColumnScale {
    type Error = MathError;

    fn try_from(value: i8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl<'de> Deserialize<'de> for ColumnScale {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = i8::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for ColumnScale {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ColumnScale")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "integer",
            "minimum": -18,
            "maximum": 18,
            "description": "Десятичный показатель масштаба колонки CSC (`value = raw * 10^scale`, диапазон -18..=18)."
        })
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
    ///
    /// Работает полностью на стеке (0 heap-аллокаций): при `|scale| <= 18` результат
    /// гарантированно помещается в `ExactRational::Small`.
    #[must_use]
    pub fn to_exact(self, scale: ColumnScale) -> ExactRational {
        if self.0 == 0 {
            return ExactRational::zero();
        }
        let factor = scale.factor_u64();
        if scale.exponent() >= 0 {
            // `|i64::MIN| * 10^18 <= 9.23e36 < 1.7e38 == i128::MAX`: без переполнения и без `u128`-делений.
            return ExactRational::from_i128(i128::from(self.0) * i128::from(factor));
        }
        let mag = self.0.unsigned_abs();
        let g = gcd_u64(mag, factor);
        let n_red = i128::from(mag / g);
        let signed_n = if self.0 < 0 { -n_red } else { n_red };
        let d_red = i128::from(factor / g);
        match NonZeroI128::new(d_red) {
            Some(nz) => ExactRational::from_small_reduced_unchecked(signed_n, nz),
            None => ExactRational::zero(),
        }
    }

    /// Упаковывает `ExactRational` в `ScaledI64` строго без потери точности (zero-alloc fast-path).
    ///
    /// Возвращает `Err(MathError::InexactScaling)` для непредставимых дробей (например, `1/3`)
    /// и `Err(MathError::ScaledOverflow)` при выходе за границы `i64`.
    pub fn from_exact_lossless(
        value: &ExactRational,
        scale: ColumnScale,
    ) -> Result<Self, MathError> {
        if let ExactRationalRepr::Small { num, den } = &value.0 {
            if *num == 0 {
                return Ok(Self(0));
            }
            if let Some(res) = try_pack_small_lossless(*num, den.get(), scale) {
                return res;
            }
        }
        let scaled = shift_by_neg_scale(value, scale);
        if !scaled.is_integer() {
            return Err(MathError::InexactScaling);
        }
        let raw = scaled.numer().to_i64().ok_or(MathError::ScaledOverflow)?;
        Ok(Self(raw))
    }

    /// Упаковывает `ExactRational` в `ScaledI64` с явным режимом округления (zero-alloc fast-path).
    pub fn from_exact_rounded(
        value: &ExactRational,
        scale: ColumnScale,
        mode: RoundMode,
    ) -> Result<Self, MathError> {
        if let ExactRationalRepr::Small { num, den } = &value.0 {
            if *num == 0 {
                return Ok(Self(0));
            }
            if let Some(res) = try_pack_small_rounded(*num, den.get(), scale, mode) {
                return res;
            }
        }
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

/// Стековый fast-path без аллокаций для точной упаковки `Small` в `ScaledI64`.
///
/// Возвращает `None` только при переполнении промежуточного `i128` (передаёт в `BigRational`).
fn try_pack_small_lossless(
    num: i128,
    den: i128,
    scale: ColumnScale,
) -> Option<Result<ScaledI64, MathError>> {
    let factor = scale.factor_u128();
    let n_abs = num.unsigned_abs();
    let d_abs = den.unsigned_abs();
    if scale.exponent() >= 0 {
        // Требуется `num / (den * factor)` быть целым; т.к. `gcd(|num|, den) == 1`, нужно `den == 1` и `factor | |num|`.
        if d_abs != 1 || !n_abs.is_multiple_of(factor) {
            return Some(Err(MathError::InexactScaling));
        }
        let q = n_abs / factor;
        Some(signed_u128_to_i64(num < 0, q).map(ScaledI64))
    } else {
        // Требуется `(num * factor) / den` быть целым; т.к. `gcd(|num|, den) == 1`, нужно `den | factor`.
        if !factor.is_multiple_of(d_abs) {
            return Some(Err(MathError::InexactScaling));
        }
        let mult = factor / d_abs;
        let q = n_abs.checked_mul(mult)?;
        Some(signed_u128_to_i64(num < 0, q).map(ScaledI64))
    }
}

/// Стековый fast-path без аллокаций для упаковки `Small` с округлением в `ScaledI64`.
fn try_pack_small_rounded(
    num: i128,
    den: i128,
    scale: ColumnScale,
    mode: RoundMode,
) -> Option<Result<ScaledI64, MathError>> {
    let factor = i128::try_from(scale.factor_u128()).ok()?;
    let (s_num, s_den) = if scale.exponent() >= 0 {
        let g = gcd_u128(num.unsigned_abs(), scale.factor_u128());
        let g_i = i128::try_from(g).ok()?;
        let n_red = num / g_i;
        let f_red = factor / g_i;
        (n_red, den.checked_mul(f_red)?)
    } else {
        let g = gcd_u128(den.unsigned_abs(), scale.factor_u128());
        let g_i = i128::try_from(g).ok()?;
        let d_red = den / g_i;
        let f_red = factor / g_i;
        (num.checked_mul(f_red)?, d_red)
    };
    let rounded = round_small_i128(s_num, s_den, mode).ok()?;
    let raw = i64::try_from(rounded).map_err(|_| MathError::ScaledOverflow);
    Some(raw.map(ScaledI64))
}

/// Безопасно преобразует знак и модуль `u128` в `i64` (включая `i64::MIN`).
fn signed_u128_to_i64(negative: bool, mag: u128) -> Result<i64, MathError> {
    if negative {
        if mag == u128::from(i64::MIN.unsigned_abs()) {
            Ok(i64::MIN)
        } else {
            let pos = i64::try_from(mag).map_err(|_| MathError::ScaledOverflow)?;
            pos.checked_neg().ok_or(MathError::ScaledOverflow)
        }
    } else {
        i64::try_from(mag).map_err(|_| MathError::ScaledOverflow)
    }
}

/// Вычисляет НОД двух `u64` без программного 128-битного деления (быстрый путь CSC).
#[must_use]
const fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Умножает `value` на `10^(-scale)` в `BigRational` (fallback для `Big` и переполнений `i128`).
fn shift_by_neg_scale(value: &ExactRational, scale: ColumnScale) -> BigRational {
    let big = value.to_big_rational();
    let factor = BigInt::from(scale.factor_u128());
    if scale.exponent() >= 0 {
        big / BigRational::from_integer(factor)
    } else {
        big * BigRational::from_integer(factor)
    }
}
