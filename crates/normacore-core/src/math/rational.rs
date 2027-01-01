//! Ядро точной рациональной арифметики `ExactRational` (`i128/i128` + автоматический fallback `BigRational`).
//!
//! Гарантирует 0 `f64`, 0 скрытых округлений, 0 паник на `i128::MIN` и единственность канонической формы
//! (инварианты I8 и I9).

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::ops::{Add, Mul, Neg, Sub};

use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, ToPrimitive, Zero};

use super::MathError;

/// Вычисляет наибольший общий делитель двух беззнаковых 128-битных целых без риска паники.
#[must_use]
pub(crate) const fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Точное рациональное число с быстрой стековой веткой `i128/i128` и автоматическим fallback в `BigRational`.
///
/// Канонические инварианты:
/// - В `Small`: строго `den > 0`, `gcd(|num|, den) == 1`; для нуля строго `num == 0, den == 1`.
/// - В `Big`: хранятся только значения, числитель или знаменатель которых не помещается в `i128`
///   с `den > 0`. Любой результат операции автоматически сужается обратно в `Small`, когда это возможно.
#[derive(Clone, Debug)]
pub enum ExactRational {
    /// Быстрая ветка без аллокаций в куче.
    Small {
        /// Сокращённый числитель.
        num: i128,
        /// Строго положительный сокращённый знаменатель.
        den: i128,
    },
    /// Произвольная точность при выходе за пределы `i128`.
    Big(Box<BigRational>),
}

impl ExactRational {
    /// Возвращает точный ноль (`0/1`).
    #[must_use]
    pub const fn zero() -> Self {
        Self::Small { num: 0, den: 1 }
    }

    /// Возвращает точную единицу (`1/1`).
    #[must_use]
    pub const fn one() -> Self {
        Self::Small { num: 1, den: 1 }
    }

    /// Создаёт точное рациональное число из `i64`.
    #[must_use]
    pub const fn from_i64(value: i64) -> Self {
        Self::Small {
            num: value as i128,
            den: 1,
        }
    }

    /// Создаёт точное рациональное число из `i128`.
    #[must_use]
    pub const fn from_i128(value: i128) -> Self {
        Self::Small { num: value, den: 1 }
    }

    /// Создаёт сокращённую рациональную дробь `num / den` с защитой от `den == 0` и `i128::MIN`.
    pub fn new(num: i128, den: i128) -> Result<Self, MathError> {
        if den == 0 {
            return Err(MathError::DivisionByZero);
        }
        if num == 0 {
            return Ok(Self::zero());
        }

        let negative = (num < 0) ^ (den < 0);
        let n_abs = num.unsigned_abs();
        let d_abs = den.unsigned_abs();
        let g = gcd_u128(n_abs, d_abs);
        let n_red = n_abs / g;
        let d_red = d_abs / g;

        Self::from_sign_and_reduced_u128(negative, n_red, d_red)
    }

    /// Строит каноническое значение из уже сокращённых беззнаковых `n_red / d_red` (`d_red > 0`).
    pub(crate) fn from_sign_and_reduced_u128(
        negative: bool,
        n_red: u128,
        d_red: u128,
    ) -> Result<Self, MathError> {
        if d_red == 0 {
            return Err(MathError::DivisionByZero);
        }
        if n_red == 0 {
            return Ok(Self::zero());
        }

        let max_i128 = i128::MAX.unsigned_abs();
        let min_i128_abs = i128::MIN.unsigned_abs();

        if d_red <= max_i128 {
            let den_i128 = i128::try_from(d_red).ok();
            let num_i128 = if negative {
                if n_red == min_i128_abs {
                    Some(i128::MIN)
                } else if n_red <= max_i128 {
                    i128::try_from(n_red).ok().and_then(i128::checked_neg)
                } else {
                    None
                }
            } else {
                i128::try_from(n_red).ok()
            };

            if let (Some(n), Some(d)) = (num_i128, den_i128) {
                return Ok(Self::Small { num: n, den: d });
            }
        }

        let mut big_n = BigInt::from(n_red);
        if negative {
            big_n = -big_n;
        }
        let big_d = BigInt::from(d_red);
        Ok(Self::from_big_canonical(BigRational::new(big_n, big_d)))
    }

    /// Создаёт каноническое `ExactRational` из `BigRational`, сужая в `Small`, когда влезает в `i128`.
    #[must_use]
    pub fn from_big_canonical(big: BigRational) -> Self {
        if big.is_zero() {
            return Self::zero();
        }
        if let (Some(n), Some(d)) = (big.numer().to_i128(), big.denom().to_i128())
            && d > 0
        {
            return Self::Small { num: n, den: d };
        }
        Self::Big(Box::new(big))
    }

    /// Преобразует значение в `BigRational` для операций, выходящих за пределы `i128`.
    #[must_use]
    pub fn to_big_rational(&self) -> BigRational {
        match self {
            Self::Small { num, den } => {
                BigRational::new_raw(BigInt::from(*num), BigInt::from(*den))
            }
            Self::Big(b) => (**b).clone(),
        }
    }

    /// Возвращает `true`, если число равно нулю.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        match self {
            Self::Small { num, .. } => *num == 0,
            Self::Big(b) => b.is_zero(),
        }
    }

    /// Возвращает `true`, если число строго больше нуля.
    #[must_use]
    pub fn is_positive(&self) -> bool {
        match self {
            Self::Small { num, .. } => *num > 0,
            Self::Big(b) => b.is_positive(),
        }
    }

    /// Возвращает `true`, если число строго меньше нуля.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        match self {
            Self::Small { num, .. } => *num < 0,
            Self::Big(b) => b.is_negative(),
        }
    }

    /// Возвращает `true`, если дробь представляет целое число (`den == 1`).
    #[must_use]
    pub fn is_integer(&self) -> bool {
        match self {
            Self::Small { den, .. } => *den == 1,
            Self::Big(b) => b.is_integer(),
        }
    }

    /// Возвращает `true`, если число хранится в быстрой ветке без аллокации в куче.
    #[must_use]
    pub const fn is_small(&self) -> bool {
        matches!(self, Self::Small { .. })
    }

    /// Возвращает модуль числа без паники на `i128::MIN`.
    #[must_use]
    pub fn abs(&self) -> Self {
        match self {
            Self::Small { num, den } => {
                if *num >= 0 {
                    Self::Small {
                        num: *num,
                        den: *den,
                    }
                } else if let Some(neg_n) = num.checked_neg() {
                    Self::Small {
                        num: neg_n,
                        den: *den,
                    }
                } else {
                    Self::from_big_canonical(self.to_big_rational().abs())
                }
            }
            Self::Big(b) => Self::from_big_canonical(b.abs()),
        }
    }

    /// Точное деление с явной защитой от нуля (`den == 0 -> Err(MathError::DivisionByZero)`).
    ///
    /// Стандартный `std::ops::Div` намеренно не реализуется ради инварианта отсутствия паник.
    pub fn checked_div(&self, rhs: &Self) -> Result<Self, MathError> {
        if rhs.is_zero() {
            return Err(MathError::DivisionByZero);
        }
        if self.is_zero() {
            return Ok(Self::zero());
        }
        if let (Self::Small { num: n1, den: d1 }, Self::Small { num: n2, den: d2 }) = (self, rhs) {
            // Перекрёстное сокращение до умножения минимизирует переполнения i128.
            let g1 = gcd_u128(n1.unsigned_abs(), n2.unsigned_abs());
            let g2 = gcd_u128(d1.unsigned_abs(), d2.unsigned_abs());
            let a_n = n1.unsigned_abs() / g1;
            let b_n = n2.unsigned_abs() / g1;
            let a_d = d1.unsigned_abs() / g2;
            let b_d = d2.unsigned_abs() / g2;
            if let (Some(num_u), Some(den_u)) = (a_n.checked_mul(b_d), a_d.checked_mul(b_n)) {
                let negative = (*n1 < 0) ^ (*n2 < 0);
                return Self::from_sign_and_reduced_u128(negative, num_u, den_u);
            }
        }
        Ok(Self::from_big_canonical(
            self.to_big_rational() / rhs.to_big_rational(),
        ))
    }

    /// Возвращает обратное число `1 / self` с защитой от нуля.
    pub fn checked_recip(&self) -> Result<Self, MathError> {
        Self::one().checked_div(self)
    }

    /// Точное сложение (быстрый путь в `i128` с автоматическим fallback в `BigRational`).
    #[must_use]
    pub fn checked_add_exact(&self, rhs: &Self) -> Self {
        if let (Self::Small { num: n1, den: d1 }, Self::Small { num: n2, den: d2 }) = (self, rhs) {
            let g = gcd_u128(d1.unsigned_abs(), d2.unsigned_abs());
            let d1_red = d1.unsigned_abs() / g;
            let d2_red = d2.unsigned_abs() / g;
            if let (Ok(d1_i), Ok(d2_i)) = (i128::try_from(d1_red), i128::try_from(d2_red))
                && let (Some(t1), Some(t2), Some(den)) = (
                    n1.checked_mul(d2_i),
                    n2.checked_mul(d1_i),
                    d1.checked_mul(d2_i),
                )
                && let Some(num) = t1.checked_add(t2)
                && let Ok(res) = Self::new(num, den)
            {
                return res;
            }
        }
        Self::from_big_canonical(self.to_big_rational() + rhs.to_big_rational())
    }

    /// Точное умножение (перекрёстное сокращение в `u128`, fallback в `BigRational`).
    #[must_use]
    pub fn checked_mul_exact(&self, rhs: &Self) -> Self {
        if self.is_zero() || rhs.is_zero() {
            return Self::zero();
        }
        if let (Self::Small { num: n1, den: d1 }, Self::Small { num: n2, den: d2 }) = (self, rhs) {
            let g1 = gcd_u128(n1.unsigned_abs(), d2.unsigned_abs());
            let g2 = gcd_u128(n2.unsigned_abs(), d1.unsigned_abs());
            let a_n = n1.unsigned_abs() / g1;
            let b_d = d2.unsigned_abs() / g1;
            let b_n = n2.unsigned_abs() / g2;
            let a_d = d1.unsigned_abs() / g2;
            if let (Some(num_u), Some(den_u)) = (a_n.checked_mul(b_n), a_d.checked_mul(b_d)) {
                let negative = (*n1 < 0) ^ (*n2 < 0);
                if let Ok(res) = Self::from_sign_and_reduced_u128(negative, num_u, den_u) {
                    return res;
                }
            }
        }
        Self::from_big_canonical(self.to_big_rational() * rhs.to_big_rational())
    }

    /// Приближённое преобразование в `f64` строго для UI/отчётов и визуализации (никогда для VM/Z3).
    #[must_use]
    pub fn to_f64_lossy(&self) -> f64 {
        let big = self.to_big_rational();
        big.to_f64().unwrap_or(f64::NAN)
    }
}

impl Default for ExactRational {
    fn default() -> Self {
        Self::zero()
    }
}

impl PartialEq for ExactRational {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Small { num: n1, den: d1 }, Self::Small { num: n2, den: d2 }) => {
                n1 == n2 && d1 == d2
            }
            (Self::Big(a), Self::Big(b)) => a == b,
            // Инвариант канонизации гарантирует, что Small и Big не пересекаются.
            _ => false,
        }
    }
}

impl Eq for ExactRational {}

impl Hash for ExactRational {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Small { num, den } => {
                0u8.hash(state);
                num.hash(state);
                den.hash(state);
            }
            Self::Big(b) => {
                1u8.hash(state);
                b.numer().hash(state);
                b.denom().hash(state);
            }
        }
    }
}

impl PartialOrd for ExactRational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ExactRational {
    fn cmp(&self, other: &Self) -> Ordering {
        if let (Self::Small { num: n1, den: d1 }, Self::Small { num: n2, den: d2 }) = (self, other)
        {
            // Быстрое перекрёстное сравнение без деления и аллокаций.
            if let (Some(lhs), Some(rhs)) = (n1.checked_mul(*d2), n2.checked_mul(*d1)) {
                return lhs.cmp(&rhs);
            }
        }
        self.to_big_rational().cmp(&other.to_big_rational())
    }
}

impl Neg for ExactRational {
    type Output = Self;

    fn neg(self) -> Self::Output {
        -&self
    }
}

impl Neg for &ExactRational {
    type Output = ExactRational;

    fn neg(self) -> Self::Output {
        match self {
            ExactRational::Small { num, den } => {
                if let Some(neg_n) = num.checked_neg() {
                    ExactRational::Small {
                        num: neg_n,
                        den: *den,
                    }
                } else {
                    ExactRational::from_big_canonical(-self.to_big_rational())
                }
            }
            ExactRational::Big(b) => ExactRational::from_big_canonical(-(**b).clone()),
        }
    }
}

impl Add for ExactRational {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        self.checked_add_exact(&rhs)
    }
}

impl Add for &ExactRational {
    type Output = ExactRational;
    fn add(self, rhs: Self) -> Self::Output {
        self.checked_add_exact(rhs)
    }
}

impl Sub for ExactRational {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self::Output {
        self.checked_add_exact(&(-rhs))
    }
}

impl Sub for &ExactRational {
    type Output = ExactRational;
    fn sub(self, rhs: Self) -> Self::Output {
        self.checked_add_exact(&(-rhs))
    }
}

impl Mul for ExactRational {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self::Output {
        self.checked_mul_exact(&rhs)
    }
}

impl Mul for &ExactRational {
    type Output = ExactRational;
    fn mul(self, rhs: Self) -> Self::Output {
        self.checked_mul_exact(rhs)
    }
}

impl From<i64> for ExactRational {
    fn from(value: i64) -> Self {
        Self::from_i64(value)
    }
}

impl From<i128> for ExactRational {
    fn from(value: i128) -> Self {
        Self::from_i128(value)
    }
}
