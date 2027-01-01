//! Ядро точной рациональной арифметики `ExactRational` (`i128/NonZeroI128` + fallback `BigRational`).
//!
//! Инкапсулированное представление с `NonZeroI128` гарантирует на уровне типов:
//! `size_of::<ExactRational>() == 32` байт (2 значения на cache line), 0 `f64`, 0 скрытых округлений,
//! 0 паник на `i128::MIN` и единственность канонической формы (инварианты I8 и I9).

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::num::NonZeroI128;
use std::ops::{Add, Mul, Neg, Sub};

use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, ToPrimitive, Zero};

use super::MathError;

/// Единица как ненулевой знаменатель `NonZeroI128`.
const ONE_DEN: NonZeroI128 = match NonZeroI128::new(1) {
    Some(v) => v,
    None => NonZeroI128::MAX,
};

/// Гарантия времени компиляции, что `ONE_DEN == 1` и размер `ExactRational` <= 32 байт.
const _: () = assert!(ONE_DEN.get() == 1);
const _: () = assert!(std::mem::size_of::<ExactRational>() <= 32);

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

/// Приватное каноническое представление `ExactRational`.
///
/// Инварианты защищены инкапсуляцией:
/// - В `Small`: строго `den.get() > 0`, `gcd(|num|, den) == 1`; для нуля строго `num == 0, den == 1`.
/// - В `Big`: хранятся только значения, не помещающиеся в `Small`.
#[derive(Clone, Debug)]
pub(crate) enum ExactRationalRepr {
    /// Быстрая ветка без аллокаций в куче.
    Small {
        /// Сокращённый числитель.
        num: i128,
        /// Строго положительный сокращённый знаменатель.
        den: NonZeroI128,
    },
    /// Произвольная точность при выходе за пределы `i128`.
    Big(Box<BigRational>),
}

/// Точное рациональное число с быстрой стековой веткой `i128/NonZeroI128` и fallback в `BigRational`.
///
/// Поле инкапсулировано: невозможно сконструировать несокращённую дробь, неположительный знаменатель
/// или неканонический `Big`, что гарантирует строгое согласование `Eq`, `Ord`, `Hash` и `to_smtlib`.
#[derive(Clone, Debug)]
pub struct ExactRational(pub(crate) ExactRationalRepr);

impl ExactRational {
    /// Возвращает точный ноль (`0/1`).
    #[must_use]
    pub const fn zero() -> Self {
        Self(ExactRationalRepr::Small {
            num: 0,
            den: ONE_DEN,
        })
    }

    /// Возвращает точную единицу (`1/1`).
    #[must_use]
    pub const fn one() -> Self {
        Self(ExactRationalRepr::Small {
            num: 1,
            den: ONE_DEN,
        })
    }

    /// Создаёт точное рациональное число из `i64`.
    #[must_use]
    pub const fn from_i64(value: i64) -> Self {
        Self(ExactRationalRepr::Small {
            num: value as i128,
            den: ONE_DEN,
        })
    }

    /// Создаёт точное рациональное число из `i128`.
    #[must_use]
    pub const fn from_i128(value: i128) -> Self {
        Self(ExactRationalRepr::Small {
            num: value,
            den: ONE_DEN,
        })
    }

    /// Создаёт сокращённую рациональную дробь `num / den` с защитой от `den == 0` и `i128::MIN`.
    pub fn new(num: i128, den: i128) -> Result<Self, MathError> {
        if den == 0 {
            return Err(MathError::DivisionByZero);
        }
        if num == 0 {
            return Ok(Self::zero());
        }
        if den == 1 {
            return Ok(Self::from_i128(num));
        }

        let negative = (num < 0) ^ (den < 0);
        let n_abs = num.unsigned_abs();
        let d_abs = den.unsigned_abs();
        let g = gcd_u128(n_abs, d_abs);
        Self::from_sign_and_reduced_u128(negative, n_abs / g, d_abs / g)
    }

    /// Конструктор без деления для заведомо сокращённой канонической дроби `num / den` (`den > 0`).
    #[must_use]
    pub(crate) const fn from_small_reduced_unchecked(num: i128, den: NonZeroI128) -> Self {
        Self(ExactRationalRepr::Small { num, den })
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
            let den_nz = i128::try_from(d_red).ok().and_then(NonZeroI128::new);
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

            if let (Some(n), Some(d)) = (num_i128, den_nz) {
                return Ok(Self(ExactRationalRepr::Small { num: n, den: d }));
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
        if let (Some(n), Some(d_raw)) = (big.numer().to_i128(), big.denom().to_i128())
            && d_raw > 0
            && let Some(d) = NonZeroI128::new(d_raw)
        {
            return Self(ExactRationalRepr::Small { num: n, den: d });
        }
        Self(ExactRationalRepr::Big(Box::new(big)))
    }

    /// Возвращает пару `(num, den)` с `den > 0`, если число помещается в стековую ветку `Small`.
    #[must_use]
    pub const fn as_small_parts(&self) -> Option<(i128, i128)> {
        match &self.0 {
            ExactRationalRepr::Small { num, den } => Some((*num, den.get())),
            ExactRationalRepr::Big(_) => None,
        }
    }

    /// Преобразует значение в `BigRational` для операций, выходящих за пределы `i128`.
    #[must_use]
    pub fn to_big_rational(&self) -> BigRational {
        match &self.0 {
            ExactRationalRepr::Small { num, den } => {
                BigRational::new_raw(BigInt::from(*num), BigInt::from(den.get()))
            }
            ExactRationalRepr::Big(b) => (**b).clone(),
        }
    }

    /// Возвращает `true`, если число равно нулю.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        match &self.0 {
            ExactRationalRepr::Small { num, .. } => *num == 0,
            ExactRationalRepr::Big(b) => b.is_zero(),
        }
    }

    /// Возвращает `true`, если число строго больше нуля.
    #[must_use]
    pub fn is_positive(&self) -> bool {
        match &self.0 {
            ExactRationalRepr::Small { num, .. } => *num > 0,
            ExactRationalRepr::Big(b) => b.is_positive(),
        }
    }

    /// Возвращает `true`, если число строго меньше нуля.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        match &self.0 {
            ExactRationalRepr::Small { num, .. } => *num < 0,
            ExactRationalRepr::Big(b) => b.is_negative(),
        }
    }

    /// Возвращает `true`, если дробь представляет целое число (`den == 1`).
    #[must_use]
    pub fn is_integer(&self) -> bool {
        match &self.0 {
            ExactRationalRepr::Small { den, .. } => den.get() == 1,
            ExactRationalRepr::Big(b) => b.is_integer(),
        }
    }

    /// Возвращает `true`, если число хранится в быстрой стековой ветке без аллокации в куче.
    #[must_use]
    pub const fn is_small(&self) -> bool {
        matches!(self.0, ExactRationalRepr::Small { .. })
    }

    /// Возвращает модуль числа без паники на `i128::MIN`.
    #[must_use]
    pub fn abs(&self) -> Self {
        match &self.0 {
            ExactRationalRepr::Small { num, den } => {
                if *num >= 0 {
                    Self(ExactRationalRepr::Small {
                        num: *num,
                        den: *den,
                    })
                } else if let Some(neg_n) = num.checked_neg() {
                    Self(ExactRationalRepr::Small {
                        num: neg_n,
                        den: *den,
                    })
                } else {
                    Self::from_big_canonical(self.to_big_rational().abs())
                }
            }
            ExactRationalRepr::Big(b) => Self::from_big_canonical(b.abs()),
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
        if let (
            ExactRationalRepr::Small { num: n1, den: d1 },
            ExactRationalRepr::Small { num: n2, den: d2 },
        ) = (&self.0, &rhs.0)
        {
            let g1 = gcd_u128(n1.unsigned_abs(), n2.unsigned_abs());
            let g2 = gcd_u128(d1.get().unsigned_abs(), d2.get().unsigned_abs());
            let a_n = n1.unsigned_abs() / g1;
            let b_n = n2.unsigned_abs() / g1;
            let a_d = d1.get().unsigned_abs() / g2;
            let b_d = d2.get().unsigned_abs() / g2;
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

    /// Точное сложение с быстрыми путями для нулей и целых чисел (`den == 1`).
    #[must_use]
    pub fn checked_add_exact(&self, rhs: &Self) -> Self {
        if self.is_zero() {
            return rhs.clone();
        }
        if rhs.is_zero() {
            return self.clone();
        }
        if let (
            ExactRationalRepr::Small { num: n1, den: d1 },
            ExactRationalRepr::Small { num: n2, den: d2 },
        ) = (&self.0, &rhs.0)
        {
            let d1v = d1.get();
            let d2v = d2.get();
            // Быстрый путь для целых чисел без вызовов `gcd_u128`.
            if d1v == 1 && d2v == 1 {
                if let Some(sum) = n1.checked_add(*n2) {
                    return Self::from_i128(sum);
                }
            } else if d1v == d2v {
                if let Some(sum) = n1.checked_add(*n2)
                    && let Ok(res) = Self::new(sum, d1v)
                {
                    return res;
                }
            } else {
                let g = gcd_u128(d1v.unsigned_abs(), d2v.unsigned_abs());
                let d1_red = d1v.unsigned_abs() / g;
                let d2_red = d2v.unsigned_abs() / g;
                if let (Ok(d1_i), Ok(d2_i)) = (i128::try_from(d1_red), i128::try_from(d2_red))
                    && let (Some(t1), Some(t2), Some(den)) = (
                        n1.checked_mul(d2_i),
                        n2.checked_mul(d1_i),
                        d1v.checked_mul(d2_i),
                    )
                    && let Some(num) = t1.checked_add(t2)
                    && let Ok(res) = Self::new(num, den)
                {
                    return res;
                }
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
        if let (
            ExactRationalRepr::Small { num: n1, den: d1 },
            ExactRationalRepr::Small { num: n2, den: d2 },
        ) = (&self.0, &rhs.0)
        {
            let d1v = d1.get();
            let d2v = d2.get();
            if d1v == 1
                && d2v == 1
                && let Some(prod) = n1.checked_mul(*n2)
            {
                return Self::from_i128(prod);
            }
            let g1 = gcd_u128(n1.unsigned_abs(), d2v.unsigned_abs());
            let g2 = gcd_u128(n2.unsigned_abs(), d1v.unsigned_abs());
            let a_n = n1.unsigned_abs() / g1;
            let b_d = d2v.unsigned_abs() / g1;
            let b_n = n2.unsigned_abs() / g2;
            let a_d = d1v.unsigned_abs() / g2;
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
        self.to_big_rational().to_f64().unwrap_or(f64::NAN)
    }
}

impl Default for ExactRational {
    fn default() -> Self {
        Self::zero()
    }
}

impl PartialEq for ExactRational {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (
                ExactRationalRepr::Small { num: n1, den: d1 },
                ExactRationalRepr::Small { num: n2, den: d2 },
            ) => n1 == n2 && d1 == d2,
            (ExactRationalRepr::Big(a), ExactRationalRepr::Big(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for ExactRational {}

impl Hash for ExactRational {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0 {
            ExactRationalRepr::Small { num, den } => {
                0u8.hash(state);
                num.hash(state);
                den.get().hash(state);
            }
            ExactRationalRepr::Big(b) => {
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
        if let (
            ExactRationalRepr::Small { num: n1, den: d1 },
            ExactRationalRepr::Small { num: n2, den: d2 },
        ) = (&self.0, &other.0)
        {
            if d1 == d2 {
                return n1.cmp(n2);
            }
            if *n1 < 0 && *n2 >= 0 {
                return Ordering::Less;
            }
            if *n1 >= 0 && *n2 < 0 {
                return Ordering::Greater;
            }
            if let (Some(lhs), Some(rhs)) = (n1.checked_mul(d2.get()), n2.checked_mul(d1.get())) {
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
        match &self.0 {
            ExactRationalRepr::Small { num, den } => {
                if let Some(neg_n) = num.checked_neg() {
                    ExactRational(ExactRationalRepr::Small {
                        num: neg_n,
                        den: *den,
                    })
                } else {
                    ExactRational::from_big_canonical(-self.to_big_rational())
                }
            }
            ExactRationalRepr::Big(b) => ExactRational::from_big_canonical(-(**b).clone()),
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
