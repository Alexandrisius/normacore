//! Реализации стандартных трейтов сравнения, хеширования и операторов для `ExactRational`.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::ops::{Add, Mul, Neg, Sub};

use super::rational::{ExactRational, ExactRationalRepr};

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
