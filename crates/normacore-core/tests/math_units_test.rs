//! Комплексные unit- и `proptest`-тесты Шага 1 крейта `normacore-core`:
//! `ExactRational`, `RoundMode`, `ScaledI64`/`ColumnScale`/`ScaledColumnValue`,
//! `UnitOfMeasure`/`PhysicalQuantity`/`convert_exact`, `NormDate`,
//! `ModelFederation`/`ModelShard`, доменные ID и статусы соответствия.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::mem::{align_of, size_of};
use std::str::FromStr;

use glam::DVec3;
use num_bigint::BigInt;
use num_rational::BigRational;
use proptest::prelude::*;
use schemars::schema_for;
use serde_json::Value;

use normacore_core::math::scaled::{MAX_COLUMN_SCALE, MIN_COLUMN_SCALE};
use normacore_core::{
    AffineConversion, ClassId, ColumnScale, ComplianceStatus, ComplianceVerdict, DateError,
    DeonticModality, EntityId, ExactRational, FederationDiscipline, FederationError,
    GeometryQuality, GlobalEntityKey, IfcSchemaVersion, MathError, ModelFederation, NormDate,
    PhysicalQuantity, PropId, RelationId, RoleId, RoundMode, ScaledColumnValue, ScaledI64, ShardId,
    ShardRegistration, StringId, SubstantiationKind, SubstantiationRef, UnitError, UnitOfMeasure,
    convert_exact,
};

/// Вспомогательные конструкторы и стратегии `proptest` (помечены `#[cfg(test)]` для `clippy`).
#[cfg(test)]
mod support {
    use super::*;

    /// Пары линейных единиц одной размерности для `proptest` round-trip конвертации.
    pub const LINEAR_UNIT_PAIRS: &[(UnitOfMeasure, UnitOfMeasure)] = &[
        (UnitOfMeasure::Meter, UnitOfMeasure::Millimeter),
        (UnitOfMeasure::Centimeter, UnitOfMeasure::Kilometer),
        (UnitOfMeasure::SquareMeter, UnitOfMeasure::SquareMillimeter),
        (UnitOfMeasure::SquareCentimeter, UnitOfMeasure::Hectare),
        (UnitOfMeasure::CubicMeter, UnitOfMeasure::Liter),
        (UnitOfMeasure::Liter, UnitOfMeasure::CubicMillimeter),
        (UnitOfMeasure::Degree, UnitOfMeasure::ArcSecond),
        (UnitOfMeasure::Grad, UnitOfMeasure::Turn),
        (UnitOfMeasure::ArcMinute, UnitOfMeasure::Grad),
        (UnitOfMeasure::Kilogram, UnitOfMeasure::Gram),
        (UnitOfMeasure::Tonne, UnitOfMeasure::Gram),
        (UnitOfMeasure::Second, UnitOfMeasure::Hour),
        (UnitOfMeasure::Minute, UnitOfMeasure::Hour),
        (UnitOfMeasure::MeterPerSecond, UnitOfMeasure::MeterPerMinute),
        (
            UnitOfMeasure::CubicMeterPerSecond,
            UnitOfMeasure::CubicMeterPerHour,
        ),
        (
            UnitOfMeasure::LiterPerSecond,
            UnitOfMeasure::CubicMeterPerHour,
        ),
        (UnitOfMeasure::Pascal, UnitOfMeasure::Megapascal),
        (UnitOfMeasure::Bar, UnitOfMeasure::Kilopascal),
        (UnitOfMeasure::Newton, UnitOfMeasure::Kilonewton),
        (UnitOfMeasure::Watt, UnitOfMeasure::Kilowatt),
        (UnitOfMeasure::Joule, UnitOfMeasure::KilowattHour),
        (UnitOfMeasure::Ratio, UnitOfMeasure::Percent),
        (UnitOfMeasure::Percent, UnitOfMeasure::Permille),
        (UnitOfMeasure::CelsiusDelta, UnitOfMeasure::KelvinDelta),
    ];

    /// Короткий конструктор валидной рациональной дроби `num / den` для тестов.
    pub fn rat(num: i128, den: i128) -> ExactRational {
        ExactRational::new(num, den).expect("тестовый знаменатель должен быть ненулевым")
    }

    /// Вычисляет 64-битный хеш произвольного `Hash`-значения для проверки инварианта `Eq`/`Hash`.
    pub fn hash_of<T: Hash>(value: &T) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    /// Создаёт типовую заявку на регистрацию IFC-шарда в `ModelFederation`.
    pub fn shard_reg(name: &str, entity_count: u32, offset: DVec3) -> ShardRegistration {
        ShardRegistration {
            name: name.to_owned(),
            discipline: FederationDiscipline::Architecture,
            source_schema: IfcSchemaVersion::Ifc4,
            content_hash_xxh3: 0xDEAD_BEEF_CAFE_0001,
            entity_count,
            local_origin_offset: offset,
        }
    }

    /// Стратегия генерации обычных и граничных `Small`-значений `ExactRational`.
    pub fn arb_small_rational() -> impl Strategy<Value = ExactRational> {
        let tiny = (-1_000i128..=1_000i128, 1i128..=1_000i128, any::<bool>()).prop_map(
            |(num, den, neg_den)| {
                let signed_den = if neg_den { -den } else { den };
                rat(num, signed_den)
            },
        );
        let medium = (any::<i64>(), any::<i64>()).prop_map(|(num, den)| {
            let safe_den = if den == 0 { 1 } else { den };
            rat(i128::from(num), i128::from(safe_den))
        });
        let extremes = prop_oneof![
            Just(ExactRational::zero()),
            Just(ExactRational::one()),
            Just(ExactRational::from_i64(-1)),
            Just(ExactRational::from_i128(i128::MIN)),
            Just(ExactRational::from_i128(i128::MAX)),
            Just(ExactRational::from_i128(i128::MIN + 1)),
            Just(ExactRational::from_i128(i128::MAX - 1)),
            Just(rat(1, i128::MAX)),
            Just(rat(-1, i128::MAX)),
            Just(rat(i128::MAX - 1, i128::MAX)),
            Just(rat(i128::MIN, 2)),
        ];
        prop_oneof![
            4 => tiny,
            3 => medium,
            2 => extremes,
        ]
    }

    /// Стратегия генерации произвольных `ExactRational` с покрытием обеих веток (`Small` и `Big`).
    pub fn arb_exact_rational() -> impl Strategy<Value = ExactRational> {
        let big_scaled = (-1_000i128..=1_000i128, 1i128..=97i128, any::<bool>()).prop_map(
            |(num, den, invert)| {
                let base = rat(num, den);
                // Сдвиг `2^130` выводит ненулевые дроби за пределы `i128` в ветку `Big`.
                let shift = ExactRational::try_from_big(BigRational::from_integer(
                    BigInt::from(1u8) << 130usize,
                ))
                .expect("знаменатель 1 не равен нулю");
                if invert {
                    base.checked_div(&shift)
                        .expect("делитель 2^130 строго ненулевой")
                } else {
                    &base * &shift
                }
            },
        );
        let big_extremes = prop_oneof![
            Just(rat(1, i128::MIN)),
            Just(rat(i128::MIN, -1)),
            Just(-ExactRational::from_i128(i128::MIN)),
        ];
        prop_oneof![
            6 => arb_small_rational(),
            3 => big_scaled,
            1 => big_extremes,
        ]
    }

    /// Стратегия генерации произвольной валидной календарной даты `NormDate`.
    pub fn arb_norm_date() -> impl Strategy<Value = NormDate> {
        (1900u16..=2999u16, 1u8..=12u8).prop_flat_map(|(year, month)| {
            let is_leap =
                (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
            let max_day = match month {
                1 | 3 | 5 | 7 | 8 | 10 | 12 => 31u8,
                4 | 6 | 9 | 11 => 30u8,
                2 if is_leap => 29u8,
                _ => 28u8,
            };
            (Just(year), Just(month), 1u8..=max_day).prop_map(|(y, m, d)| {
                NormDate::new(y, m, d).expect("валидная сгенерированная дата")
            })
        })
    }
}

use support::{LINEAR_UNIT_PAIRS, arb_exact_rational, arb_norm_date, hash_of, rat, shard_reg};

// =================================================================================================
// 1. ExactRational: конструкторы, крайние значения, Big -> Small, Ord/Eq/Hash, арифметика
// =================================================================================================

/// Проверяет базовые конструкторы и предикаты `ExactRational`.
#[test]
fn exact_rational_basic_constructors_and_predicates() {
    let z = ExactRational::zero();
    assert!(z.is_zero());
    assert!(!z.is_positive());
    assert!(!z.is_negative());
    assert!(z.is_integer());
    assert!(z.is_small());
    assert_eq!(z, ExactRational::default());

    let one = ExactRational::one();
    assert!(!one.is_zero());
    assert!(one.is_positive());
    assert!(!one.is_negative());
    assert!(one.is_integer());
    assert!(one.is_small());

    let from_i64_v = ExactRational::from(-42i64);
    assert_eq!(from_i64_v, ExactRational::from_i64(-42));
    assert!(from_i64_v.is_negative());
    assert!(from_i64_v.is_integer());

    let from_i128_v = ExactRational::from(123_456_789_012_345i128);
    assert_eq!(from_i128_v, ExactRational::from_i128(123_456_789_012_345));
    assert!(from_i128_v.is_positive());
    assert!(from_i128_v.is_integer());

    let frac = rat(3, 4);
    assert!(!frac.is_integer());
    assert!(frac.is_positive());
    assert!(frac.is_small());
}

/// Проверяет каноническое сокращение дробей и нормализацию знака знаменателя.
#[test]
fn exact_rational_canonical_reduction_and_sign_normalization() {
    assert_eq!(rat(6, 8), rat(3, 4));
    assert_eq!(rat(-6, 8), rat(-3, 4));
    assert_eq!(rat(6, -8), rat(-3, 4));
    assert_eq!(rat(-6, -8), rat(3, 4));
    assert_eq!(rat(0, -5), ExactRational::zero());
    assert_eq!(rat(0, i128::MIN), ExactRational::zero());
    assert_eq!(rat(0, i128::MAX), ExactRational::zero());
    assert_eq!(rat(100, -25), ExactRational::from_i64(-4));
    assert_eq!(rat(6, -8).to_string(), "-3/4");
}

/// Проверяет отсутствие паник на крайних значениях `i128::MIN`, `i128::MAX`, `-i128::MIN` и `.abs()`.
#[test]
fn exact_rational_i128_min_max_no_panic() {
    let min_val = ExactRational::from_i128(i128::MIN);
    let max_val = ExactRational::from_i128(i128::MAX);
    assert!(min_val.is_small());
    assert!(max_val.is_small());
    assert!(min_val.is_negative());
    assert!(max_val.is_positive());

    // `(1, i128::MIN)` имеет знаменатель `2^127 > i128::MAX`, поэтому обязан уйти в `Big` без паники.
    let one_over_min = rat(1, i128::MIN);
    assert!(!one_over_min.is_small());
    assert!(one_over_min.is_negative());
    assert!(!one_over_min.is_integer());

    // `(i128::MIN, -1)` даёт `+2^127 > i128::MAX` в ветке `Big`.
    let neg_min_div = rat(i128::MIN, -1);
    assert!(!neg_min_div.is_small());
    assert!(neg_min_div.is_positive());
    assert!(neg_min_div.is_integer());

    // `-i128::MIN` и `i128::MIN.abs()` совпадают с `(i128::MIN, -1)`.
    let neg_min = -&min_val;
    let abs_min = min_val.abs();
    assert_eq!(neg_min, neg_min_div);
    assert_eq!(abs_min, neg_min_div);
    assert!(!neg_min.is_small());
    assert!(!abs_min.is_small());

    // Двойное отрицание `i128::MIN` сужается обратно в `Small`.
    let back_to_min = -&neg_min;
    assert_eq!(back_to_min, min_val);
    assert!(back_to_min.is_small());

    // Модуль `Big`-дроби и `i128::MAX` работают корректно.
    assert_eq!(max_val.abs(), max_val);
    let abs_one_over_min = one_over_min.abs();
    assert!(!abs_one_over_min.is_small());
    assert!(abs_one_over_min.is_positive());

    // Сократимые крайние случаи остаются в `Small`.
    assert_eq!(rat(i128::MIN, i128::MIN), ExactRational::one());
    assert!(rat(i128::MIN, i128::MIN).is_small());
    let half_min = rat(i128::MIN, 2);
    assert!(half_min.is_small());
    assert_eq!(half_min, ExactRational::from_i128(i128::MIN / 2));

    // Обратное от `i128::MIN` совпадает с `(1, i128::MIN)`.
    assert_eq!(min_val.checked_recip(), Ok(one_over_min));
}

/// Проверяет возврат `Err(MathError::DivisionByZero)` при всех вариантах деления на ноль.
#[test]
fn exact_rational_division_by_zero_errors() {
    let zero = ExactRational::zero();
    let big_val = -ExactRational::from_i128(i128::MIN);
    assert!(!big_val.is_small());

    assert_eq!(ExactRational::new(5, 0), Err(MathError::DivisionByZero));
    assert_eq!(ExactRational::new(0, 0), Err(MathError::DivisionByZero));
    assert_eq!(
        ExactRational::new(i128::MIN, 0),
        Err(MathError::DivisionByZero)
    );
    assert_eq!(
        ExactRational::one().checked_div(&zero),
        Err(MathError::DivisionByZero)
    );
    assert_eq!(zero.checked_div(&zero), Err(MathError::DivisionByZero));
    assert_eq!(big_val.checked_div(&zero), Err(MathError::DivisionByZero));
    assert_eq!(zero.checked_recip(), Err(MathError::DivisionByZero));
    assert_eq!(
        ExactRational::from_decimal_str("1/0"),
        Err(MathError::DivisionByZero)
    );
    assert_eq!(
        ExactRational::from_decimal_str("0/0"),
        Err(MathError::DivisionByZero)
    );
    assert_eq!(
        ExactRational::from_decimal_str("-5/-0"),
        Err(MathError::DivisionByZero)
    );
}

/// Проверяет автоматическое сужение `Big -> Small` после сокращения и арифметики (`is_small()`).
#[test]
fn exact_rational_big_to_small_narrowing() {
    // 1. Вычитание `2^127 - 1 == i128::MAX` сужается в `Small`.
    let two_127 = -ExactRational::from_i128(i128::MIN);
    assert!(!two_127.is_small());
    let back_to_max = &two_127 - &ExactRational::one();
    assert!(back_to_max.is_small());
    assert_eq!(back_to_max, ExactRational::from_i128(i128::MAX));

    // 2. Сложение противоположных `Big` даёт `Small` ноль.
    let zero_sum = &two_127 + &ExactRational::from_i128(i128::MIN);
    assert!(zero_sum.is_small());
    assert_eq!(zero_sum, ExactRational::zero());

    // 3. Деление двух больших дробей с общим множителем `2^200` сужается в `Small` (`5/3`).
    let factor = BigInt::from(1u8) << 200usize;
    let big_a = ExactRational::try_from_big(BigRational::new(factor.clone(), BigInt::from(3)))
        .expect("знаменатель 3 не равен нулю");
    let big_b = ExactRational::try_from_big(BigRational::new(factor, BigInt::from(5)))
        .expect("знаменатель 5 не равен нулю");
    assert!(!big_a.is_small());
    assert!(!big_b.is_small());
    let quotient = big_a.checked_div(&big_b).expect("делитель не равен нулю");
    assert!(quotient.is_small());
    assert_eq!(quotient, rat(5, 3));

    // 4. Умножение `(-1 / 2^127) * 2 = -1 / 2^126` сужается в `Small`.
    let one_over_min = rat(1, i128::MIN);
    assert!(!one_over_min.is_small());
    let doubled = &one_over_min * &ExactRational::from_i64(2);
    assert!(doubled.is_small());
    assert_eq!(doubled, rat(-1, 1i128 << 126));

    // 5. Прямая канонизация `BigRational` с малым сокращённым значением.
    let canonical = ExactRational::try_from_big(BigRational::new(BigInt::from(6), BigInt::from(8)))
        .expect("знаменатель 8 не равен нулю");
    assert!(canonical.is_small());
    assert_eq!(canonical, rat(3, 4));
}

/// Проверяет согласованность `Eq`, `Hash` и `Ord` для `Small` и `Big` (вкл. переполнение `n1 * d2`).
#[test]
fn exact_rational_eq_hash_ord_small_and_big() {
    // Эквивалентные `Small`-дроби дают одинаковый хеш и дедуплицируются в `HashSet`.
    let a = rat(6, 8);
    let b = rat(-9, -12);
    assert_eq!(a, b);
    assert_eq!(hash_of(&a), hash_of(&b));

    let mut set = HashSet::new();
    set.insert(a);
    set.insert(b);
    assert_eq!(set.len(), 1);

    // Эквивалентные `Big`-дроби, полученные разными путями, равны по `Eq`, `Hash` и `Ord`.
    let big_1 = rat(i128::MIN, -1);
    let big_2 = ExactRational::from_i128(i128::MAX) + ExactRational::one();
    assert!(!big_1.is_small());
    assert!(!big_2.is_small());
    assert_eq!(big_1, big_2);
    assert_eq!(hash_of(&big_1), hash_of(&big_2));
    assert_eq!(big_1.cmp(&big_2), Ordering::Equal);

    // Перекрёстное сравнение `Small`/`Small`, где `n1 * d2` переполняет `i128`.
    let near_one_a = rat(i128::MAX - 2, i128::MAX - 1);
    let near_one_b = rat(i128::MAX - 1, i128::MAX);
    assert!(near_one_a < near_one_b);
    assert_eq!(near_one_b.cmp(&near_one_a), Ordering::Greater);

    // Сравнение между `Small` и `Big`.
    let tiny_neg_big = rat(1, i128::MIN);
    assert!(tiny_neg_big < ExactRational::zero());
    assert!(ExactRational::from_i128(i128::MAX) < big_1);
    assert!(ExactRational::from_i128(i128::MIN) < tiny_neg_big);
}

/// Проверяет арифметические операторы (`+`, `-`, `*`, унарный `-`, `checked_div`) и `to_f64_lossy`.
#[test]
fn exact_rational_arithmetic_operators_and_lossy_f64() {
    let a = rat(2, 3);
    let b = rat(5, 6);

    assert_eq!(&a + &b, rat(3, 2));
    assert_eq!(a.clone() + b.clone(), rat(3, 2));
    assert_eq!(&a - &b, rat(-1, 6));
    assert_eq!(a.clone() - b.clone(), rat(-1, 6));
    assert_eq!(&a * &b, rat(5, 9));
    assert_eq!(a.clone() * b.clone(), rat(5, 9));
    assert_eq!(a.checked_div(&b), Ok(rat(4, 5)));
    assert_eq!(a.checked_recip(), Ok(rat(3, 2)));
    assert_eq!(-&a, rat(-2, 3));
    assert_eq!(-a, rat(-2, 3));

    let approx = rat(3, 4).to_f64_lossy();
    assert!(approx.is_finite());
    assert!((approx - 0.75).abs() < 1e-12);
}

// =================================================================================================
// 2. RoundMode и round_to_step
// =================================================================================================

/// Проверяет режим `RoundMode::Floor` на положительных, отрицательных, половинах и целых.
#[test]
fn round_mode_floor_comprehensive() {
    let cases = [
        (rat(0, 1), 0),
        (rat(5, 1), 5),
        (rat(-5, 1), -5),
        (rat(1, 10), 0),
        (rat(9, 10), 0),
        (rat(-1, 10), -1),
        (rat(-9, 10), -1),
        (rat(1, 2), 0),
        (rat(3, 2), 1),
        (rat(5, 2), 2),
        (rat(-1, 2), -1),
        (rat(-3, 2), -2),
        (rat(-5, 2), -3),
    ];
    for (input, expected) in cases {
        assert_eq!(
            input.round_to_integer(RoundMode::Floor),
            BigInt::from(expected),
            "ошибка Floor для {input}"
        );
    }
}

/// Проверяет режим `RoundMode::Ceil` на положительных, отрицательных, половинах и целых.
#[test]
fn round_mode_ceil_comprehensive() {
    let cases = [
        (rat(0, 1), 0),
        (rat(5, 1), 5),
        (rat(-5, 1), -5),
        (rat(1, 10), 1),
        (rat(9, 10), 1),
        (rat(-1, 10), 0),
        (rat(-9, 10), 0),
        (rat(1, 2), 1),
        (rat(3, 2), 2),
        (rat(5, 2), 3),
        (rat(-1, 2), 0),
        (rat(-3, 2), -1),
        (rat(-5, 2), -2),
    ];
    for (input, expected) in cases {
        assert_eq!(
            input.round_to_integer(RoundMode::Ceil),
            BigInt::from(expected),
            "ошибка Ceil для {input}"
        );
    }
}

/// Проверяет режим `RoundMode::HalfUp` (половины строго от нуля) на всех знаках и половинах.
#[test]
fn round_mode_half_up_comprehensive() {
    let cases = [
        (rat(0, 1), 0),
        (rat(5, 1), 5),
        (rat(-5, 1), -5),
        (rat(2, 5), 0),
        (rat(3, 5), 1),
        (rat(-2, 5), 0),
        (rat(-3, 5), -1),
        (rat(1, 2), 1),
        (rat(3, 2), 2),
        (rat(5, 2), 3),
        (rat(-1, 2), -1),
        (rat(-3, 2), -2),
        (rat(-5, 2), -3),
    ];
    for (input, expected) in cases {
        assert_eq!(
            input.round_to_integer(RoundMode::HalfUp),
            BigInt::from(expected),
            "ошибка HalfUp для {input}"
        );
    }
}

/// Проверяет режим `RoundMode::HalfEven` (банковское округление к ближайшему чётному).
#[test]
fn round_mode_half_even_comprehensive() {
    let cases = [
        (rat(0, 1), 0),
        (rat(5, 1), 5),
        (rat(-5, 1), -5),
        (rat(2, 5), 0),
        (rat(3, 5), 1),
        (rat(-2, 5), 0),
        (rat(-3, 5), -1),
        (rat(1, 2), 0),
        (rat(3, 2), 2),
        (rat(5, 2), 2),
        (rat(7, 2), 4),
        (rat(-1, 2), 0),
        (rat(-3, 2), -2),
        (rat(-5, 2), -2),
        (rat(-7, 2), -4),
    ];
    for (input, expected) in cases {
        assert_eq!(
            input.round_to_integer(RoundMode::HalfEven),
            BigInt::from(expected),
            "ошибка HalfEven для {input}"
        );
    }
}

/// Проверяет округление дробей с `den > i128::MAX / 2` (защита от переполнения `2 * rem`).
#[test]
fn round_mode_large_denominators_no_two_rem_overflow() {
    let half_lo = i128::MAX / 2;
    let half_hi = half_lo + 1;

    // Чуть меньше `0.5`: `r = 2^126 - 1`, `den = 2^127 - 1` (простое, дробь несократима).
    let just_below_half = rat(half_lo, i128::MAX);
    assert!(just_below_half.is_small());
    assert_eq!(
        just_below_half.round_to_integer(RoundMode::Floor),
        BigInt::from(0)
    );
    assert_eq!(
        just_below_half.round_to_integer(RoundMode::Ceil),
        BigInt::from(1)
    );
    assert_eq!(
        just_below_half.round_to_integer(RoundMode::HalfUp),
        BigInt::from(0)
    );
    assert_eq!(
        just_below_half.round_to_integer(RoundMode::HalfEven),
        BigInt::from(0)
    );

    // Чуть больше `0.5`: `r = 2^126`, при `2 * r` случилось бы переполнение `i128`.
    let just_above_half = rat(half_hi, i128::MAX);
    assert!(just_above_half.is_small());
    assert_eq!(
        just_above_half.round_to_integer(RoundMode::Floor),
        BigInt::from(0)
    );
    assert_eq!(
        just_above_half.round_to_integer(RoundMode::Ceil),
        BigInt::from(1)
    );
    assert_eq!(
        just_above_half.round_to_integer(RoundMode::HalfUp),
        BigInt::from(1)
    );
    assert_eq!(
        just_above_half.round_to_integer(RoundMode::HalfEven),
        BigInt::from(1)
    );

    // Отрицательные симметричные дроби с огромным знаменателем.
    let neg_just_above_neg_half = rat(-half_lo, i128::MAX);
    assert_eq!(
        neg_just_above_neg_half.round_to_integer(RoundMode::Floor),
        BigInt::from(-1)
    );
    assert_eq!(
        neg_just_above_neg_half.round_to_integer(RoundMode::Ceil),
        BigInt::from(0)
    );
    assert_eq!(
        neg_just_above_neg_half.round_to_integer(RoundMode::HalfUp),
        BigInt::from(0)
    );
    assert_eq!(
        neg_just_above_neg_half.round_to_integer(RoundMode::HalfEven),
        BigInt::from(0)
    );

    let neg_just_below_neg_half = rat(-half_hi, i128::MAX);
    assert_eq!(
        neg_just_below_neg_half.round_to_integer(RoundMode::Floor),
        BigInt::from(-1)
    );
    assert_eq!(
        neg_just_below_neg_half.round_to_integer(RoundMode::Ceil),
        BigInt::from(0)
    );
    assert_eq!(
        neg_just_below_neg_half.round_to_integer(RoundMode::HalfUp),
        BigInt::from(-1)
    );
    assert_eq!(
        neg_just_below_neg_half.round_to_integer(RoundMode::HalfEven),
        BigInt::from(-1)
    );

    // Чётный огромный знаменатель `i128::MAX - 1` и числитель `i128::MAX - 2`.
    let almost_one = rat(i128::MAX - 2, i128::MAX - 1);
    assert!(almost_one.is_small());
    assert_eq!(
        almost_one.round_to_integer(RoundMode::HalfUp),
        BigInt::from(1)
    );
    assert_eq!(
        almost_one.round_to_integer(RoundMode::HalfEven),
        BigInt::from(1)
    );
}

/// Проверяет округление `Big`-значений во всех четырёх `RoundMode`, включая переполнение `i128::MAX`.
#[test]
fn round_mode_big_rational_values() {
    // `i128::MAX` нечётно (`2^127 - 1`), значит `i128::MAX + 1/2` в `HalfEven` уходит вверх в `2^127`.
    let max_odd_plus_half = ExactRational::from_i128(i128::MAX) + rat(1, 2);
    assert!(!max_odd_plus_half.is_small());
    let expected_low = BigInt::from(i128::MAX);
    let expected_high = &expected_low + BigInt::from(1u8);

    assert_eq!(
        max_odd_plus_half.round_to_integer(RoundMode::Floor),
        expected_low
    );
    assert_eq!(
        max_odd_plus_half.round_to_integer(RoundMode::Ceil),
        expected_high
    );
    assert_eq!(
        max_odd_plus_half.round_to_integer(RoundMode::HalfUp),
        expected_high
    );
    assert_eq!(
        max_odd_plus_half.round_to_integer(RoundMode::HalfEven),
        expected_high
    );

    // `i128::MAX - 1` чётно, значит `(i128::MAX - 1) + 1/2` в `HalfEven` остаётся чётным.
    let max_even_plus_half = ExactRational::from_i128(i128::MAX - 1) + rat(1, 2);
    assert!(!max_even_plus_half.is_small());
    assert_eq!(
        max_even_plus_half.round_to_integer(RoundMode::HalfUp),
        BigInt::from(i128::MAX)
    );
    assert_eq!(
        max_even_plus_half.round_to_integer(RoundMode::HalfEven),
        BigInt::from(i128::MAX - 1)
    );

    // Отрицательная `Big`-половина `-(2^127 + 1/2)`: `-2^127` чётно, поэтому `HalfEven -> -2^127`, `HalfUp -> -(2^127 + 1)`.
    let neg_big_half = ExactRational::from_i128(i128::MIN) - rat(1, 2);
    assert!(!neg_big_half.is_small());
    let min_big = BigInt::from(i128::MIN);
    assert_eq!(
        neg_big_half.round_to_integer(RoundMode::Floor),
        &min_big - BigInt::from(1u8)
    );
    assert_eq!(neg_big_half.round_to_integer(RoundMode::Ceil), min_big);
    assert_eq!(
        neg_big_half.round_to_integer(RoundMode::HalfUp),
        &min_big - BigInt::from(1u8)
    );
    assert_eq!(neg_big_half.round_to_integer(RoundMode::HalfEven), min_big);
}

/// Проверяет `round_to_step` на десятичной сетке (`0.01`) и крупной сетке (`50`).
#[test]
fn round_to_step_decimal_and_coarse_grids() {
    let step_cent = rat(1, 100);
    let v_odd = ExactRational::from_decimal_str("1.235").unwrap();
    let v_even = ExactRational::from_decimal_str("1.225").unwrap();

    assert_eq!(
        v_odd.round_to_step(&step_cent, RoundMode::Floor),
        Ok(rat(123, 100))
    );
    assert_eq!(
        v_odd.round_to_step(&step_cent, RoundMode::Ceil),
        Ok(rat(124, 100))
    );
    assert_eq!(
        v_odd.round_to_step(&step_cent, RoundMode::HalfUp),
        Ok(rat(124, 100))
    );
    assert_eq!(
        v_odd.round_to_step(&step_cent, RoundMode::HalfEven),
        Ok(rat(124, 100))
    );

    assert_eq!(
        v_even.round_to_step(&step_cent, RoundMode::HalfUp),
        Ok(rat(123, 100))
    );
    assert_eq!(
        v_even.round_to_step(&step_cent, RoundMode::HalfEven),
        Ok(rat(122, 100))
    );

    // Сетка с шагом `50`: `125 / 50 = 2.5` (чётная граница — `2 * 50 = 100`).
    let step_50 = ExactRational::from_i64(50);
    let pos_125 = ExactRational::from_i64(125);
    let neg_125 = ExactRational::from_i64(-125);

    assert_eq!(
        pos_125.round_to_step(&step_50, RoundMode::Floor),
        Ok(ExactRational::from_i64(100))
    );
    assert_eq!(
        pos_125.round_to_step(&step_50, RoundMode::Ceil),
        Ok(ExactRational::from_i64(150))
    );
    assert_eq!(
        pos_125.round_to_step(&step_50, RoundMode::HalfUp),
        Ok(ExactRational::from_i64(150))
    );
    assert_eq!(
        pos_125.round_to_step(&step_50, RoundMode::HalfEven),
        Ok(ExactRational::from_i64(100))
    );

    assert_eq!(
        neg_125.round_to_step(&step_50, RoundMode::Floor),
        Ok(ExactRational::from_i64(-150))
    );
    assert_eq!(
        neg_125.round_to_step(&step_50, RoundMode::Ceil),
        Ok(ExactRational::from_i64(-100))
    );
    assert_eq!(
        neg_125.round_to_step(&step_50, RoundMode::HalfUp),
        Ok(ExactRational::from_i64(-150))
    );
    assert_eq!(
        neg_125.round_to_step(&step_50, RoundMode::HalfEven),
        Ok(ExactRational::from_i64(-100))
    );
}

/// Проверяет отказ `round_to_step` на нулевом и отрицательных шагах (`NonPositiveRoundStep`).
#[test]
fn round_to_step_non_positive_step_rejected() {
    let val = rat(7, 3);
    let neg_big_step = ExactRational::from_i128(i128::MIN) - ExactRational::one();

    for bad_step in [
        ExactRational::zero(),
        ExactRational::from_i64(-1),
        rat(-1, 100),
        neg_big_step,
    ] {
        assert_eq!(
            val.round_to_step(&bad_step, RoundMode::HalfUp),
            Err(MathError::NonPositiveRoundStep),
            "ожидалась ошибка NonPositiveRoundStep для шага {bad_step}"
        );
    }
}

// =================================================================================================
// 3. ExactRational: from_decimal_str, to_smtlib, serde_json, schemars
// =================================================================================================

/// Проверяет разбор целых и десятичных строк (знаки `+`/`-`, пробелы, `FromStr`).
#[test]
fn from_decimal_str_integers_and_decimals() {
    assert_eq!(
        ExactRational::from_decimal_str("0"),
        Ok(ExactRational::zero())
    );
    assert_eq!(
        ExactRational::from_decimal_str("-0"),
        Ok(ExactRational::zero())
    );
    assert_eq!(
        ExactRational::from_decimal_str("+0.000"),
        Ok(ExactRational::zero())
    );
    assert_eq!(
        ExactRational::from_decimal_str("  +42  "),
        Ok(ExactRational::from_i64(42))
    );
    assert_eq!(ExactRational::from_decimal_str("-12.5"), Ok(rat(-25, 2)));
    assert_eq!(ExactRational::from_decimal_str("+0.25"), Ok(rat(1, 4)));
    assert_eq!(ExactRational::from_decimal_str(".5"), Ok(rat(1, 2)));
    assert_eq!(ExactRational::from_decimal_str("-.25"), Ok(rat(-1, 4)));
    assert_eq!(
        ExactRational::from_decimal_str("12."),
        Ok(ExactRational::from_i64(12))
    );
    assert_eq!(ExactRational::from_str("3.75"), Ok(rat(15, 4)));
}

/// Проверяет разбор научной нотации (`e`/`E`, отрицательные и предельные экспоненты `±1000`).
#[test]
fn from_decimal_str_scientific_notation() {
    assert_eq!(ExactRational::from_decimal_str("1.25e-3"), Ok(rat(1, 800)));
    assert_eq!(
        ExactRational::from_decimal_str("2.5E4"),
        Ok(ExactRational::from_i64(25_000))
    );
    assert_eq!(
        ExactRational::from_decimal_str("-3.5e+2"),
        Ok(ExactRational::from_i64(-350))
    );
    assert_eq!(
        ExactRational::from_decimal_str("1e0"),
        Ok(ExactRational::one())
    );
    assert_eq!(
        ExactRational::from_decimal_str("0e500"),
        Ok(ExactRational::zero())
    );

    // Граничные экспоненты `±1000` допустимы и порождают `Big`.
    let huge = ExactRational::from_decimal_str("1e1000").unwrap();
    let tiny = ExactRational::from_decimal_str("1e-1000").unwrap();
    assert!(!huge.is_small());
    assert!(!tiny.is_small());
    assert_eq!(&huge * &tiny, ExactRational::one());
}

/// Проверяет разбор дробных строк, сокращение и нормализацию знака (включая `Big`).
#[test]
fn from_decimal_str_fractions_and_canonicalization() {
    assert_eq!(ExactRational::from_decimal_str("-6/8"), Ok(rat(-3, 4)));
    assert_eq!(ExactRational::from_decimal_str("6/-8"), Ok(rat(-3, 4)));
    assert_eq!(ExactRational::from_decimal_str("-6/-8"), Ok(rat(3, 4)));
    assert_eq!(ExactRational::from_decimal_str("+10/+4"), Ok(rat(5, 2)));
    assert_eq!(ExactRational::from_decimal_str(" 10 / 4 "), Ok(rat(5, 2)));
    assert_eq!(
        ExactRational::from_decimal_str("0/999"),
        Ok(ExactRational::zero())
    );

    let big_frac =
        ExactRational::from_decimal_str("10000000000000000000000000000000000000000/3").unwrap();
    assert!(!big_frac.is_small());
    assert!(!big_frac.is_integer());
    assert_eq!(
        big_frac.to_string(),
        "10000000000000000000000000000000000000000/3"
    );
}

/// Проверяет защиту от исчерпания памяти (OOM) через чрезмерную экспоненту (`ExponentOutOfRange`).
#[test]
fn from_decimal_str_exponent_out_of_range_protection() {
    assert_eq!(
        ExactRational::from_decimal_str("1e9999"),
        Err(MathError::ExponentOutOfRange(9_999))
    );
    assert_eq!(
        ExactRational::from_decimal_str("1e-9999"),
        Err(MathError::ExponentOutOfRange(-9_999))
    );
    assert_eq!(
        ExactRational::from_decimal_str("1e1001"),
        Err(MathError::ExponentOutOfRange(1_001))
    );
    assert_eq!(
        ExactRational::from_decimal_str("1e-1001"),
        Err(MathError::ExponentOutOfRange(-1_001))
    );
    // Суммарная экспонента `-998 - 3 = -1001` также должна блокироваться.
    assert_eq!(
        ExactRational::from_decimal_str("0.001e-998"),
        Err(MathError::ExponentOutOfRange(-1_001))
    );
}

/// Проверяет отклонение синтаксически некорректных строк (`InvalidNumberFormat`).
#[test]
fn from_decimal_str_invalid_inputs() {
    let invalid_samples = [
        "",
        "   ",
        "abc",
        ".",
        "-.",
        "1.2.3",
        "1/2/3",
        "1/",
        "/2",
        "1e",
        "1eabc",
        "--1",
        "++1",
        "1_000",
        "NaN",
        "inf",
        "1e999999999999999",
    ];
    for raw in invalid_samples {
        assert!(
            matches!(
                ExactRational::from_decimal_str(raw),
                Err(MathError::InvalidNumberFormat(_))
            ),
            "ожидалась ошибка InvalidNumberFormat для строки `{raw}`"
        );
    }
}

/// Проверяет канонический формат SMT-LIB2 `Real` (`to_smtlib`) для `Small` и `Big`.
#[test]
fn exact_rational_to_smtlib_small_and_big() {
    assert_eq!(ExactRational::zero().to_smtlib(), "0.0");
    assert_eq!(ExactRational::from_i64(5).to_smtlib(), "5.0");
    assert_eq!(ExactRational::from_i64(-5).to_smtlib(), "(- 5.0)");
    assert_eq!(rat(3, 4).to_smtlib(), "(/ 3.0 4.0)");
    assert_eq!(rat(-3, 4).to_smtlib(), "(- (/ 3.0 4.0))");

    // Крайнее `Small`: `i128::MIN == -2^127`.
    assert_eq!(
        ExactRational::from_i128(i128::MIN).to_smtlib(),
        "(- 170141183460469231731687303715884105728.0)"
    );

    // `Big` положительное целое `2^127`.
    let big_pos_int = -ExactRational::from_i128(i128::MIN);
    assert!(!big_pos_int.is_small());
    assert_eq!(
        big_pos_int.to_smtlib(),
        "170141183460469231731687303715884105728.0"
    );

    // `Big` отрицательное целое `-2^128`.
    let big_neg_int = ExactRational::from_i128(i128::MIN) * ExactRational::from_i64(2);
    assert!(!big_neg_int.is_small());
    assert_eq!(
        big_neg_int.to_smtlib(),
        "(- 340282366920938463463374607431768211456.0)"
    );

    // `Big` положительная дробь `2^127 / 3`.
    let big_pos_frac = big_pos_int
        .checked_div(&ExactRational::from_i64(3))
        .unwrap();
    assert!(!big_pos_frac.is_small());
    assert_eq!(
        big_pos_frac.to_smtlib(),
        "(/ 170141183460469231731687303715884105728.0 3.0)"
    );

    // `Big` отрицательная дробь `-1 / 2^127`.
    let big_neg_frac = rat(1, i128::MIN);
    assert!(!big_neg_frac.is_small());
    assert_eq!(
        big_neg_frac.to_smtlib(),
        "(- (/ 1.0 170141183460469231731687303715884105728.0))"
    );
}

/// Проверяет `serde_json` round-trip (`Small` и `Big`) и канонизацию `"6/8"` при десериализации.
#[test]
fn exact_rational_serde_json_roundtrip_and_canonicalization() {
    let samples = [
        ExactRational::zero(),
        ExactRational::from_i64(5),
        ExactRational::from_i64(-5),
        rat(3, 4),
        rat(-3, 4),
        ExactRational::from_i128(i128::MIN),
        -ExactRational::from_i128(i128::MIN),
        rat(1, i128::MIN),
    ];

    for original in samples {
        let json = serde_json::to_string(&original).unwrap();
        let decoded: ExactRational = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, original);
        assert_eq!(decoded.is_small(), original.is_small());
    }

    // Неканоническая дробь `"6/8"` канонизируется в `"3/4"`.
    let canonical_frac: ExactRational = serde_json::from_str("\"6/8\"").unwrap();
    assert_eq!(canonical_frac, rat(3, 4));
    assert_eq!(serde_json::to_string(&canonical_frac).unwrap(), "\"3/4\"");

    // Десятичная и научная запись также принимаются и канонизируются.
    let from_sci: ExactRational = serde_json::from_str("\"1.25e-3\"").unwrap();
    assert_eq!(from_sci, rat(1, 800));
    assert_eq!(serde_json::to_string(&from_sci).unwrap(), "\"1/800\"");
}

/// Проверяет, что `serde_json` отклоняет `"1/0"`, `"abc"`, `"1e9999"` и нестроковые JSON-числа.
#[test]
fn exact_rational_serde_json_rejects_invalid_and_div_zero() {
    for bad_json in ["\"1/0\"", "\"abc\"", "\"1e9999\"", "42", "3.14", "null"] {
        let parsed: Result<ExactRational, _> = serde_json::from_str(bad_json);
        assert!(
            parsed.is_err(),
            "десериализация `{bad_json}` обязана завершаться ошибкой"
        );
    }
}

/// Проверяет генерацию JSON Schema через `schemars::schema_for!(ExactRational)`.
#[test]
fn exact_rational_json_schema_generation() {
    let schema = schema_for!(ExactRational);
    let value = serde_json::to_value(&schema).unwrap();
    assert_eq!(value.get("type").and_then(Value::as_str), Some("string"));
    assert!(
        value.get("pattern").and_then(Value::as_str).is_some(),
        "JSON Schema для ExactRational должна содержать регулярный паттерн"
    );
}

// =================================================================================================
// 4. ScaledI64 / ColumnScale / ScaledColumnValue
// =================================================================================================

/// Проверяет инвариант памяти `size_of::<ScaledI64>() == 8` для плотных колонок CSC (`ADR-0002`).
#[test]
fn scaled_i64_memory_layout_is_eight_bytes() {
    assert_eq!(size_of::<ScaledI64>(), 8);
    assert_eq!(align_of::<ScaledI64>(), 8);
}

/// Проверяет границы валидации `ColumnScale` (`-18..=18`) и вычисление множителя `10^|scale|`.
#[test]
fn column_scale_bounds_and_factor() {
    assert_eq!(MIN_COLUMN_SCALE, -18);
    assert_eq!(MAX_COLUMN_SCALE, 18);

    for exp in MIN_COLUMN_SCALE..=MAX_COLUMN_SCALE {
        let scale = ColumnScale::new(exp).unwrap();
        assert_eq!(scale.exponent(), exp);
        assert_eq!(
            scale.factor_u128(),
            10u128.pow(u32::from(exp.unsigned_abs()))
        );
    }

    assert_eq!(ColumnScale::new(19), Err(MathError::InvalidColumnScale(19)));
    assert_eq!(
        ColumnScale::new(-19),
        Err(MathError::InvalidColumnScale(-19))
    );
    assert_eq!(
        ColumnScale::new(i8::MIN),
        Err(MathError::InvalidColumnScale(i8::MIN))
    );
    assert_eq!(
        ColumnScale::new(i8::MAX),
        Err(MathError::InvalidColumnScale(i8::MAX))
    );
}

/// Проверяет конвенцию знака `value = raw * 10^scale` и крайние значения `i64::MIN`/`i64::MAX`.
#[test]
fn scaled_i64_sign_convention_and_extremes() {
    let milli = ColumnScale::new(-3).unwrap();
    assert_eq!(ScaledI64(1_500).to_exact(milli), rat(3, 2));
    assert_eq!(ScaledI64(-1_500).to_exact(milli), rat(-3, 2));
    assert_eq!(ScaledI64(0).to_exact(milli), ExactRational::zero());

    let kilo = ColumnScale::new(3).unwrap();
    assert_eq!(
        ScaledI64(15).to_exact(kilo),
        ExactRational::from_i64(15_000)
    );

    let unit = ColumnScale::new(0).unwrap();
    assert_eq!(ScaledI64(-42).to_exact(unit), ExactRational::from_i64(-42));

    // Крайние значения `i64` при максимальном положительном и отрицательном масштабе.
    let max_pos = ColumnScale::new(MAX_COLUMN_SCALE).unwrap();
    let max_neg = ColumnScale::new(MIN_COLUMN_SCALE).unwrap();
    for raw in [i64::MIN, i64::MAX] {
        for scale in [max_pos, max_neg] {
            let exact = ScaledI64(raw).to_exact(scale);
            assert_eq!(
                ScaledI64::from_exact_lossless(&exact, scale),
                Ok(ScaledI64(raw))
            );
        }
    }
}

/// Проверяет ошибки `ScaledI64::from_exact_lossless`: `InexactScaling` (`1/3`) и `ScaledOverflow`.
#[test]
fn scaled_i64_from_exact_lossless_errors() {
    let milli = ColumnScale::new(-3).unwrap();
    let centi = ColumnScale::new(-2).unwrap();
    let deca = ColumnScale::new(1).unwrap();
    let unit = ColumnScale::new(0).unwrap();
    let atto = ColumnScale::new(-18).unwrap();

    // Периодическая дробь `1/3` не представима точно ни в одном десятичном масштабе.
    assert_eq!(
        ScaledI64::from_exact_lossless(&rat(1, 3), milli),
        Err(MathError::InexactScaling)
    );
    // `1/8 = 0.125` не влезает в шаг `0.01`, но точно представима в шаге `0.001`.
    assert_eq!(
        ScaledI64::from_exact_lossless(&rat(1, 8), centi),
        Err(MathError::InexactScaling)
    );
    assert_eq!(
        ScaledI64::from_exact_lossless(&rat(1, 8), milli),
        Ok(ScaledI64(125))
    );
    // При положительном масштабе `+1` кратность 10 обязательна.
    assert_eq!(
        ScaledI64::from_exact_lossless(&ExactRational::from_i64(15), deca),
        Err(MathError::InexactScaling)
    );
    assert_eq!(
        ScaledI64::from_exact_lossless(&ExactRational::from_i64(20), deca),
        Ok(ScaledI64(2))
    );

    // Переполнение `i64`.
    let above_i64_max = ExactRational::from_i128(i128::from(i64::MAX) + 1);
    assert_eq!(
        ScaledI64::from_exact_lossless(&above_i64_max, unit),
        Err(MathError::ScaledOverflow)
    );
    // `10 * 10^18 = 10^19 > i64::MAX`.
    assert_eq!(
        ScaledI64::from_exact_lossless(&ExactRational::from_i64(10), atto),
        Err(MathError::ScaledOverflow)
    );
}

/// Проверяет бесшовный fallback `ScaledColumnValue::Inline` / `ScaledColumnValue::Overflow`.
#[test]
fn scaled_column_value_inline_and_overflow_fallback() {
    let milli = ColumnScale::new(-3).unwrap();

    // Представимое значение упаковывается в `Inline`.
    let exact_inline = rat(3, 2);
    let cell_inline = ScaledColumnValue::from_exact_lossless(&exact_inline, milli);
    assert_eq!(cell_inline, ScaledColumnValue::Inline(ScaledI64(1_500)));
    assert_eq!(cell_inline.to_exact(milli), exact_inline);

    // Периодическая дробь `1/3` уходит в `Overflow` без потери точности.
    let one_third = rat(1, 3);
    let cell_inexact = ScaledColumnValue::from_exact_lossless(&one_third, milli);
    assert_eq!(cell_inexact, ScaledColumnValue::Overflow(one_third.clone()));
    assert_eq!(cell_inexact.to_exact(milli), one_third);

    // Переполнение `i64` также уходит в `Overflow` без потери точности.
    let huge = ExactRational::from_i128(i128::from(i64::MAX) + 100);
    let unit = ColumnScale::new(0).unwrap();
    let cell_overflow = ScaledColumnValue::from_exact_lossless(&huge, unit);
    assert_eq!(cell_overflow, ScaledColumnValue::Overflow(huge.clone()));
    assert_eq!(cell_overflow.to_exact(unit), huge);

    // Сериализация и десериализация `ScaledColumnValue`.
    let json = serde_json::to_string(&cell_inexact).unwrap();
    let decoded: ScaledColumnValue = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, cell_inexact);
}

/// Проверяет `ScaledI64::from_exact_rounded` во всех 4 режимах округления и при переполнении `i64`.
#[test]
fn scaled_i64_from_exact_rounded_all_modes_and_overflow() {
    let milli = ColumnScale::new(-3).unwrap();
    assert_eq!(
        ScaledI64::from_exact_rounded(&rat(1, 3), milli, RoundMode::Floor),
        Ok(ScaledI64(333))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&rat(1, 3), milli, RoundMode::Ceil),
        Ok(ScaledI64(334))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&rat(1, 3), milli, RoundMode::HalfUp),
        Ok(ScaledI64(333))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&rat(2, 3), milli, RoundMode::HalfUp),
        Ok(ScaledI64(667))
    );

    let centi = ColumnScale::new(-2).unwrap();
    let pos_even_half = ExactRational::from_decimal_str("1.225").unwrap();
    let neg_even_half = ExactRational::from_decimal_str("-1.225").unwrap();
    assert_eq!(
        ScaledI64::from_exact_rounded(&pos_even_half, centi, RoundMode::HalfUp),
        Ok(ScaledI64(123))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&pos_even_half, centi, RoundMode::HalfEven),
        Ok(ScaledI64(122))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&neg_even_half, centi, RoundMode::HalfUp),
        Ok(ScaledI64(-123))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&neg_even_half, centi, RoundMode::HalfEven),
        Ok(ScaledI64(-122))
    );

    // Округление на границе `i64::MAX`: `Floor` влезает, `HalfUp` переполняет `i64`.
    let unit = ColumnScale::new(0).unwrap();
    let max_plus_06 = ExactRational::from_i64(i64::MAX) + rat(3, 5);
    assert_eq!(
        ScaledI64::from_exact_rounded(&max_plus_06, unit, RoundMode::Floor),
        Ok(ScaledI64(i64::MAX))
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&max_plus_06, unit, RoundMode::HalfUp),
        Err(MathError::ScaledOverflow)
    );
}

// =================================================================================================
// 5. UnitOfMeasure / PhysicalQuantity / convert_exact
// =================================================================================================

/// Проверяет точные конвертации единиц длины (`Meter`, `Millimeter`, `Centimeter`, `Kilometer`).
#[test]
fn units_length_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(1_500),
            UnitOfMeasure::Millimeter,
            UnitOfMeasure::Meter
        ),
        Ok(rat(3, 2))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(250),
            UnitOfMeasure::Centimeter,
            UnitOfMeasure::Millimeter
        ),
        Ok(ExactRational::from_i64(2_500))
    );
    assert_eq!(
        convert_exact(&rat(6, 5), UnitOfMeasure::Kilometer, UnitOfMeasure::Meter),
        Ok(ExactRational::from_i64(1_200))
    );
}

/// Проверяет точные конвертации единиц площади (`SquareMeter`, `SquareMillimeter`, `SquareCentimeter`, `Hectare`).
#[test]
fn units_area_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Hectare,
            UnitOfMeasure::SquareMeter
        ),
        Ok(ExactRational::from_i64(10_000))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(250_000),
            UnitOfMeasure::SquareMillimeter,
            UnitOfMeasure::SquareMeter
        ),
        Ok(rat(1, 4))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(500),
            UnitOfMeasure::SquareCentimeter,
            UnitOfMeasure::SquareMillimeter
        ),
        Ok(ExactRational::from_i64(50_000))
    );
}

/// Проверяет точные конвертации единиц объёма (`CubicMeter`, `CubicMillimeter`, `Liter`).
#[test]
fn units_volume_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::CubicMeter,
            UnitOfMeasure::Liter
        ),
        Ok(ExactRational::from_i64(1_000))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Liter,
            UnitOfMeasure::CubicMillimeter
        ),
        Ok(ExactRational::from_i64(1_000_000))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(500),
            UnitOfMeasure::Liter,
            UnitOfMeasure::CubicMeter
        ),
        Ok(rat(1, 2))
    );
}

/// Проверяет точные конвертации угловых единиц (`Degree`, `ArcMinute`, `ArcSecond`, `Grad`, `Turn`).
#[test]
fn units_angle_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Turn,
            UnitOfMeasure::Degree
        ),
        Ok(ExactRational::from_i64(360))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Turn,
            UnitOfMeasure::Grad
        ),
        Ok(ExactRational::from_i64(400))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(90),
            UnitOfMeasure::Degree,
            UnitOfMeasure::Grad
        ),
        Ok(ExactRational::from_i64(100))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Degree,
            UnitOfMeasure::ArcMinute
        ),
        Ok(ExactRational::from_i64(60))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Degree,
            UnitOfMeasure::ArcSecond
        ),
        Ok(ExactRational::from_i64(3_600))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(1_800),
            UnitOfMeasure::ArcSecond,
            UnitOfMeasure::ArcMinute
        ),
        Ok(ExactRational::from_i64(30))
    );
}

/// Проверяет точные конвертации времени и линейной скорости.
#[test]
fn units_time_and_velocity_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Hour,
            UnitOfMeasure::Minute
        ),
        Ok(ExactRational::from_i64(60))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Hour,
            UnitOfMeasure::Second
        ),
        Ok(ExactRational::from_i64(3_600))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(45),
            UnitOfMeasure::Minute,
            UnitOfMeasure::Hour
        ),
        Ok(rat(3, 4))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(60),
            UnitOfMeasure::MeterPerMinute,
            UnitOfMeasure::MeterPerSecond
        ),
        Ok(ExactRational::one())
    );
}

/// Проверяет точные конвертации объёмного расхода (`CubicMeterPerSecond`, `CubicMeterPerHour`, `LiterPerSecond`).
#[test]
fn units_volume_flow_rate_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(3_600),
            UnitOfMeasure::CubicMeterPerHour,
            UnitOfMeasure::CubicMeterPerSecond
        ),
        Ok(ExactRational::one())
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::CubicMeterPerSecond,
            UnitOfMeasure::LiterPerSecond
        ),
        Ok(ExactRational::from_i64(1_000))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(36),
            UnitOfMeasure::CubicMeterPerHour,
            UnitOfMeasure::LiterPerSecond
        ),
        Ok(ExactRational::from_i64(10))
    );
}

/// Проверяет точные конвертации давления, силы, мощности и энергии.
#[test]
fn units_pressure_force_power_energy_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Megapascal,
            UnitOfMeasure::Bar
        ),
        Ok(ExactRational::from_i64(10))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Bar,
            UnitOfMeasure::Kilopascal
        ),
        Ok(ExactRational::from_i64(100))
    );
    assert_eq!(
        convert_exact(&rat(5, 2), UnitOfMeasure::Kilopascal, UnitOfMeasure::Pascal),
        Ok(ExactRational::from_i64(2_500))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(15),
            UnitOfMeasure::Kilonewton,
            UnitOfMeasure::Newton
        ),
        Ok(ExactRational::from_i64(15_000))
    );
    assert_eq!(
        convert_exact(&rat(5, 2), UnitOfMeasure::Kilowatt, UnitOfMeasure::Watt),
        Ok(ExactRational::from_i64(2_500))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::KilowattHour,
            UnitOfMeasure::Joule
        ),
        Ok(ExactRational::from_i64(3_600_000))
    );
}

/// Проверяет точные конвертации массы и каноническую единицу плотности.
#[test]
fn units_mass_and_density_exact_conversions() {
    assert_eq!(
        convert_exact(
            &ExactRational::one(),
            UnitOfMeasure::Tonne,
            UnitOfMeasure::Gram
        ),
        Ok(ExactRational::from_i64(1_000_000))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(2_500),
            UnitOfMeasure::Gram,
            UnitOfMeasure::Kilogram
        ),
        Ok(rat(5, 2))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(2_400),
            UnitOfMeasure::KgPerCubicMeter,
            UnitOfMeasure::KgPerCubicMeter
        ),
        Ok(ExactRational::from_i64(2_400))
    );
}

/// Проверяет единицы уклона (`Ratio`, `Percent`, `Permille`) и совместимость с `Slope`/`Dimensionless`.
#[test]
fn units_slope_and_dimensionless_compatibility() {
    // Типовой нормативный уклон пандуса 1:20 == 5% == 50‰.
    assert_eq!(
        convert_exact(&rat(1, 20), UnitOfMeasure::Ratio, UnitOfMeasure::Percent),
        Ok(ExactRational::from_i64(5))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(5),
            UnitOfMeasure::Percent,
            UnitOfMeasure::Permille
        ),
        Ok(ExactRational::from_i64(50))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(50),
            UnitOfMeasure::Permille,
            UnitOfMeasure::Ratio
        ),
        Ok(rat(1, 20))
    );

    for unit in [
        UnitOfMeasure::Ratio,
        UnitOfMeasure::Percent,
        UnitOfMeasure::Permille,
    ] {
        assert!(unit.is_compatible_with(PhysicalQuantity::Slope));
        assert!(unit.is_compatible_with(PhysicalQuantity::Dimensionless));
        assert!(!unit.is_compatible_with(PhysicalQuantity::Length));
    }
    assert!(!UnitOfMeasure::Meter.is_compatible_with(PhysicalQuantity::Slope));
}

/// Проверяет единицы теплотехники, освещённости, акустики, плотности людских потоков и счёта.
#[test]
fn units_thermal_lighting_acoustics_occupant_count() {
    let single_units = [
        (
            UnitOfMeasure::WattPerMeterKelvin,
            PhysicalQuantity::ThermalConductivity,
        ),
        (
            UnitOfMeasure::WattPerSquareMeterKelvin,
            PhysicalQuantity::ThermalTransmittance,
        ),
        (
            UnitOfMeasure::SquareMeterKelvinPerWatt,
            PhysicalQuantity::ThermalResistance,
        ),
        (UnitOfMeasure::Lux, PhysicalQuantity::Illuminance),
        (UnitOfMeasure::Decibel, PhysicalQuantity::SoundLevel),
        (
            UnitOfMeasure::PersonPerSquareMeter,
            PhysicalQuantity::OccupantDensity,
        ),
        (UnitOfMeasure::Piece, PhysicalQuantity::Count),
    ];

    let sample = rat(17, 5);
    for (unit, quantity) in single_units {
        assert_eq!(unit.quantity(), quantity);
        assert_eq!(quantity.canonical_unit(), unit);
        assert!(unit.is_compatible_with(quantity));
        assert_eq!(convert_exact(&sample, unit, unit), Ok(sample.clone()));
    }

    // Разные теплотехнические размерности взаимно несовместимы.
    assert_eq!(
        convert_exact(
            &sample,
            UnitOfMeasure::WattPerMeterKelvin,
            UnitOfMeasure::WattPerSquareMeterKelvin
        ),
        Err(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::ThermalConductivity,
            to: PhysicalQuantity::ThermalTransmittance,
        })
    );
    assert_eq!(
        convert_exact(
            &sample,
            UnitOfMeasure::WattPerSquareMeterKelvin,
            UnitOfMeasure::SquareMeterKelvinPerWatt
        ),
        Err(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::ThermalTransmittance,
            to: PhysicalQuantity::ThermalResistance,
        })
    );
}

/// Проверяет опорные точки аффинных шкал температур (`0°C == 273.15 K == 32°F`, `-40°C == -40°F`, `100°C == 212°F`).
#[test]
fn units_temperature_affine_reference_points() {
    // 0°C == 273.15 K == 32°F
    assert_eq!(
        convert_exact(
            &ExactRational::zero(),
            UnitOfMeasure::Celsius,
            UnitOfMeasure::Kelvin
        ),
        Ok(rat(27_315, 100))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::zero(),
            UnitOfMeasure::Celsius,
            UnitOfMeasure::Fahrenheit
        ),
        Ok(ExactRational::from_i64(32))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(32),
            UnitOfMeasure::Fahrenheit,
            UnitOfMeasure::Kelvin
        ),
        Ok(rat(27_315, 100))
    );

    // Точка пересечения шкал Цельсия и Фаренгейта: -40°C == -40°F == 233.15 K.
    let minus_40 = ExactRational::from_i64(-40);
    assert_eq!(
        convert_exact(&minus_40, UnitOfMeasure::Celsius, UnitOfMeasure::Fahrenheit),
        Ok(minus_40.clone())
    );
    assert_eq!(
        convert_exact(&minus_40, UnitOfMeasure::Celsius, UnitOfMeasure::Kelvin),
        Ok(rat(23_315, 100))
    );

    // Точка кипения воды: 100°C == 212°F == 373.15 K.
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(100),
            UnitOfMeasure::Celsius,
            UnitOfMeasure::Fahrenheit
        ),
        Ok(ExactRational::from_i64(212))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(212),
            UnitOfMeasure::Fahrenheit,
            UnitOfMeasure::Kelvin
        ),
        Ok(rat(37_315, 100))
    );

    // Абсолютный ноль: 0 K == -273.15°C == -459.67°F.
    assert_eq!(
        convert_exact(
            &ExactRational::zero(),
            UnitOfMeasure::Kelvin,
            UnitOfMeasure::Celsius
        ),
        Ok(rat(-27_315, 100))
    );
    assert_eq!(
        convert_exact(
            &ExactRational::zero(),
            UnitOfMeasure::Kelvin,
            UnitOfMeasure::Fahrenheit
        ),
        Ok(rat(-45_967, 100))
    );
}

/// Проверяет линейность перепадов температур и строгую несовместимость `Celsius` vs `CelsiusDelta`.
#[test]
fn units_temperature_delta_linear_and_incompatible_with_absolute() {
    let delta = ExactRational::from_i64(10);
    assert_eq!(
        convert_exact(
            &delta,
            UnitOfMeasure::CelsiusDelta,
            UnitOfMeasure::KelvinDelta
        ),
        Ok(delta.clone())
    );
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(-5),
            UnitOfMeasure::KelvinDelta,
            UnitOfMeasure::CelsiusDelta
        ),
        Ok(ExactRational::from_i64(-5))
    );

    // Смешивание абсолютной температуры и перепада температур строго запрещено.
    assert_eq!(
        convert_exact(&delta, UnitOfMeasure::Celsius, UnitOfMeasure::CelsiusDelta),
        Err(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Temperature,
            to: PhysicalQuantity::TemperatureDelta,
        })
    );
    assert_eq!(
        convert_exact(&delta, UnitOfMeasure::CelsiusDelta, UnitOfMeasure::Celsius),
        Err(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::TemperatureDelta,
            to: PhysicalQuantity::Temperature,
        })
    );
    assert_eq!(
        convert_exact(&delta, UnitOfMeasure::Kelvin, UnitOfMeasure::KelvinDelta),
        Err(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Temperature,
            to: PhysicalQuantity::TemperatureDelta,
        })
    );
    assert_eq!(
        convert_exact(
            &delta,
            UnitOfMeasure::Fahrenheit,
            UnitOfMeasure::CelsiusDelta
        ),
        Err(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Temperature,
            to: PhysicalQuantity::TemperatureDelta,
        })
    );
}

/// Проверяет отклонение конвертаций между произвольными несовместимыми физическими размерностями.
#[test]
fn units_incompatible_quantities_errors() {
    let val = ExactRational::from_i64(10);
    let incompatible_pairs = [
        (UnitOfMeasure::Meter, UnitOfMeasure::Second),
        (UnitOfMeasure::Meter, UnitOfMeasure::SquareMeter),
        (UnitOfMeasure::Degree, UnitOfMeasure::Percent),
        (UnitOfMeasure::Pascal, UnitOfMeasure::Newton),
        (UnitOfMeasure::Watt, UnitOfMeasure::Joule),
        (UnitOfMeasure::PersonPerSquareMeter, UnitOfMeasure::Piece),
    ];

    for (from, to) in incompatible_pairs {
        assert_eq!(
            convert_exact(&val, from, to),
            Err(UnitError::IncompatibleQuantities {
                from: from.quantity(),
                to: to.quantity(),
            })
        );
    }
}

/// Проверяет согласованность `canonical_unit()` и единичность аффинного преобразования для всех 24 размерностей.
#[test]
fn units_all_quantities_canonical_unit_consistency() {
    let all_quantities = [
        PhysicalQuantity::Dimensionless,
        PhysicalQuantity::Slope,
        PhysicalQuantity::Length,
        PhysicalQuantity::Area,
        PhysicalQuantity::Volume,
        PhysicalQuantity::Angle,
        PhysicalQuantity::Mass,
        PhysicalQuantity::Density,
        PhysicalQuantity::Time,
        PhysicalQuantity::Velocity,
        PhysicalQuantity::VolumeFlowRate,
        PhysicalQuantity::Temperature,
        PhysicalQuantity::TemperatureDelta,
        PhysicalQuantity::Pressure,
        PhysicalQuantity::Force,
        PhysicalQuantity::Power,
        PhysicalQuantity::Energy,
        PhysicalQuantity::ThermalConductivity,
        PhysicalQuantity::ThermalTransmittance,
        PhysicalQuantity::ThermalResistance,
        PhysicalQuantity::Illuminance,
        PhysicalQuantity::SoundLevel,
        PhysicalQuantity::OccupantDensity,
        PhysicalQuantity::Count,
    ];

    for quantity in all_quantities {
        let canonical = quantity.canonical_unit();
        assert!(canonical.is_compatible_with(quantity));
        let affine = canonical.to_canonical_affine();
        assert_eq!(affine.factor(), &ExactRational::one());
        assert_eq!(affine.offset(), &ExactRational::zero());
    }
}

/// Проверяет прямой API `AffineConversion` (`linear`, `new`, `to_canonical`, `from_canonical`).
#[test]
fn units_affine_conversion_direct_api() {
    let conv = AffineConversion::linear(5, 2).unwrap();
    let val = rat(4, 3);
    let canonical = conv.to_canonical(&val);
    assert_eq!(canonical, rat(10, 3));
    assert_eq!(conv.from_canonical(&canonical).unwrap(), val);

    let affine = AffineConversion::new(rat(9, 5), ExactRational::from_i64(32)).unwrap();
    let shifted = affine.to_canonical(&ExactRational::from_i64(20));
    assert_eq!(shifted, ExactRational::from_i64(68));
    assert_eq!(
        affine.from_canonical(&shifted).unwrap(),
        ExactRational::from_i64(20)
    );
}

// =================================================================================================
// 6. NormDate
// =================================================================================================

/// Проверяет правила григорианских високосных лет (2000, 2024, 2400 — високосные; 1900, 2100, 2023 — нет).
#[test]
fn norm_date_leap_years_gregorian_rules() {
    assert!(NormDate::new(2000, 2, 29).is_ok());
    assert!(NormDate::new(2024, 2, 29).is_ok());
    assert!(NormDate::new(2400, 2, 29).is_ok());

    assert_eq!(
        NormDate::new(1900, 2, 29),
        Err(DateError::InvalidDay {
            year: 1900,
            month: 2,
            day: 29,
        })
    );
    assert_eq!(
        NormDate::new(2100, 2, 29),
        Err(DateError::InvalidDay {
            year: 2100,
            month: 2,
            day: 29,
        })
    );
    assert_eq!(
        NormDate::new(2023, 2, 29),
        Err(DateError::InvalidDay {
            year: 2023,
            month: 2,
            day: 29,
        })
    );

    assert!(NormDate::new(1900, 2, 28).is_ok());
    assert!(NormDate::new(2100, 2, 28).is_ok());
}

/// Проверяет граничные проверки года, месяца и числа дней в месяцах для `NormDate::new`.
#[test]
fn norm_date_validation_boundaries() {
    assert_eq!(
        NormDate::new(1899, 12, 31),
        Err(DateError::InvalidYear(1899))
    );
    assert_eq!(NormDate::new(3000, 1, 1), Err(DateError::InvalidYear(3000)));
    assert!(NormDate::new(1900, 1, 1).is_ok());
    assert!(NormDate::new(2999, 12, 31).is_ok());

    assert_eq!(NormDate::new(2024, 0, 1), Err(DateError::InvalidMonth(0)));
    assert_eq!(NormDate::new(2024, 13, 1), Err(DateError::InvalidMonth(13)));

    assert_eq!(
        NormDate::new(2024, 1, 0),
        Err(DateError::InvalidDay {
            year: 2024,
            month: 1,
            day: 0,
        })
    );
    assert_eq!(
        NormDate::new(2024, 4, 31),
        Err(DateError::InvalidDay {
            year: 2024,
            month: 4,
            day: 31,
        })
    );
    assert_eq!(
        NormDate::new(2024, 1, 32),
        Err(DateError::InvalidDay {
            year: 2024,
            month: 1,
            day: 32,
        })
    );
    assert!(NormDate::new(2024, 4, 30).is_ok());
    assert!(NormDate::new(2024, 1, 31).is_ok());
}

/// Проверяет `NormDate::parse_iso` на валидных строках, ошибках формата и календарных ошибках.
#[test]
fn norm_date_parse_iso_valid_and_invalid() {
    let leap = NormDate::parse_iso("2024-02-29").unwrap();
    assert_eq!(leap.year(), 2024);
    assert_eq!(leap.month(), 2);
    assert_eq!(leap.day(), 29);

    assert_eq!(
        NormDate::parse_iso("1900-01-01"),
        Ok(NormDate::new(1900, 1, 1).unwrap())
    );
    assert_eq!(
        NormDate::parse_iso("2999-12-31"),
        Ok(NormDate::new(2999, 12, 31).unwrap())
    );

    for bad_format in [
        "",
        "2024-2-29",
        "24-02-29",
        "2024/02/29",
        "2024-02-29T00:00:00Z",
        "2024-02-29-01",
        "abcd-02-29",
    ] {
        assert_eq!(
            NormDate::parse_iso(bad_format),
            Err(DateError::InvalidFormat(bad_format.to_owned())),
            "ожидалась ошибка InvalidFormat для `{bad_format}`"
        );
    }

    assert_eq!(
        NormDate::parse_iso("2100-02-29"),
        Err(DateError::InvalidDay {
            year: 2100,
            month: 2,
            day: 29,
        })
    );
    assert_eq!(
        NormDate::parse_iso("1899-01-01"),
        Err(DateError::InvalidYear(1899))
    );
    assert_eq!(
        NormDate::parse_iso("2024-13-01"),
        Err(DateError::InvalidMonth(13))
    );
}

/// Проверяет `NormDate::to_yyyymmdd` и монотонность порядка `Ord`.
#[test]
fn norm_date_to_yyyymmdd_and_ordering() {
    let d1 = NormDate::new(1900, 1, 1).unwrap();
    let d2 = NormDate::new(2024, 2, 29).unwrap();
    let d3 = NormDate::new(2999, 12, 31).unwrap();

    assert_eq!(d1.to_yyyymmdd(), 19_000_101);
    assert_eq!(d2.to_yyyymmdd(), 20_240_229);
    assert_eq!(d3.to_yyyymmdd(), 29_991_231);
    assert!(d1 < d2);
    assert!(d2 < d3);
}

/// Проверяет `Display`, `serde_json` round-trip и `schemars::schema_for!(NormDate)`.
#[test]
fn norm_date_serde_json_and_schemars() {
    let date = NormDate::new(2024, 2, 29).unwrap();
    assert_eq!(date.to_string(), "2024-02-29");

    let json = serde_json::to_string(&date).unwrap();
    assert_eq!(json, "\"2024-02-29\"");
    let decoded: NormDate = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, date);

    assert!(serde_json::from_str::<NormDate>("\"2100-02-29\"").is_err());
    assert!(serde_json::from_str::<NormDate>("\"not-a-date\"").is_err());

    let schema = schema_for!(NormDate);
    let value = serde_json::to_value(&schema).unwrap();
    assert_eq!(value.get("type").and_then(Value::as_str), Some("string"));
    assert_eq!(value.get("format").and_then(Value::as_str), Some("date"));
    assert!(value.get("pattern").and_then(Value::as_str).is_some());
}

// =================================================================================================
// 7. ModelFederation, ModelShard, IDs, ComplianceStatus, ComplianceVerdict, GeometryQuality
// =================================================================================================

/// Проверяет точность `world_to_local` / `local_to_world` на госкоординатах `(500_000, 6_000_000, 150)` (`< 1e-12`).
#[test]
fn federation_state_coordinates_world_local_precision() {
    let origin = DVec3::new(500_000.0, 6_000_000.0, 150.0);
    let fed = ModelFederation::new("fed-minsk-01", origin).unwrap();

    // Начало координат федерации переходит строго в локальный ноль.
    let zero_local = fed.world_to_local(origin).unwrap();
    assert!(zero_local.length() < 1e-12);
    let zero_back = fed.local_to_world(zero_local).unwrap();
    assert!((zero_back - origin).length() < 1e-12);

    // Проверка round-trip мировой точки с миллиметровой детализацией (по лемме Штербенца ошибка < 1e-12).
    let world = DVec3::new(500_123.456_789, 6_000_987.654_321, 162.345);
    let local = fed.world_to_local(world).unwrap();
    let restored = fed.local_to_world(local).unwrap();
    let roundtrip_err = (restored - world).length();
    assert!(
        roundtrip_err < 1e-12,
        "погрешность round-trip госкоординат превысила 1e-12: {roundtrip_err}"
    );

    // Проверка двоично-точного смещения локальной точки туда и обратно.
    let exact_local = DVec3::new(12.5, -34.25, 5.125);
    let exact_world = fed.local_to_world(exact_local).unwrap();
    let exact_local_back = fed.world_to_local(exact_world).unwrap();
    assert!((exact_local_back - exact_local).length() < 1e-12);
}

/// Проверяет Fail-Closed защиту от `NaN`, `+Inf`, `-Inf` и переполнения `f64` в `ModelFederation`.
#[test]
fn federation_fail_closed_on_non_finite_coordinates() {
    let bad_vectors = [
        DVec3::new(f64::NAN, 0.0, 0.0),
        DVec3::new(0.0, f64::INFINITY, 0.0),
        DVec3::new(0.0, 0.0, f64::NEG_INFINITY),
    ];

    // Неконечный `federation_origin` отклоняется при создании.
    for bad in bad_vectors {
        assert_eq!(
            ModelFederation::new("bad-origin", bad),
            Err(FederationError::NonFiniteCoordinates)
        );
    }

    let mut fed = ModelFederation::new("fed-safe", DVec3::new(100.0, 200.0, 10.0)).unwrap();
    for bad in bad_vectors {
        assert_eq!(
            fed.register_shard(shard_reg("S_BAD", 10, bad)),
            Err(FederationError::NonFiniteCoordinates)
        );
        assert_eq!(
            fed.world_to_local(bad),
            Err(FederationError::NonFiniteCoordinates)
        );
        assert_eq!(
            fed.local_to_world(bad),
            Err(FederationError::NonFiniteCoordinates)
        );
    }
    assert_eq!(fed.shards(), []);

    // Переполнение до `Inf` при сложении/вычитании конечных `f64::MAX`.
    let extreme_fed = ModelFederation::new("fed-extreme", DVec3::new(f64::MAX, 0.0, 0.0)).unwrap();
    assert_eq!(
        extreme_fed.local_to_world(DVec3::new(f64::MAX, 0.0, 0.0)),
        Err(FederationError::NonFiniteCoordinates)
    );
    assert_eq!(
        extreme_fed.world_to_local(DVec3::new(-f64::MAX, 0.0, 0.0)),
        Err(FederationError::NonFiniteCoordinates)
    );
}

/// Проверяет полную биекцию `EntityId <-> GlobalEntityKey` при наличии пустых шардов (`entity_count == 0`).
#[test]
fn federation_entity_bijection_with_empty_shards() {
    let mut fed = ModelFederation::new("fed-bijection", DVec3::ZERO).unwrap();
    let s0 = fed
        .register_shard(shard_reg("EMPTY_HEAD", 0, DVec3::ZERO))
        .unwrap();
    let s1 = fed
        .register_shard(shard_reg("AR_SEC1", 3, DVec3::ZERO))
        .unwrap();
    let s2 = fed
        .register_shard(shard_reg("EMPTY_MID_1", 0, DVec3::ZERO))
        .unwrap();
    let s3 = fed
        .register_shard(shard_reg("EMPTY_MID_2", 0, DVec3::ZERO))
        .unwrap();
    let s4 = fed
        .register_shard(shard_reg("KR_SEC1", 5, DVec3::ZERO))
        .unwrap();
    let s5 = fed
        .register_shard(shard_reg("EMPTY_TAIL", 0, DVec3::ZERO))
        .unwrap();

    assert_eq!(fed.total_entities(), 8);
    assert_eq!(fed.shards().len(), 6);
    assert_eq!(fed.shard(s0).unwrap().entity_end(), 0);
    assert!(!fed.shard(s0).unwrap().contains_entity(EntityId(0)));
    assert_eq!(fed.shard(s1).unwrap().entity_end(), 3);
    assert!(fed.shard(s1).unwrap().contains_entity(EntityId(2)));
    assert!(!fed.shard(s1).unwrap().contains_entity(EntityId(3)));
    assert!(!fed.shard(s2).unwrap().contains_entity(EntityId(3)));
    assert!(!fed.shard(s3).unwrap().contains_entity(EntityId(3)));
    assert!(fed.shard(s4).unwrap().contains_entity(EntityId(3)));
    assert!(fed.shard(s4).unwrap().contains_entity(EntityId(7)));
    assert!(!fed.shard(s5).unwrap().contains_entity(EntityId(7)));

    let expected_keys = [
        GlobalEntityKey {
            shard_id: s1,
            local_offset: 0,
        },
        GlobalEntityKey {
            shard_id: s1,
            local_offset: 1,
        },
        GlobalEntityKey {
            shard_id: s1,
            local_offset: 2,
        },
        GlobalEntityKey {
            shard_id: s4,
            local_offset: 0,
        },
        GlobalEntityKey {
            shard_id: s4,
            local_offset: 1,
        },
        GlobalEntityKey {
            shard_id: s4,
            local_offset: 2,
        },
        GlobalEntityKey {
            shard_id: s4,
            local_offset: 3,
        },
        GlobalEntityKey {
            shard_id: s4,
            local_offset: 4,
        },
    ];

    for (raw_id, expected_key) in expected_keys.iter().enumerate() {
        let entity_id = EntityId(u32::try_from(raw_id).unwrap());
        let actual_key = fed.to_global_key(entity_id);
        assert_eq!(actual_key, Some(*expected_key));
        assert_eq!(fed.to_entity_id(*expected_key), Ok(entity_id));
    }

    // Граничные и несуществующие индексы/ключи корректно отклоняются.
    assert_eq!(fed.to_global_key(EntityId(8)), None);
    assert_eq!(fed.to_global_key(EntityId(u32::MAX)), None);

    for empty_shard in [s0, s2, s3, s5] {
        let bad_key = GlobalEntityKey {
            shard_id: empty_shard,
            local_offset: 0,
        };
        assert_eq!(
            fed.to_entity_id(bad_key),
            Err(FederationError::EntityKeyOutOfBounds(bad_key))
        );
    }

    let missing_shard_key = GlobalEntityKey {
        shard_id: ShardId(99),
        local_offset: 0,
    };
    assert_eq!(
        fed.to_entity_id(missing_shard_key),
        Err(FederationError::EntityKeyOutOfBounds(missing_shard_key))
    );
    let out_of_range_local = GlobalEntityKey {
        shard_id: s1,
        local_offset: 3,
    };
    assert_eq!(
        fed.to_entity_id(out_of_range_local),
        Err(FederationError::EntityKeyOutOfBounds(out_of_range_local))
    );
}

/// Проверяет пустую федерацию и федерацию исключительно из пустых шардов (`total_entities == 0`).
#[test]
fn federation_all_empty_shards_and_zero_entities() {
    let mut fed = ModelFederation::new("fed-empty", DVec3::ZERO).unwrap();
    assert_eq!(fed.total_entities(), 0);
    assert_eq!(fed.to_global_key(EntityId(0)), None);

    let s0 = fed
        .register_shard(shard_reg("ZERO_1", 0, DVec3::ZERO))
        .unwrap();
    let _s1 = fed
        .register_shard(shard_reg("ZERO_2", 0, DVec3::ZERO))
        .unwrap();

    assert_eq!(fed.total_entities(), 0);
    assert_eq!(fed.to_global_key(EntityId(0)), None);
    let key = GlobalEntityKey {
        shard_id: s0,
        local_offset: 0,
    };
    assert_eq!(
        fed.to_entity_id(key),
        Err(FederationError::EntityKeyOutOfBounds(key))
    );
}

/// Проверяет защиту от дублирующихся имён шардов без изменения состояния федерации.
#[test]
fn federation_duplicate_shard_name_rejected() {
    let mut fed = ModelFederation::new("fed-dup", DVec3::ZERO).unwrap();
    fed.register_shard(shard_reg("AR_MAIN", 10, DVec3::ZERO))
        .unwrap();

    let err = fed.register_shard(shard_reg("AR_MAIN", 20, DVec3::ZERO));
    assert_eq!(
        err,
        Err(FederationError::DuplicateShardName("AR_MAIN".to_owned()))
    );
    assert_eq!(fed.shards().len(), 1);
    assert_eq!(fed.total_entities(), 10);
}

/// Проверяет защиту от переполнения `total_entities` (`u32`) и корректность границы `u32::MAX`.
#[test]
fn federation_total_entities_overflow_rejected() {
    let mut fed = ModelFederation::new("fed-overflow", DVec3::ZERO).unwrap();
    let first_count = u32::MAX - 5;
    fed.register_shard(shard_reg("MEGA_1", first_count, DVec3::ZERO))
        .unwrap();

    // Добавление 6 элементов переполняет `u32` и не мутирует состояние.
    assert_eq!(
        fed.register_shard(shard_reg("MEGA_OVERFLOW", 6, DVec3::ZERO)),
        Err(FederationError::EntityCountOverflow)
    );
    assert_eq!(fed.shards().len(), 1);
    assert_eq!(fed.total_entities(), first_count);

    // Добавление ровно 5 элементов достигает `u32::MAX` без переполнения.
    let s1 = fed
        .register_shard(shard_reg("MEGA_FIT", 5, DVec3::ZERO))
        .unwrap();
    assert_eq!(fed.total_entities(), u32::MAX);

    let last_id = EntityId(u32::MAX - 1);
    let last_key = GlobalEntityKey {
        shard_id: s1,
        local_offset: 4,
    };
    assert_eq!(fed.to_global_key(last_id), Some(last_key));
    assert_eq!(fed.to_entity_id(last_key), Ok(last_id));
    assert_eq!(fed.to_global_key(EntityId(u32::MAX)), None);
}

/// Проверяет `Display`, `serde_json` round-trip идентификаторов/дисциплин/федерации и `schema_for!(ModelFederation)`.
#[test]
fn federation_and_ids_serde_display_schemars() {
    let key = GlobalEntityKey {
        shard_id: ShardId(2),
        local_offset: 7,
    };
    assert_eq!(key.to_string(), "shard#2:7");

    // Round-trip всех плотных ID-обёрток.
    let ids_tuple = (
        ClassId(1),
        RoleId(2),
        PropId(3),
        RelationId(4),
        ShardId(5),
        EntityId(6),
        StringId(7),
        key,
    );
    let ids_json = serde_json::to_string(&ids_tuple).unwrap();
    let ids_decoded: (
        ClassId,
        RoleId,
        PropId,
        RelationId,
        ShardId,
        EntityId,
        StringId,
        GlobalEntityKey,
    ) = serde_json::from_str(&ids_json).unwrap();
    assert_eq!(ids_decoded, ids_tuple);

    // Федерация с разными дисциплинами и версиями IFC.
    let mut fed =
        ModelFederation::new("fed-schema-test", DVec3::new(500_000.0, 6_000_000.0, 150.0)).unwrap();
    fed.register_shard(ShardRegistration {
        name: "TX_01".to_owned(),
        discipline: FederationDiscipline::Other("ТХ".to_owned()),
        source_schema: IfcSchemaVersion::Ifc4x3,
        content_hash_xxh3: 42,
        entity_count: 12,
        local_origin_offset: DVec3::new(1.5, -2.25, 0.0),
    })
    .unwrap();

    let fed_json = serde_json::to_string(&fed).unwrap();
    let fed_decoded: ModelFederation = serde_json::from_str(&fed_json).unwrap();
    assert_eq!(fed_decoded, fed);

    // Генерация JSON Schema для `ModelFederation`.
    let schema = schema_for!(ModelFederation);
    let schema_val = serde_json::to_value(&schema).unwrap();
    let props = schema_val
        .get("properties")
        .and_then(Value::as_object)
        .expect("схема ModelFederation должна содержать объект properties");
    for field in [
        "federation_id",
        "federation_origin",
        "shards",
        "total_entities",
    ] {
        assert!(
            props.contains_key(field),
            "в схеме ModelFederation отсутствует поле `{field}`"
        );
    }
}

/// Проверяет все 6 канонических статусов `ComplianceStatus` и их JSON-представление `SCREAMING_SNAKE_CASE`.
#[test]
fn compliance_status_six_variants_and_serde() {
    let all_statuses = [
        (ComplianceStatus::Compliant, "\"COMPLIANT\""),
        (ComplianceStatus::NonCompliant, "\"NON_COMPLIANT\""),
        (ComplianceStatus::NotApplicable, "\"NOT_APPLICABLE\""),
        (
            ComplianceStatus::InsufficientInformation,
            "\"INSUFFICIENT_INFORMATION\"",
        ),
        (ComplianceStatus::HumanRequired, "\"HUMAN_REQUIRED\""),
        (ComplianceStatus::Indeterminate, "\"INDETERMINATE\""),
    ];

    let mut unique = HashSet::new();
    for (status, expected_json) in all_statuses {
        unique.insert(status);
        let serialized = serde_json::to_string(&status).unwrap();
        assert_eq!(serialized, expected_json);
        let decoded: ComplianceStatus = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded, status);
    }
    assert_eq!(unique.len(), 6);
}

/// Проверяет `ComplianceVerdict::new`, `ComplianceVerdict::waived`, `SubstantiationKind` и `schema_for!(ComplianceVerdict)`.
#[test]
fn compliance_verdict_new_waived_and_schemars() {
    let plain = ComplianceVerdict::new(ComplianceStatus::NonCompliant);
    assert_eq!(plain.status, ComplianceStatus::NonCompliant);
    assert!(!plain.is_waived());
    assert!(plain.waived_by.is_none());

    let kinds = [
        SubstantiationKind::FireRiskCalculation,
        SubstantiationKind::SpecialTechnicalConditions,
        SubstantiationKind::TestProtocol,
        SubstantiationKind::ModelingReport,
        SubstantiationKind::ExpertOpinion,
    ];

    for (idx, kind) in kinds.into_iter().enumerate() {
        let issued_on = if idx.is_multiple_of(2) {
            Some(NormDate::new(2024, 2, 29).unwrap())
        } else {
            None
        };
        let artifact = SubstantiationRef {
            artifact_id: format!("ART-{idx}"),
            kind,
            basis_clause: "ФЗ-384 ст. 15 ч. 6".to_owned(),
            issued_on,
        };
        let verdict = ComplianceVerdict::waived(ComplianceStatus::NonCompliant, artifact.clone());
        assert!(verdict.is_waived());
        assert_eq!(verdict.waived_by.as_ref(), Some(&artifact));

        let json = serde_json::to_string(&verdict).unwrap();
        let decoded: ComplianceVerdict = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, verdict);
    }

    // Проверка JSON Schema для `ComplianceVerdict`.
    let schema = schema_for!(ComplianceVerdict);
    let schema_val = serde_json::to_value(&schema).unwrap();
    let props = schema_val
        .get("properties")
        .and_then(Value::as_object)
        .expect("схема ComplianceVerdict должна содержать объект properties");
    assert!(props.contains_key("status"));
    assert!(props.contains_key("waived_by"));

    let schema_text = serde_json::to_string(&schema).unwrap();
    assert!(schema_text.contains("COMPLIANT"));
    assert!(schema_text.contains("INDETERMINATE"));
}

/// Проверяет `DeonticModality` и Fail-Closed предикат `GeometryQuality::is_usable_for_strict_check`.
#[test]
fn deontic_modality_and_geometry_quality_strict_check() {
    let modalities = [
        (DeonticModality::Must, "\"MUST\""),
        (DeonticModality::MustNot, "\"MUST_NOT\""),
        (DeonticModality::May, "\"MAY\""),
        (DeonticModality::Recommended, "\"RECOMMENDED\""),
    ];
    for (modality, expected_json) in modalities {
        let json = serde_json::to_string(&modality).unwrap();
        assert_eq!(json, expected_json);
        let decoded: DeonticModality = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, modality);
    }

    assert!(GeometryQuality::Exact.is_usable_for_strict_check());
    assert!(!GeometryQuality::Approximate.is_usable_for_strict_check());
    assert!(!GeometryQuality::Failed.is_usable_for_strict_check());

    for quality in [
        GeometryQuality::Exact,
        GeometryQuality::Approximate,
        GeometryQuality::Failed,
    ] {
        let json = serde_json::to_string(&quality).unwrap();
        let decoded: GeometryQuality = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, quality);
    }
}

// =================================================================================================
// 8. Property-based тесты (`proptest`): поле Q, округление, CSC, единицы, федерация, даты
// =================================================================================================

proptest! {
    /// Свойство: сложение и умножение `ExactRational` коммутативны для `Small` и `Big`.
    #[test]
    fn prop_exact_rational_add_mul_commutative(
        a in arb_exact_rational(),
        b in arb_exact_rational(),
    ) {
        prop_assert_eq!(&a + &b, &b + &a);
        prop_assert_eq!(&a * &b, &b * &a);
    }

    /// Свойство: сложение и умножение `ExactRational` ассоциативны для `Small` и `Big`.
    #[test]
    fn prop_exact_rational_add_mul_associative(
        a in arb_exact_rational(),
        b in arb_exact_rational(),
        c in arb_exact_rational(),
    ) {
        prop_assert_eq!(&(&a + &b) + &c, &a + &(&b + &c));
        prop_assert_eq!(&(&a * &b) * &c, &a * &(&b * &c));
    }

    /// Свойство: дистрибутивность `a * (b + c) == a * b + a * c` для `Small` и `Big`.
    #[test]
    fn prop_exact_rational_distributive(
        a in arb_exact_rational(),
        b in arb_exact_rational(),
        c in arb_exact_rational(),
    ) {
        let lhs = &a * &(&b + &c);
        let rhs = &(&a * &b) + &(&a * &c);
        prop_assert_eq!(lhs, rhs);
    }

    /// Свойство: существование аддитивного и мультипликативного обратного (`a * (1/a) == 1`).
    #[test]
    fn prop_exact_rational_additive_and_multiplicative_inverse(a in arb_exact_rational()) {
        let a_copy = a.clone();
        let neg_a = -&a;
        prop_assert_eq!(&a + &neg_a, ExactRational::zero());
        prop_assert_eq!(&a - &a_copy, ExactRational::zero());
        prop_assert_eq!(&(-&neg_a), &a_copy);

        if a.is_zero() {
            prop_assert_eq!(a.checked_recip(), Err(MathError::DivisionByZero));
        } else {
            let inv = a.checked_recip().expect("ненулевой элемент обязан быть обратимым");
            prop_assert_eq!(&a * &inv, ExactRational::one());
            prop_assert_eq!(a.checked_div(&a_copy), Ok(ExactRational::one()));
        }
    }

    /// Свойство: полная согласованность `Eq`, `Hash`, `Ord` и канонизации `Small`/`Big`.
    #[test]
    fn prop_exact_rational_eq_hash_ord_consistency(
        a in arb_exact_rational(),
        b in arb_exact_rational(),
    ) {
        // Порядок `Ord` полностью совпадает с эталонным `BigRational`.
        let a_copy = a.clone();
        let cmp_ab = a.cmp(&b);
        let cmp_ba = b.cmp(&a);
        prop_assert_eq!(cmp_ab, a.to_big_rational().cmp(&b.to_big_rational()));
        prop_assert_eq!(cmp_ab, cmp_ba.reverse());
        prop_assert_eq!(a.cmp(&a_copy), Ordering::Equal);
        prop_assert_eq!(cmp_ab.is_eq(), a == b);

        if a == b {
            prop_assert_eq!(hash_of(&a), hash_of(&b));
            prop_assert_eq!(a.is_small(), b.is_small());
        }

        // Масштабирование на `Big`-множитель и обратное деление сохраняют каноническую форму и хеш.
        let big_factor = ExactRational::try_from_big(BigRational::from_integer(
            BigInt::from(1u8) << 135usize,
        ))
        .expect("знаменатель 1 не равен нулю");
        let roundtrip = (&a * &big_factor)
            .checked_div(&big_factor)
            .expect("делитель 2^135 строго ненулевой");
        prop_assert_eq!(&roundtrip, &a);
        prop_assert_eq!(hash_of(&roundtrip), hash_of(&a));
        prop_assert_eq!(roundtrip.is_small(), a.is_small());
    }

    /// Свойство: транзитивность строгого линейного порядка `Ord` на `ExactRational`.
    #[test]
    fn prop_exact_rational_ord_transitivity(
        a in arb_exact_rational(),
        b in arb_exact_rational(),
        c in arb_exact_rational(),
    ) {
        let mut sorted = [a, b, c];
        sorted.sort();
        prop_assert!(sorted[0] <= sorted[1]);
        prop_assert!(sorted[1] <= sorted[2]);
        prop_assert!(sorted[0] <= sorted[2]);
    }

    /// Свойство: ни одна пара `(i128, i128)` не вызывает паник в конструкторе, `neg`, `abs`, округлении и `SMT-LIB2`.
    #[test]
    fn prop_exact_rational_i128_pairs_never_panic(num in any::<i128>(), den in any::<i128>()) {
        match ExactRational::new(num, den) {
            Err(MathError::DivisionByZero) => prop_assert_eq!(den, 0),
            Err(other) => {
                return Err(TestCaseError::fail(format!(
                    "неожиданная ошибка конструктора: {other:?}"
                )));
            }
            Ok(val) => {
                prop_assert_ne!(den, 0);
                let neg_val = -&val;
                let abs_val = val.abs();
                prop_assert!(!abs_val.is_negative());
                prop_assert_eq!(-&neg_val, val.clone());
                let _ = val.round_to_integer(RoundMode::Floor);
                let _ = val.round_to_integer(RoundMode::Ceil);
                let _ = val.round_to_integer(RoundMode::HalfUp);
                let _ = val.round_to_integer(RoundMode::HalfEven);
                let smt = val.to_smtlib();
                prop_assert!(!smt.is_empty());
                if !val.is_zero() {
                    prop_assert!(val.checked_recip().is_ok());
                }
            }
        }
    }

    /// Свойство: математические инварианты всех четырёх режимов округления (`Floor`/`Ceil`/`HalfUp`/`HalfEven`).
    #[test]
    fn prop_exact_rational_rounding_invariants(x in arb_exact_rational()) {
        let floor_i = x.round_to_integer(RoundMode::Floor);
        let ceil_i = x.round_to_integer(RoundMode::Ceil);
        let floor_r = ExactRational::try_from_big(BigRational::from_integer(floor_i.clone()))
            .expect("знаменатель 1 не равен нулю");
        let ceil_r = ExactRational::try_from_big(BigRational::from_integer(ceil_i.clone()))
            .expect("знаменатель 1 не равен нулю");

        prop_assert!(floor_r <= x);
        prop_assert!(x <= ceil_r);
        if x.is_integer() {
            prop_assert_eq!(&ceil_i, &floor_i);
        } else {
            prop_assert_eq!(&ceil_i - &floor_i, BigInt::from(1u8));
        }

        // Симметрии относительно знака для `Floor`/`Ceil`, `HalfUp` и `HalfEven`.
        let neg_x = -&x;
        prop_assert_eq!(neg_x.round_to_integer(RoundMode::Ceil), -&floor_i);
        prop_assert_eq!(neg_x.round_to_integer(RoundMode::Floor), -&ceil_i);
        prop_assert_eq!(
            neg_x.round_to_integer(RoundMode::HalfUp),
            -x.round_to_integer(RoundMode::HalfUp)
        );
        prop_assert_eq!(
            neg_x.round_to_integer(RoundMode::HalfEven),
            -x.round_to_integer(RoundMode::HalfEven)
        );
    }

    /// Свойство: строковый и JSON round-trip `ExactRational` сохраняют точное значение и ветку `Small`/`Big`.
    #[test]
    fn prop_exact_rational_serde_and_str_roundtrip(x in arb_exact_rational()) {
        let as_str = x.to_string();
        let parsed = ExactRational::from_decimal_str(&as_str)
            .expect("каноническая строка Display обязана разбираться");
        prop_assert_eq!(&parsed, &x);
        prop_assert_eq!(parsed.is_small(), x.is_small());

        let json = serde_json::to_string(&x).expect("сериализация ExactRational не падает");
        let decoded: ExactRational =
            serde_json::from_str(&json).expect("десериализация ExactRational не падает");
        prop_assert_eq!(&decoded, &x);
        prop_assert_eq!(decoded.is_small(), x.is_small());
    }

    /// Свойство: точный round-trip `ScaledI64 -> ExactRational -> ScaledI64` для всех `raw: i64` и `scale in -18..=18`.
    #[test]
    fn prop_scaled_i64_roundtrip(
        raw in any::<i64>(),
        exp in MIN_COLUMN_SCALE..=MAX_COLUMN_SCALE,
    ) {
        let scale = ColumnScale::new(exp).expect("масштаб в допустимых пределах -18..=18");
        let scaled = ScaledI64(raw);
        let exact = scaled.to_exact(scale);
        let restored = ScaledI64::from_exact_lossless(&exact, scale);
        prop_assert_eq!(restored, Ok(scaled));

        let cell = ScaledColumnValue::from_exact_lossless(&exact, scale);
        prop_assert_eq!(&cell, &ScaledColumnValue::Inline(scaled));
        prop_assert_eq!(cell.to_exact(scale), exact);
    }

    /// Свойство: точный аффинный round-trip температур `C -> K -> F -> C` и `C -> F -> K -> C` без потерь.
    #[test]
    fn prop_temperature_c_k_f_c_roundtrip(temp_c in arb_exact_rational()) {
        let kelvin = convert_exact(&temp_c, UnitOfMeasure::Celsius, UnitOfMeasure::Kelvin)
            .expect("Celsius -> Kelvin совместимы");
        let fahrenheit = convert_exact(&kelvin, UnitOfMeasure::Kelvin, UnitOfMeasure::Fahrenheit)
            .expect("Kelvin -> Fahrenheit совместимы");
        let back_c = convert_exact(&fahrenheit, UnitOfMeasure::Fahrenheit, UnitOfMeasure::Celsius)
            .expect("Fahrenheit -> Celsius совместимы");
        prop_assert_eq!(&back_c, &temp_c);

        // Обратный цикл `C -> F -> K -> C` также обязан быть точным тождеством.
        let via_f = convert_exact(&temp_c, UnitOfMeasure::Celsius, UnitOfMeasure::Fahrenheit)
            .expect("Celsius -> Fahrenheit совместимы");
        let via_k = convert_exact(&via_f, UnitOfMeasure::Fahrenheit, UnitOfMeasure::Kelvin)
            .expect("Fahrenheit -> Kelvin совместимы");
        let back_c_2 = convert_exact(&via_k, UnitOfMeasure::Kelvin, UnitOfMeasure::Celsius)
            .expect("Kelvin -> Celsius совместимы");
        prop_assert_eq!(&back_c_2, &temp_c);
    }

    /// Свойство: точный round-trip `from -> to -> from == id` для всех линейных физических размерностей.
    #[test]
    fn prop_linear_units_roundtrip(
        value in arb_exact_rational(),
        pair_idx in 0usize..LINEAR_UNIT_PAIRS.len(),
    ) {
        let (from, to) = LINEAR_UNIT_PAIRS[pair_idx];
        let converted = convert_exact(&value, from, to).expect("единицы пары одной размерности");
        let restored = convert_exact(&converted, to, from).expect("обратная конвертация совместима");
        prop_assert_eq!(restored, value);
    }

    /// Свойство: биекция `EntityId <-> GlobalEntityKey` для произвольного числа шардов (вкл. пустые).
    #[test]
    fn prop_federation_bijection_arbitrary_shards(
        counts in prop::collection::vec(0u32..=15u32, 0usize..=12usize),
    ) {
        let mut fed = ModelFederation::new("prop-fed", DVec3::ZERO).unwrap();
        let mut expected_total = 0u32;
        for (idx, count) in counts.into_iter().enumerate() {
            let name = format!("SHARD_{idx}");
            fed.register_shard(shard_reg(&name, count, DVec3::ZERO))
                .expect("уникальное имя и малый размер не вызывают ошибок");
            expected_total += count;
        }
        prop_assert_eq!(fed.total_entities(), expected_total);

        let mut seen_keys = HashSet::new();
        for raw_id in 0..expected_total {
            let entity_id = EntityId(raw_id);
            let key = fed
                .to_global_key(entity_id)
                .expect("валидный EntityId обязан маппиться в GlobalEntityKey");
            prop_assert!(seen_keys.insert(key), "обнаружена коллизия ключа {key}");
            prop_assert_eq!(fed.to_entity_id(key), Ok(entity_id));
        }

        prop_assert_eq!(fed.to_global_key(EntityId(expected_total)), None);
    }

    /// Свойство: round-trip `world_to_local` / `local_to_world` в госкоординатах `(500_000, 6_000_000, 150)` с ошибкой `< 1e-12`.
    #[test]
    fn prop_federation_world_local_roundtrip_state_coords(
        dx_mm in -500_000i32..=500_000i32,
        dy_mm in -500_000i32..=500_000i32,
        dz_mm in -500_000i32..=500_000i32,
    ) {
        let origin = DVec3::new(500_000.0, 6_000_000.0, 150.0);
        let fed = ModelFederation::new("prop-state-coords", origin).unwrap();

        let delta = DVec3::new(
            f64::from(dx_mm) / 1_000.0,
            f64::from(dy_mm) / 1_000.0,
            f64::from(dz_mm) / 1_000.0,
        );
        let world = origin + delta;
        let local = fed.world_to_local(world).unwrap();
        let restored = fed.local_to_world(local).unwrap();
        let err = (restored - world).length();
        prop_assert!(
            err < 1e-12,
            "погрешность координатного round-trip {err} >= 1e-12 для delta={delta}"
        );
    }

    /// Свойство: `NormDate` сохраняет ISO round-trip и монотонность `to_yyyymmdd` относительно `Ord`.
    #[test]
    fn prop_norm_date_iso_and_yyyymmdd_monotonic(
        d1 in arb_norm_date(),
        d2 in arb_norm_date(),
    ) {
        prop_assert_eq!(NormDate::parse_iso(&d1.to_string()), Ok(d1));
        prop_assert_eq!(d1.cmp(&d2), d1.to_yyyymmdd().cmp(&d2.to_yyyymmdd()));
    }
}
