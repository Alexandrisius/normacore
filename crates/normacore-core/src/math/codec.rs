//! Строковый разбор, каноническая сериализация (`serde`/`schemars`) и SMT-LIB2 экспорт `ExactRational`.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, Zero};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{ExactRational, MathError};

/// Максимальная по модулю экспонента в десятичной записи (защита от OOM в `BigInt::pow`).
const MAX_DECIMAL_EXPONENT: i32 = 1_000;

impl ExactRational {
    /// Разбирает точное число из десятичной (`"-12.5"`, `"1.25e-3"`) или дробной (`"-3/4"`) строки.
    ///
    /// Проход через `f64` полностью исключён; экспонента ограничена диапазоном `±1000`.
    pub fn from_decimal_str(raw: &str) -> Result<Self, MathError> {
        let s = raw.trim();
        if s.is_empty() {
            return Err(MathError::InvalidNumberFormat(raw.to_owned()));
        }
        if let Some((num_part, den_part)) = s.split_once('/') {
            if den_part.contains('/') {
                return Err(MathError::InvalidNumberFormat(raw.to_owned()));
            }
            let n = parse_signed_bigint(num_part.trim(), raw)?;
            let d = parse_signed_bigint(den_part.trim(), raw)?;
            if d.is_zero() {
                return Err(MathError::DivisionByZero);
            }
            return Ok(Self::from_big_canonical(BigRational::new(n, d)));
        }

        parse_decimal_scientific(s, raw)
    }

    /// Экспортирует рациональное число в канонический SMT-LIB2 2.6 литерал сорта `Real`.
    ///
    /// Формат совместим с `QF_LRA`, `QF_NRA` и `QF_LIRA` в Z3 и cvc5 без `to_real`:
    /// `"0.0"`, `"5.0"`, `"(- 5.0)"`, `"(/ 3.0 4.0)"`, `"(- (/ 3.0 4.0))"`.
    #[must_use]
    pub fn to_smtlib(&self) -> String {
        match self {
            Self::Small { num, den } => {
                if *num == 0 {
                    return String::from("0.0");
                }
                let abs_n = num.unsigned_abs();
                if *den == 1 {
                    if *num < 0 {
                        format!("(- {abs_n}.0)")
                    } else {
                        format!("{abs_n}.0")
                    }
                } else if *num < 0 {
                    format!("(- (/ {abs_n}.0 {den}.0))")
                } else {
                    format!("(/ {abs_n}.0 {den}.0)")
                }
            }
            Self::Big(b) => {
                if b.is_zero() {
                    return String::from("0.0");
                }
                let neg = b.is_negative();
                let abs_n = b.numer().abs();
                let d = b.denom();
                if b.is_integer() {
                    if neg {
                        format!("(- {abs_n}.0)")
                    } else {
                        format!("{abs_n}.0")
                    }
                } else if neg {
                    format!("(- (/ {abs_n}.0 {d}.0))")
                } else {
                    format!("(/ {abs_n}.0 {d}.0)")
                }
            }
        }
    }
}

/// Разбирает знаковое целое произвольной точности из ASCII-цифр.
fn parse_signed_bigint(s: &str, original: &str) -> Result<BigInt, MathError> {
    if s.is_empty() {
        return Err(MathError::InvalidNumberFormat(original.to_owned()));
    }
    let (neg, digits) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(MathError::InvalidNumberFormat(original.to_owned()));
    }
    let val = BigInt::parse_bytes(digits.as_bytes(), 10)
        .ok_or_else(|| MathError::InvalidNumberFormat(original.to_owned()))?;
    Ok(if neg { -val } else { val })
}

/// Разбирает десятичную запись с опциональной точкой и научной нотацией `e`/`E`.
fn parse_decimal_scientific(s: &str, original: &str) -> Result<ExactRational, MathError> {
    let (neg, unsigned) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };

    let (mantissa, exp10) = match unsigned.find(['e', 'E']) {
        Some(idx) => {
            let exp_str = &unsigned[idx + 1..];
            let exp = exp_str
                .parse::<i32>()
                .map_err(|_| MathError::InvalidNumberFormat(original.to_owned()))?;
            (&unsigned[..idx], exp)
        }
        None => (unsigned, 0i32),
    };

    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return Err(MathError::InvalidNumberFormat(original.to_owned()));
            }
            (i, f)
        }
        None => (mantissa, ""),
    };

    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(MathError::InvalidNumberFormat(original.to_owned()));
    }

    let frac_len =
        i32::try_from(frac_part.len()).map_err(|_| MathError::ExponentOutOfRange(i32::MAX))?;
    let total_exp = exp10
        .checked_sub(frac_len)
        .ok_or(MathError::ExponentOutOfRange(exp10))?;
    if !(-MAX_DECIMAL_EXPONENT..=MAX_DECIMAL_EXPONENT).contains(&total_exp) {
        return Err(MathError::ExponentOutOfRange(total_exp));
    }

    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    let mut num = BigInt::parse_bytes(digits.as_bytes(), 10)
        .ok_or_else(|| MathError::InvalidNumberFormat(original.to_owned()))?;
    if num.is_zero() {
        return Ok(ExactRational::zero());
    }
    if neg {
        num = -num;
    }

    let pow = BigInt::from(10u8).pow(total_exp.unsigned_abs());
    let big = if total_exp >= 0 {
        BigRational::from_integer(num * pow)
    } else {
        BigRational::new(num, pow)
    };
    Ok(ExactRational::from_big_canonical(big))
}

impl fmt::Display for ExactRational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Small { num, den } => {
                if *den == 1 {
                    write!(f, "{num}")
                } else {
                    write!(f, "{num}/{den}")
                }
            }
            Self::Big(b) => {
                if b.is_integer() {
                    write!(f, "{}", b.numer())
                } else {
                    write!(f, "{}/{}", b.numer(), b.denom())
                }
            }
        }
    }
}

impl FromStr for ExactRational {
    type Err = MathError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_decimal_str(s)
    }
}

impl Serialize for ExactRational {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ExactRational {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_decimal_str(&raw).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for ExactRational {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ExactRational")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^-?[0-9]+(/[1-9][0-9]*)?$",
            "description": "Точное рациональное число в каноническом формате `num` или `num/den` (`den > 0`)."
        })
    }
}
