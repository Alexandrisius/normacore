//! Полный набор тестов оценщика `Core IR`, `RuleIr`, `MapEvalContext`, `DerivedProperties`,
//! `EvalBudget`, 4 программных пилотов СН/СП и `proptest` на алгебру `SI`.

use std::collections::HashMap;

use normacore_core::{
    ClassId, ClimateParameterClass, ComplianceStatus, DeonticModality, EntityId, ExactRational,
    FireResistanceRating, Jurisdiction, JurisdictionProfile, LifecycleScope, MathError,
    NeighborBuildingInfo, NormDate, OntologyClosure, OntologyGraph, OntologyScope,
    PhysicalQuantity, ProjectContextData, PropId, PropertyDefinition, PropertyType, RelationId,
    RoleId, RoundMode, SiteContextData, SubstantiationKind, SubstantiationRef, UnitError,
    UnitOfMeasure, UpperRoleKind, UpperRootKind,
};
use normacore_dsl::{
    AggregateOp, AggregationScope, AlternativeCompliance, AxisKey, AxisMatchMode, BinaryOp,
    CORE_IR_SCHEMA_VERSION, CellValue, ClauseVerifiability, DecidabilityProfile,
    DerivedPropertyDef, DocumentMeta, DocumentScope, EntityRecord, EvalBudget, EvalContext,
    EvalError, EvalVal, Expr, InterpolationMode, LiteralValue, MAX_CROSS_REF_DEPTH, MAX_EXPR_DEPTH,
    MAX_IDENTIFIER_LEN, MAX_MODIFIER_RATIONAL_BITS, MandatoryLevel, MapEvalContext, ModifierOp,
    ModifierPolicy, ProjectContextField, RegulatoryScope, RuleBody, RuleIr, RulePackageIr,
    RuleSelector, RuntimeValue, SimplicialDiagonal, SiteContextField, SmartTable, SpatialLocality,
    SpatialPredicateKind, TableAxis, TableCmpOp, TableDomain, TableEntry, TableModifier, UnaryOp,
    evaluate_expr, evaluate_expr_with_budget, evaluate_expr_with_vars, evaluate_rule,
    evaluate_rule_with_budget, typecheck_package,
};
use proptest::prelude::*;

/// Короткий конструктор `ExactRational` из `i64`.
const fn rat(n: i64) -> ExactRational {
    ExactRational::from_i64(n)
}

/// Короткий конструктор рациональной дроби `num / den`.
#[allow(clippy::expect_used)]
fn frac(num: i128, den: i128) -> ExactRational {
    ExactRational::new(num, den).expect("ненулевой знаменатель")
}

/// Короткий конструктор календарной даты `NormDate`.
#[allow(clippy::expect_used)]
fn date(y: u16, m: u8, d: u8) -> NormDate {
    NormDate::new(y, m, d).expect("корректная дата")
}

/// Короткий конструктор предела огнестойкости `R/E/I`.
const fn rei(r: Option<u16>, e: Option<u16>, i: Option<u16>) -> FireResistanceRating {
    FireResistanceRating {
        r,
        e,
        i,
        w: None,
        s: None,
    }
}

/// Короткий конструктор `Expr::Literal(LiteralValue::Quantity)`.
const fn lit_qty(value: ExactRational, unit: UnitOfMeasure) -> Expr {
    Expr::Literal(LiteralValue::Quantity {
        value,
        quantity: unit.quantity(),
        unit,
    })
}

/// Короткий конструктор бинарного выражения `Expr::Binary`.
fn bin(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

/// Короткий конструктор унарного выражения `Expr::Unary`.
fn un(op: UnaryOp, expr: Expr) -> Expr {
    Expr::Unary {
        op,
        expr: Box::new(expr),
    }
}

/// Базовый нормативный контекст проекта строительства для тестов.
fn sample_project(jurisdiction: Jurisdiction) -> ProjectContextData {
    ProjectContextData {
        jurisdiction,
        climate_region: "IIБ".to_owned(),
        climate_param_class: ClimateParameterClass::ClassB,
        latitude_deg: frac(539, 10),
        wind_region: "II".to_owned(),
        snow_region: "III".to_owned(),
        seismic_intensity: 5,
        design_stage: "С".to_owned(),
        lifecycle_scope: LifecycleScope::NewBuild,
        regulatory_baseline_date: date(2025, 1, 1),
        substantiations: vec![],
    }
}

/// Базовый контекст площадки без соседних зданий.
fn empty_site() -> SiteContextData {
    SiteContextData {
        site_id: "site-01".to_owned(),
        neighbors: vec![],
        has_fire_lanes: true,
        has_shading_buildings: false,
    }
}

/// Создаёт пустой `MapEvalContext` с одной сущностью `EntityId(1)` класса `ClassId(1)`.
fn base_ctx() -> MapEvalContext {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));
    ctx
}

/// Создаёт базовую `RegulatoryScope` для заданной юрисдикции.
fn reg_scope(jurisdiction: Jurisdiction) -> RegulatoryScope {
    RegulatoryScope {
        jurisdiction,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![LifecycleScope::NewBuild],
        effective_from: Some(date(2020, 1, 1)),
        effective_until: Some(date(2030, 12, 31)),
    }
}

/// Создаёт базовое правило `RuleIr` с заданным `id`, `clause_id`, модальностью и телом.
fn make_rule(
    id: &str,
    clause_id: &str,
    modality: DeonticModality,
    class_id: ClassId,
    jurisdiction: Jurisdiction,
    body: RuleBody,
) -> RuleIr {
    RuleIr {
        id: id.to_owned(),
        clause_id: clause_id.to_owned(),
        source_span: format!("Тест п. {clause_id}"),
        authority_rank: 20,
        overrides: vec![],
        verifiability: ClauseVerifiability::ExecutableNative,
        modality,
        profile: DecidabilityProfile::DecidableLinear,
        selector: RuleSelector {
            facility_scope: None,
            subject_scope: OntologyScope::for_class(class_id),
            regulatory_scope: reg_scope(jurisdiction),
            context_predicates: vec![],
        },
        context: None,
        exclude_when: None,
        body,
    }
}

/// Строит число с ~12 984 битами (в пределах лимита `16 384`, но его квадрат > `16 384` бит).
fn near_limit_rational() -> ExactRational {
    let mut v = frac(3, 2);
    for _ in 0..13 {
        v = &v * &v;
    }
    v
}

// ============================================================================
// Группа A: Арифметика СИ, Temperature, Round, сравнения и Fail-Closed
// ============================================================================

#[test]
fn si_mul_and_div_all_12_pairs() {
    let ctx = base_ctx();
    let pairs: &[(UnitOfMeasure, UnitOfMeasure, UnitOfMeasure)] = &[
        (
            UnitOfMeasure::Meter,
            UnitOfMeasure::Meter,
            UnitOfMeasure::SquareMeter,
        ),
        (
            UnitOfMeasure::Meter,
            UnitOfMeasure::SquareMeter,
            UnitOfMeasure::CubicMeter,
        ),
        (
            UnitOfMeasure::SquareMeter,
            UnitOfMeasure::MeterPerSecond,
            UnitOfMeasure::CubicMeterPerSecond,
        ),
        (
            UnitOfMeasure::SquareMeter,
            UnitOfMeasure::Pascal,
            UnitOfMeasure::Newton,
        ),
        (
            UnitOfMeasure::SquareMeter,
            UnitOfMeasure::PersonPerSquareMeter,
            UnitOfMeasure::Piece,
        ),
        (
            UnitOfMeasure::CubicMeter,
            UnitOfMeasure::KgPerCubicMeter,
            UnitOfMeasure::Kilogram,
        ),
        (
            UnitOfMeasure::Second,
            UnitOfMeasure::MeterPerSecond,
            UnitOfMeasure::Meter,
        ),
        (
            UnitOfMeasure::Second,
            UnitOfMeasure::CubicMeterPerSecond,
            UnitOfMeasure::CubicMeter,
        ),
        (
            UnitOfMeasure::Meter,
            UnitOfMeasure::Newton,
            UnitOfMeasure::Joule,
        ),
        (
            UnitOfMeasure::Second,
            UnitOfMeasure::Watt,
            UnitOfMeasure::Joule,
        ),
        (
            UnitOfMeasure::WattPerMeterKelvin,
            UnitOfMeasure::SquareMeterKelvinPerWatt,
            UnitOfMeasure::Meter,
        ),
        (
            UnitOfMeasure::WattPerSquareMeterKelvin,
            UnitOfMeasure::SquareMeterKelvinPerWatt,
            UnitOfMeasure::Ratio,
        ),
    ];
    for &(ua, ub, uc) in pairs {
        // Прямое и коммутативное умножение: 2*ua * 3*ub == 6*uc.
        let ab = bin(BinaryOp::Mul, lit_qty(rat(2), ua), lit_qty(rat(3), ub));
        let ba = bin(BinaryOp::Mul, lit_qty(rat(3), ub), lit_qty(rat(2), ua));
        let expected_c = EvalVal::Ok(RuntimeValue::quantity(rat(6), uc));
        assert_eq!(evaluate_expr(&ab, EntityId(1), &ctx), expected_c);
        assert_eq!(evaluate_expr(&ba, EntityId(1), &ctx), expected_c);

        // Обратные деления: 6*uc / 2*ua == 3*ub и 6*uc / 3*ub == 2*ua.
        let ca = bin(BinaryOp::Div, lit_qty(rat(6), uc), lit_qty(rat(2), ua));
        let cb = bin(BinaryOp::Div, lit_qty(rat(6), uc), lit_qty(rat(3), ub));
        assert_eq!(
            evaluate_expr(&ca, EntityId(1), &ctx),
            EvalVal::Ok(RuntimeValue::quantity(rat(3), ub))
        );
        assert_eq!(
            evaluate_expr(&cb, EntityId(1), &ctx),
            EvalVal::Ok(RuntimeValue::quantity(rat(2), ua))
        );
    }

    // Несовместимая пара `Meter * Second` -> Fail-Closed `IncompatibleQuantities`.
    let bad = bin(
        BinaryOp::Mul,
        lit_qty(rat(2), UnitOfMeasure::Meter),
        lit_qty(rat(3), UnitOfMeasure::Second),
    );
    assert_eq!(
        evaluate_expr(&bad, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );
}

#[test]
fn si_add_sub_unit_conversion_mm_cm_m_and_slope() {
    let ctx = base_ctx();
    let e_add = bin(
        BinaryOp::Add,
        lit_qty(rat(500), UnitOfMeasure::Millimeter),
        lit_qty(frac(3, 2), UnitOfMeasure::Meter),
    );
    assert_eq!(
        evaluate_expr(&e_add, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(2), UnitOfMeasure::Meter))
    );

    let e_sub = bin(
        BinaryOp::Sub,
        lit_qty(rat(2), UnitOfMeasure::Meter),
        lit_qty(rat(25), UnitOfMeasure::Centimeter),
    );
    assert_eq!(
        evaluate_expr(&e_sub, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(frac(7, 4), UnitOfMeasure::Meter))
    );

    // Совместимость `Slope` и `Dimensionless` с промоутом в `Slope`.
    let slope_add = bin(
        BinaryOp::Add,
        Expr::Literal(LiteralValue::Quantity {
            value: rat(5),
            quantity: PhysicalQuantity::Slope,
            unit: UnitOfMeasure::Percent,
        }),
        Expr::Literal(LiteralValue::Rational(frac(3, 100))),
    );
    assert_eq!(
        evaluate_expr(&slope_add, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Quantity {
            value: frac(2, 25),
            quantity: PhysicalQuantity::Slope,
            unit: UnitOfMeasure::Ratio,
        })
    );
}

#[test]
fn int_div_returns_exact_rational_never_truncates() {
    let ctx = base_ctx();
    let e1 = bin(
        BinaryOp::Div,
        Expr::Literal(LiteralValue::Int(7)),
        Expr::Literal(LiteralValue::Int(2)),
    );
    let e2 = bin(
        BinaryOp::Div,
        Expr::Literal(LiteralValue::Int(-7)),
        Expr::Literal(LiteralValue::Int(2)),
    );
    assert_eq!(
        evaluate_expr(&e1, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Rational(frac(7, 2)))
    );
    assert_eq!(
        evaluate_expr(&e2, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Rational(frac(-7, 2)))
    );
}

#[test]
fn division_by_zero_int_rational_and_quantity() {
    let ctx = base_ctx();
    let cases = [
        bin(
            BinaryOp::Div,
            Expr::Literal(LiteralValue::Int(10)),
            Expr::Literal(LiteralValue::Int(0)),
        ),
        bin(
            BinaryOp::Div,
            Expr::Literal(LiteralValue::Rational(rat(1))),
            Expr::Literal(LiteralValue::Rational(rat(0))),
        ),
        bin(
            BinaryOp::Div,
            lit_qty(rat(10), UnitOfMeasure::Meter),
            lit_qty(rat(0), UnitOfMeasure::Second),
        ),
        bin(
            BinaryOp::Div,
            lit_qty(rat(10), UnitOfMeasure::Meter),
            Expr::Literal(LiteralValue::Int(0)),
        ),
    ];
    for expr in &cases {
        assert_eq!(
            evaluate_expr(expr, EntityId(1), &ctx),
            EvalVal::Err(EvalError::DivisionByZero)
        );
    }
}

#[test]
fn int_overflow_add_sub_mul_neg_abs() {
    let ctx = base_ctx();
    let cases = [
        bin(
            BinaryOp::Add,
            Expr::Literal(LiteralValue::Int(i64::MAX)),
            Expr::Literal(LiteralValue::Int(1)),
        ),
        bin(
            BinaryOp::Sub,
            Expr::Literal(LiteralValue::Int(i64::MIN)),
            Expr::Literal(LiteralValue::Int(1)),
        ),
        bin(
            BinaryOp::Mul,
            Expr::Literal(LiteralValue::Int(i64::MAX)),
            Expr::Literal(LiteralValue::Int(2)),
        ),
        un(UnaryOp::Neg, Expr::Literal(LiteralValue::Int(i64::MIN))),
        un(UnaryOp::Abs, Expr::Literal(LiteralValue::Int(i64::MIN))),
    ];
    for expr in &cases {
        assert_eq!(
            evaluate_expr(expr, EntityId(1), &ctx),
            EvalVal::Err(EvalError::IntOverflow)
        );
    }
}

#[test]
fn affine_temperature_sub_and_delta_arithmetic() {
    let ctx = base_ctx();
    // 20 °C - 10 °C == 10 K_delta.
    let diff = bin(
        BinaryOp::Sub,
        lit_qty(rat(20), UnitOfMeasure::Celsius),
        lit_qty(rat(10), UnitOfMeasure::Celsius),
    );
    assert_eq!(
        evaluate_expr(&diff, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(10), UnitOfMeasure::KelvinDelta))
    );

    // 20 °C + 5 K_delta == 25 °C (сравнение в Кельвинах).
    let plus_delta = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Add,
            lit_qty(rat(20), UnitOfMeasure::Celsius),
            lit_qty(rat(5), UnitOfMeasure::KelvinDelta),
        ),
        lit_qty(rat(25), UnitOfMeasure::Celsius),
    );
    assert_eq!(
        evaluate_expr(&plus_delta, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // 5 K_delta + 20 °C == 25 °C и 20 °C - 5 Δ°C == 15 °C.
    let comm_delta = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Add,
            lit_qty(rat(5), UnitOfMeasure::KelvinDelta),
            lit_qty(rat(20), UnitOfMeasure::Celsius),
        ),
        lit_qty(rat(25), UnitOfMeasure::Celsius),
    );
    let sub_delta = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Sub,
            lit_qty(rat(20), UnitOfMeasure::Celsius),
            lit_qty(rat(5), UnitOfMeasure::CelsiusDelta),
        ),
        lit_qty(rat(15), UnitOfMeasure::Celsius),
    );
    assert_eq!(
        evaluate_expr(&comm_delta, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&sub_delta, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
fn affine_temperature_forbidden_operations() {
    let ctx = base_ctx();
    let cases = [
        bin(
            BinaryOp::Add,
            lit_qty(rat(20), UnitOfMeasure::Celsius),
            lit_qty(rat(10), UnitOfMeasure::Celsius),
        ),
        bin(
            BinaryOp::Sub,
            lit_qty(rat(5), UnitOfMeasure::KelvinDelta),
            lit_qty(rat(20), UnitOfMeasure::Celsius),
        ),
        bin(
            BinaryOp::Mul,
            lit_qty(rat(20), UnitOfMeasure::Celsius),
            Expr::Literal(LiteralValue::Int(2)),
        ),
        bin(
            BinaryOp::Div,
            lit_qty(rat(20), UnitOfMeasure::Celsius),
            Expr::Literal(LiteralValue::Int(2)),
        ),
        un(UnaryOp::Neg, lit_qty(rat(20), UnitOfMeasure::Celsius)),
        un(UnaryOp::Abs, lit_qty(rat(20), UnitOfMeasure::Celsius)),
    ];
    for expr in &cases {
        assert!(matches!(
            evaluate_expr(expr, EntityId(1), &ctx),
            EvalVal::Err(EvalError::InvalidTemperatureOp(_))
        ));
    }
}

#[test]
fn round_all_modes_and_celsius_unit() {
    let ctx = base_ctx();
    let round_rat = |v: ExactRational, mode: RoundMode| {
        evaluate_expr(
            &Expr::Round {
                expr: Box::new(Expr::Literal(LiteralValue::Rational(v))),
                step: rat(1),
                unit: None,
                mode,
            },
            EntityId(1),
            &ctx,
        )
    };
    // При целом шаге `step = 1` и `unit: None` округление `Rational` возвращает `RuntimeValue::Int`
    // (согласовано с `validate_round_type -> ScalarInt`), а при дробном `step = 1/2` — `RuntimeValue::Rational`.
    assert_eq!(
        round_rat(frac(-7, 2), RoundMode::Floor),
        EvalVal::Ok(RuntimeValue::Int(-4))
    );
    assert_eq!(
        round_rat(frac(-7, 2), RoundMode::Ceil),
        EvalVal::Ok(RuntimeValue::Int(-3))
    );
    assert_eq!(
        round_rat(frac(3, 2), RoundMode::HalfUp),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
    assert_eq!(
        round_rat(frac(5, 2), RoundMode::HalfEven),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
    let round_half = evaluate_expr(
        &Expr::Round {
            expr: Box::new(Expr::Literal(LiteralValue::Rational(frac(5, 4)))),
            step: frac(1, 2),
            unit: None,
            mode: RoundMode::HalfUp,
        },
        EntityId(1),
        &ctx,
    );
    assert_eq!(round_half, EvalVal::Ok(RuntimeValue::Rational(frac(3, 2))));

    // 293.65 K = 20.5 °C -> HalfUp с шагом 1 °C == 21 °C.
    let temp_round = Expr::Round {
        expr: Box::new(lit_qty(frac(29_365, 100), UnitOfMeasure::Kelvin)),
        step: rat(1),
        unit: Some(UnitOfMeasure::Celsius),
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&temp_round, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(21), UnitOfMeasure::Celsius))
    );
}

#[test]
fn round_fail_closed_temperature_without_unit_and_bad_step() {
    let ctx = base_ctx();
    let no_unit = Expr::Round {
        expr: Box::new(lit_qty(rat(20), UnitOfMeasure::Celsius)),
        step: rat(1),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&no_unit, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TemperatureRoundRequiresUnit)
    );

    let kelvin_unit = Expr::Round {
        expr: Box::new(lit_qty(rat(20), UnitOfMeasure::Celsius)),
        step: rat(1),
        unit: Some(UnitOfMeasure::Kelvin),
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&kelvin_unit, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TemperatureRoundRequiresUnit)
    );

    let zero_step = Expr::Round {
        expr: Box::new(Expr::SelfProp(PropId(999))), // даже на Missing шаг 0 — Fail-Closed!
        step: rat(0),
        unit: None,
        mode: RoundMode::Floor,
    };
    assert_eq!(
        evaluate_expr(&zero_step, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Math(MathError::NonPositiveRoundStep))
    );
}

#[test]
fn unary_not_neg_abs_and_no_raw_string_dump_in_error() {
    let ctx = base_ctx();
    assert_eq!(
        evaluate_expr(
            &un(UnaryOp::Not, Expr::Literal(LiteralValue::Bool(true))),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    assert_eq!(
        evaluate_expr(
            &un(UnaryOp::Abs, lit_qty(rat(-500), UnitOfMeasure::Millimeter)),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::quantity(rat(500), UnitOfMeasure::Millimeter))
    );

    // Секретная пользовательская строка НЕ должна попадать в `TypeMismatch.details`!
    let secret = "PRIVATE_SECRET_VALUE_999";
    let bad = un(
        UnaryOp::Neg,
        Expr::Literal(LiteralValue::String(secret.to_owned())),
    );
    match evaluate_expr(&bad, EntityId(1), &ctx) {
        EvalVal::Err(EvalError::TypeMismatch { op: "neg", details }) => {
            assert!(!details.contains(secret));
            assert_eq!(details, "String");
        }
        other => panic!("ожидался безопасный TypeMismatch, получено {other:?}"),
    }
}

#[test]
fn cmp_strict_enum_vs_string_and_ordered_types() {
    let ctx = base_ctx();
    assert_eq!(
        evaluate_expr(
            &bin(
                BinaryOp::Eq,
                Expr::Literal(LiteralValue::Enum("I".into())),
                Expr::Literal(LiteralValue::Enum("I".into())),
            ),
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(
            &bin(
                BinaryOp::Neq,
                Expr::Literal(LiteralValue::String("A".into())),
                Expr::Literal(LiteralValue::String("B".into())),
            ),
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(
            &bin(
                BinaryOp::Lt,
                Expr::Literal(LiteralValue::Date(date(2024, 1, 1))),
                Expr::Literal(LiteralValue::Date(date(2025, 1, 1))),
            ),
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // Строгое разделение `Enum` vs `String` при `Eq` (и без утечки сырого текста).
    let mix = bin(
        BinaryOp::Eq,
        Expr::Literal(LiteralValue::Enum("SECRET_ENUM".into())),
        Expr::Literal(LiteralValue::String("SECRET_STR".into())),
    );
    match evaluate_expr(&mix, EntityId(1), &ctx) {
        EvalVal::Err(EvalError::TypeMismatch { details, .. }) => {
            assert!(!details.contains("SECRET_"));
            assert_eq!(details, "Enum и String");
        }
        other => panic!("ожидался TypeMismatch для Enum vs String, получено {other:?}"),
    }
}

#[test]
fn meets_fire_rating_componentwise_and_type_error() {
    let ctx = base_ctx();
    let ok = bin(
        BinaryOp::MeetsFireRating,
        Expr::Literal(LiteralValue::FireRating(rei(
            Some(120),
            Some(120),
            Some(120),
        ))),
        Expr::Literal(LiteralValue::FireRating(rei(Some(90), Some(60), None))),
    );
    let fail = bin(
        BinaryOp::MeetsFireRating,
        Expr::Literal(LiteralValue::FireRating(rei(Some(120), Some(120), None))),
        Expr::Literal(LiteralValue::FireRating(rei(Some(60), Some(60), Some(60)))),
    );
    let bad = bin(
        BinaryOp::MeetsFireRating,
        Expr::Literal(LiteralValue::Int(120)),
        Expr::Literal(LiteralValue::FireRating(rei(Some(90), None, None))),
    );
    assert_eq!(
        evaluate_expr(&ok, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&fail, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    assert!(matches!(
        evaluate_expr(&bad, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch {
            op: "meets_fire_rating",
            ..
        })
    ));
}

#[test]
fn fail_closed_corrupted_literal_and_runtime_quantity_unit() {
    let mut ctx = base_ctx();
    // Программно собранный битый `Expr::Literal` с несовместимой парой `(Length, Second)`.
    let bad_lit = Expr::Literal(LiteralValue::Quantity {
        value: rat(5),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Second,
    });
    assert_eq!(
        evaluate_expr(&bad_lit, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );

    // Программно собранный битый `LiteralValue::Enum("")` отклоняется через `lit.validate()`.
    assert!(matches!(
        evaluate_expr(
            &Expr::Literal(LiteralValue::Enum(String::new())),
            EntityId(1),
            &ctx
        ),
        EvalVal::Err(EvalError::External(_))
    ));

    // Повреждённый `RuntimeValue::Quantity` в `SelfProp` -> Fail-Closed в `Unary`/`Add`/`Cmp`/`Round`.
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(ClassId(1)).with_prop(
            PropId(10),
            RuntimeValue::Quantity {
                value: rat(10),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::Second,
            },
        ),
    );
    let p = Expr::SelfProp(PropId(10));
    assert!(matches!(
        evaluate_expr(&un(UnaryOp::Neg, p.clone()), EntityId(2), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities { .. }))
    ));
    assert!(matches!(
        evaluate_expr(
            &bin(
                BinaryOp::Add,
                p.clone(),
                lit_qty(rat(1), UnitOfMeasure::SquareMeter)
            ),
            EntityId(2),
            &ctx
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities { .. }))
    ));
    assert!(matches!(
        evaluate_expr(
            &bin(BinaryOp::Ge, p, lit_qty(rat(1), UnitOfMeasure::SquareMeter)),
            EntityId(2),
            &ctx
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities { .. }))
    ));
}

#[test]
fn rational_bit_limit_exceeded_in_expr_multiplication_chain() {
    let mut ctx = base_ctx();
    let near = near_limit_rational();
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(ClassId(1)).with_prop(PropId(1), RuntimeValue::Rational(near.clone())),
    );
    // `near * near` превышает `MAX_MODIFIER_RATIONAL_BITS` -> Fail-Closed!
    let sq = bin(
        BinaryOp::Mul,
        Expr::SelfProp(PropId(1)),
        Expr::SelfProp(PropId(1)),
    );
    assert_eq!(
        evaluate_expr(&sq, EntityId(1), &ctx),
        EvalVal::Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    );

    // Уже раздутый литерал отклоняется на входе в `Expr::Literal`.
    let huge = &near * &near;
    assert_eq!(
        evaluate_expr(
            &Expr::Literal(LiteralValue::Rational(huge)),
            EntityId(1),
            &ctx
        ),
        EvalVal::Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    );
}

// ============================================================================
// Группа B: Ленивый If, InRange, InSet, Project/Site, RelatedProp, SpatialCall
// ============================================================================

#[test]
fn lazy_if_does_not_evaluate_untaken_branch() {
    let ctx = base_ctx();
    let boom = bin(
        BinaryOp::Div,
        Expr::Literal(LiteralValue::Int(1)),
        Expr::Literal(LiteralValue::Int(0)),
    );
    let if_true = Expr::If {
        cond: Box::new(Expr::Literal(LiteralValue::Bool(true))),
        then_branch: Box::new(Expr::Literal(LiteralValue::Int(42))),
        else_branch: Box::new(boom.clone()),
    };
    let if_false = Expr::If {
        cond: Box::new(Expr::Literal(LiteralValue::Bool(false))),
        then_branch: Box::new(boom),
        else_branch: Box::new(Expr::Literal(LiteralValue::Int(7))),
    };
    let if_miss = Expr::If {
        cond: Box::new(Expr::SelfProp(PropId(777))),
        then_branch: Box::new(Expr::Literal(LiteralValue::Int(1))),
        else_branch: Box::new(Expr::Literal(LiteralValue::Int(2))),
    };
    assert_eq!(
        evaluate_expr(&if_true, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(42))
    );
    assert_eq!(
        evaluate_expr(&if_false, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(7))
    );
    assert_eq!(evaluate_expr(&if_miss, EntityId(1), &ctx), EvalVal::Missing);
}

#[test]
fn in_range_inclusive_exclusive_units_and_k3_missing() {
    let ctx = base_ctx();
    let mk = |v: Expr, lo: Expr, hi: Expr, i0: bool, i1: bool| Expr::InRange {
        expr: Box::new(v),
        min: Box::new(lo),
        max: Box::new(hi),
        inclusive_min: i0,
        inclusive_max: i1,
    };
    assert_eq!(
        evaluate_expr(
            &mk(
                lit_qty(rat(1_000), UnitOfMeasure::Millimeter),
                lit_qty(rat(1), UnitOfMeasure::Meter),
                lit_qty(rat(2), UnitOfMeasure::Meter),
                true,
                false,
            ),
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(
            &mk(
                lit_qty(rat(1_000), UnitOfMeasure::Millimeter),
                lit_qty(rat(1), UnitOfMeasure::Meter),
                lit_qty(rat(2), UnitOfMeasure::Meter),
                false,
                true,
            ),
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    // В `K_3`: `5 >= 10` (false) && `5 <= Missing` (Missing) == false!
    assert_eq!(
        evaluate_expr(
            &mk(
                Expr::Literal(LiteralValue::Int(5)),
                Expr::Literal(LiteralValue::Int(10)),
                Expr::SelfProp(PropId(555)),
                true,
                true,
            ),
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
}

#[test]
fn in_set_k3_err_dominance_and_budget() {
    let ctx = base_ctx();
    let ok_set = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Int(2))),
        values: vec![LiteralValue::Int(1), LiteralValue::Int(2)],
    };
    assert_eq!(
        evaluate_expr(&ok_set, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // `Missing` в непустом множестве -> `Missing`, в пустом -> `false`.
    let miss_nonempty = Expr::InSet {
        expr: Box::new(Expr::SelfProp(PropId(404))),
        values: vec![LiteralValue::Int(1)],
    };
    let miss_empty = Expr::InSet {
        expr: Box::new(Expr::SelfProp(PropId(404))),
        values: vec![],
    };
    assert_eq!(
        evaluate_expr(&miss_nonempty, EntityId(1), &ctx),
        EvalVal::Missing
    );
    assert_eq!(
        evaluate_expr(&miss_empty, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // `true || Err == Err`: совпадение на 1-м элементе НЕ проглатывает `Err` на 2-м!
    let match_then_err = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Int(1))),
        values: vec![LiteralValue::Int(1), LiteralValue::String("bad".into())],
    };
    assert!(matches!(
        evaluate_expr(&match_then_err, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));

    // Каждый элемент множества списывает 1 шаг из `EvalBudget`.
    let big_set = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Int(0))),
        values: vec![LiteralValue::Int(1); 320],
    };
    let mut tight = EvalBudget::new(3);
    assert_eq!(
        evaluate_expr_with_budget(&big_set, EntityId(1), &HashMap::new(), &ctx, 1, &mut tight),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 3 })
    );
}

#[test]
fn project_field_all_10_variants() {
    let ctx = base_ctx();
    let expected = [
        (
            ProjectContextField::Jurisdiction,
            RuntimeValue::Enum("BY".into()),
        ),
        (
            ProjectContextField::ClimateRegion,
            RuntimeValue::String("IIБ".into()),
        ),
        (
            ProjectContextField::ClimateParamClass,
            RuntimeValue::Enum("CLASS_B".into()),
        ),
        (
            ProjectContextField::LatitudeDeg,
            RuntimeValue::quantity(frac(539, 10), UnitOfMeasure::Degree),
        ),
        (
            ProjectContextField::WindRegion,
            RuntimeValue::String("II".into()),
        ),
        (
            ProjectContextField::SnowRegion,
            RuntimeValue::String("III".into()),
        ),
        (ProjectContextField::SeismicIntensity, RuntimeValue::Int(5)),
        (
            ProjectContextField::DesignStage,
            RuntimeValue::String("С".into()),
        ),
        (
            ProjectContextField::LifecycleScope,
            RuntimeValue::Enum("NEW_BUILD".into()),
        ),
        (
            ProjectContextField::RegulatoryBaselineDate,
            RuntimeValue::Date(date(2025, 1, 1)),
        ),
    ];
    for (field, exp) in expected {
        assert_eq!(
            evaluate_expr(&Expr::ProjectField(field), EntityId(1), &ctx),
            EvalVal::Ok(exp)
        );
    }

    // Проверка альтернативных вариантов `Ru`/`Eaeu`, `ClassA`, `Reconstruction`/`Overhaul`.
    let mut p_ru = sample_project(Jurisdiction::Ru);
    p_ru.climate_param_class = ClimateParameterClass::ClassA;
    p_ru.lifecycle_scope = LifecycleScope::Reconstruction;
    let ctx_ru = MapEvalContext::new(p_ru, empty_site());
    assert_eq!(
        evaluate_expr(
            &Expr::ProjectField(ProjectContextField::Jurisdiction),
            EntityId(1),
            &ctx_ru
        ),
        EvalVal::Ok(RuntimeValue::Enum("RU".into()))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::ProjectField(ProjectContextField::ClimateParamClass),
            EntityId(1),
            &ctx_ru
        ),
        EvalVal::Ok(RuntimeValue::Enum("CLASS_A".into()))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::ProjectField(ProjectContextField::LifecycleScope),
            EntityId(1),
            &ctx_ru
        ),
        EvalVal::Ok(RuntimeValue::Enum("RECONSTRUCTION".into()))
    );
}

#[test]
fn site_field_all_5_variants_and_empty_neighbors() {
    let ctx_empty = base_ctx();
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::SiteId),
            EntityId(1),
            &ctx_empty
        ),
        EvalVal::Ok(RuntimeValue::String("site-01".into()))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::MinNeighborDistanceM),
            EntityId(1),
            &ctx_empty
        ),
        EvalVal::Missing
    );
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::NeighborCount),
            EntityId(1),
            &ctx_empty
        ),
        EvalVal::Ok(RuntimeValue::Int(0))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::HasFireLanes),
            EntityId(1),
            &ctx_empty
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::HasShadingBuildings),
            EntityId(1),
            &ctx_empty
        ),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // С соседями выбирается минимальная дистанция (8.5 м из {15 м, 8.5 м}).
    let mut site = empty_site();
    site.has_shading_buildings = true;
    site.neighbors = vec![
        NeighborBuildingInfo {
            building_id: "b1".into(),
            fire_resistance_degree: "II".into(),
            fire_hazard_class: "С0".into(),
            height_m: rat(24),
            distance_m: rat(15),
        },
        NeighborBuildingInfo {
            building_id: "b2".into(),
            fire_resistance_degree: "I".into(),
            fire_hazard_class: "С0".into(),
            height_m: rat(30),
            distance_m: frac(17, 2),
        },
    ];
    let ctx = MapEvalContext::new(sample_project(Jurisdiction::Ru), site);
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::MinNeighborDistanceM),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::quantity(frac(17, 2), UnitOfMeasure::Meter))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::NeighborCount),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::HasShadingBuildings),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
fn related_prop_zero_one_and_two_entities() {
    let mut ctx = base_ctx();
    let rel = RelationId(7);
    let prop = PropId(11);
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(ClassId(1)).with_prop(prop, RuntimeValue::Int(300)),
    );
    ctx.insert_entity(
        EntityId(11),
        EntityRecord::new(ClassId(1)).with_prop(prop, RuntimeValue::Int(400)),
    );
    ctx.insert_entity(EntityId(2), EntityRecord::new(ClassId(1)));
    ctx.insert_entity(
        EntityId(3),
        EntityRecord::new(ClassId(1)).with_relation(rel, vec![EntityId(10)]),
    );
    ctx.insert_entity(
        EntityId(4),
        EntityRecord::new(ClassId(1)).with_relation(rel, vec![EntityId(10), EntityId(11)]),
    );
    let expr = Expr::RelatedProp {
        relation: rel,
        prop,
    };
    assert_eq!(evaluate_expr(&expr, EntityId(2), &ctx), EvalVal::Missing);
    assert_eq!(
        evaluate_expr(&expr, EntityId(3), &ctx),
        EvalVal::Ok(RuntimeValue::Int(300))
    );
    assert_eq!(
        evaluate_expr(&expr, EntityId(4), &ctx),
        EvalVal::Err(EvalError::AmbiguousRelatedEntity {
            relation: rel,
            count: 2
        })
    );
}

#[test]
fn self_class_is_class_has_role_with_ontology_closure() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
    let brick = graph
        .add_class(
            "brick_wall_t",
            "Кирпичная стена",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .expect("brick");
    let base_role = graph
        .root_role_id(UpperRoleKind::FireBarrier)
        .expect("FireBarrier");
    let sub_role = graph
        .add_role(
            "fire_wall_type1",
            "Противопожарная стена 1-го типа",
            vec![base_role],
            OntologyScope::for_class(wall),
        )
        .expect("sub_role");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");

    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::By), empty_site()).with_closure(closure);
    ctx.insert_entity(EntityId(1), EntityRecord::new(brick).with_role(sub_role));

    assert_eq!(
        evaluate_expr(&Expr::SelfClass, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Class(brick))
    );
    assert_eq!(
        evaluate_expr(&Expr::IsClass(wall), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&Expr::HasRole(base_role), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
fn unbound_variable_and_max_expr_depth() {
    let ctx = base_ctx();
    assert_eq!(
        evaluate_expr(
            &Expr::VarProp {
                var: "ghost".into(),
                prop: PropId(1)
            },
            EntityId(1),
            &ctx,
        ),
        EvalVal::Err(EvalError::UnboundVariable("ghost".into()))
    );

    let mut deep = Expr::Literal(LiteralValue::Bool(true));
    for _ in 0..MAX_EXPR_DEPTH {
        deep = un(UnaryOp::Not, deep);
    }
    assert_eq!(
        evaluate_expr(&deep, EntityId(1), &ctx),
        EvalVal::Err(EvalError::MaxDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    );
}

#[test]
fn spatial_call_oracle_ok_missing_err_and_param_priority() {
    let mut ctx = base_ctx();
    let call = Expr::SpatialCall {
        predicate: SpatialPredicateKind::EgressExitDispersal,
        locality: SpatialLocality::SameStorey,
        target_scope: None,
        params: vec![],
    };
    // Нет записи в оракуле -> Fail-Closed `Err(External)`.
    assert!(matches!(
        evaluate_expr(&call, EntityId(1), &ctx),
        EvalVal::Err(EvalError::External(_))
    ));

    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Ok(RuntimeValue::quantity(rat(18), UnitOfMeasure::Meter)),
    );
    assert_eq!(
        evaluate_expr(&call, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(18), UnitOfMeasure::Meter))
    );

    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Missing,
    );
    assert_eq!(evaluate_expr(&call, EntityId(1), &ctx), EvalVal::Missing);

    // В параметрах `SpatialCall` `Err` доминирует над `Missing`.
    let call_err_param = Expr::SpatialCall {
        predicate: SpatialPredicateKind::ClearDistance,
        locality: SpatialLocality::LocalTile { halo_mm: 500 },
        target_scope: None,
        params: vec![
            ("a".into(), Expr::SelfProp(PropId(404))),
            (
                "b".into(),
                bin(
                    BinaryOp::Div,
                    Expr::Literal(LiteralValue::Int(1)),
                    Expr::Literal(LiteralValue::Int(0)),
                ),
            ),
        ],
    };
    assert_eq!(
        evaluate_expr(&call_err_param, EntityId(1), &ctx),
        EvalVal::Err(EvalError::DivisionByZero)
    );
}

#[test]
fn table_lookup_scalar_vs_non_scalar_and_unknown() {
    let mut ctx = base_ctx();
    let tbl = SmartTable {
        id: "t_lookup".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "k".into(),
            domain: TableDomain::IntRange { min: 1, max: 3 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
                cell: CellValue::Value(LiteralValue::Int(100)),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(2))],
                cell: CellValue::Prohibited,
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    ctx.insert_table(tbl);

    assert_eq!(
        evaluate_expr(
            &Expr::TableLookup {
                table_id: "t_lookup".into(),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
            },
            EntityId(1),
            &ctx,
        ),
        EvalVal::Ok(RuntimeValue::Int(100))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::TableLookup {
                table_id: "t_lookup".into(),
                args: vec![Expr::Literal(LiteralValue::Int(2))],
            },
            EntityId(1),
            &ctx,
        ),
        EvalVal::Err(EvalError::NonScalarTableLookup("t_lookup".into()))
    );
    assert_eq!(
        evaluate_expr(
            &Expr::TableLookup {
                table_id: "missing_tbl".into(),
                args: vec![],
            },
            EntityId(1),
            &ctx,
        ),
        EvalVal::Err(EvalError::UnknownTable("missing_tbl".into()))
    );
}

// ============================================================================
// Группа C: Expr::Aggregate, group_by и защита от CPU DoS через EvalBudget
// ============================================================================

#[test]
fn aggregate_all_any_empty_and_k3_filter_missing() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let storey = EntityId(100);
    let room_cls = ClassId(2);
    let p_flag = PropId(1);
    let p_ok = PropId(2);
    ctx.insert_entity(storey, EntityRecord::new(ClassId(1)));
    let mk_room = |flag: EvalVal<RuntimeValue>, ok: bool| {
        let mut r = EntityRecord::new(room_cls)
            .with_prop_val(p_flag, flag)
            .with_prop(p_ok, RuntimeValue::Bool(ok));
        r.storey = Some(storey);
        r
    };
    ctx.insert_entity(EntityId(1), mk_room(EvalVal::Missing, true));
    ctx.insert_entity(
        EntityId(2),
        mk_room(EvalVal::Ok(RuntimeValue::Bool(true)), false),
    );

    // `All`: сущность 1 имеет `filter == Missing`, сущность 2 имеет `body == false` -> `Missing && false == false`!
    let all_expr = Expr::Aggregate {
        op: AggregateOp::All,
        var: "r".into(),
        target_scope: OntologyScope::for_class(room_cls),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop: p_flag,
        })),
        body: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop: p_ok,
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&all_expr, storey, &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // `Any`: сущность 2 теперь `true` -> `Missing || true == true`!
    ctx.insert_entity(
        EntityId(2),
        mk_room(EvalVal::Ok(RuntimeValue::Bool(true)), true),
    );
    let any_expr = Expr::Aggregate {
        op: AggregateOp::Any,
        var: "r".into(),
        target_scope: OntologyScope::for_class(room_cls),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop: p_flag,
        })),
        body: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop: p_ok,
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&any_expr, storey, &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // Пустая выборка: `All == true`, `Any == false`.
    let empty_all = Expr::Aggregate {
        op: AggregateOp::All,
        var: "x".into(),
        target_scope: OntologyScope::for_class(ClassId(99)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Bool(false)))),
        result_unit: None,
    };
    let empty_any = Expr::Aggregate {
        op: AggregateOp::Any,
        var: "x".into(),
        target_scope: OntologyScope::for_class(ClassId(99)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&empty_all, storey, &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&empty_any, storey, &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
}

#[test]
fn aggregate_count_sum_min_max_and_empty_result_unit() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(3);
    let p_len = PropId(1);
    let p_temp = PropId(2);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls)
            .with_prop(
                p_len,
                RuntimeValue::quantity(rat(500), UnitOfMeasure::Millimeter),
            )
            .with_prop(
                p_temp,
                RuntimeValue::quantity(rat(20), UnitOfMeasure::Celsius),
            ),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(cls)
            .with_prop(
                p_len,
                RuntimeValue::quantity(frac(3, 2), UnitOfMeasure::Meter),
            )
            .with_prop(
                p_temp,
                RuntimeValue::quantity(rat(22), UnitOfMeasure::Celsius),
            ),
    );

    let agg = |op: AggregateOp, scope_cls: ClassId, prop: PropId, unit: Option<UnitOfMeasure>| {
        Expr::Aggregate {
            op,
            var: "e".into(),
            target_scope: OntologyScope::for_class(scope_cls),
            via_relation: None,
            agg_scope: AggregationScope::PerFederation,
            group_by: None,
            filter: None,
            body: (op != AggregateOp::Count).then(|| {
                Box::new(Expr::VarProp {
                    var: "e".into(),
                    prop,
                })
            }),
            result_unit: unit,
        }
    };

    assert_eq!(
        evaluate_expr(
            &agg(AggregateOp::Count, cls, p_len, None),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
    assert_eq!(
        evaluate_expr(
            &agg(AggregateOp::Sum, cls, p_len, Some(UnitOfMeasure::Meter)),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::quantity(rat(2), UnitOfMeasure::Meter))
    );
    // Пустая выборка `Sum` с `result_unit` сохраняет единицу СИ (`0 m²`), а `Min`/`Max` -> `Missing`!
    assert_eq!(
        evaluate_expr(
            &agg(
                AggregateOp::Sum,
                ClassId(99),
                p_len,
                Some(UnitOfMeasure::SquareMeter)
            ),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::quantity(rat(0), UnitOfMeasure::SquareMeter))
    );
    assert_eq!(
        evaluate_expr(&agg(AggregateOp::Min, cls, p_len, None), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(500), UnitOfMeasure::Millimeter))
    );
    assert_eq!(
        evaluate_expr(&agg(AggregateOp::Max, cls, p_len, None), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(frac(3, 2), UnitOfMeasure::Meter))
    );
    assert_eq!(
        evaluate_expr(
            &agg(AggregateOp::Min, ClassId(99), p_len, None),
            EntityId(1),
            &ctx
        ),
        EvalVal::Missing
    );
    // Суммирование абсолютных температур запрещено (аффинная шкала).
    assert_eq!(
        evaluate_expr(&agg(AggregateOp::Sum, cls, p_temp, None), EntityId(1), &ctx),
        EvalVal::Err(EvalError::InvalidTemperatureOp("sum"))
    );
}

#[test]
fn aggregate_group_by_canonical_units_mm_and_m_same_group() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(4);
    let p_elev = PropId(1);
    let p_has_exit = PropId(2);
    // 1000 мм и 1 м — одна и та же группа `1 m`: хотя бы один элемент имеет выход (`true`)!
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls)
            .with_prop(
                p_elev,
                RuntimeValue::quantity(rat(1_000), UnitOfMeasure::Millimeter),
            )
            .with_prop(p_has_exit, RuntimeValue::Bool(false)),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(cls)
            .with_prop(p_elev, RuntimeValue::quantity(rat(1), UnitOfMeasure::Meter))
            .with_prop(p_has_exit, RuntimeValue::Bool(true)),
    );
    // Вторая группа `4 m` также имеет выход.
    ctx.insert_entity(
        EntityId(3),
        EntityRecord::new(cls)
            .with_prop(p_elev, RuntimeValue::quantity(rat(4), UnitOfMeasure::Meter))
            .with_prop(p_has_exit, RuntimeValue::Bool(true)),
    );

    let grouped = Expr::Aggregate {
        op: AggregateOp::Any,
        var: "r".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_elev),
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop: p_has_exit,
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&grouped, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // Если во второй группе выхода нет -> `false`.
    ctx.insert_entity(
        EntityId(3),
        EntityRecord::new(cls)
            .with_prop(p_elev, RuntimeValue::quantity(rat(4), UnitOfMeasure::Meter))
            .with_prop(p_has_exit, RuntimeValue::Bool(false)),
    );
    assert_eq!(
        evaluate_expr(&grouped, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // `group_by` на `Sum` -> `InvalidGroupByAggregate`.
    let bad_gb = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "r".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_elev),
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Int(1)))),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&bad_gb, EntityId(1), &ctx),
        EvalVal::Err(EvalError::InvalidGroupByAggregate)
    );
}

#[test]
fn aggregate_all_container_scopes_in_map_context() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(5);
    let mut r1 = EntityRecord::new(cls);
    r1.space = Some(EntityId(10));
    r1.storey = Some(EntityId(20));
    r1.fire_compartment = Some(EntityId(30));
    r1.section = Some(EntityId(40));
    let mut r2 = EntityRecord::new(cls);
    r2.space = Some(EntityId(11));
    r2.storey = Some(EntityId(20));
    r2.fire_compartment = Some(EntityId(30));
    r2.section = Some(EntityId(41));
    ctx.insert_entity(EntityId(1), r1);
    ctx.insert_entity(EntityId(2), r2);

    let cnt_in = |scope: AggregationScope| {
        evaluate_expr(
            &Expr::Aggregate {
                op: AggregateOp::Count,
                var: "x".into(),
                target_scope: OntologyScope::for_class(cls),
                via_relation: None,
                agg_scope: scope,
                group_by: None,
                filter: None,
                body: None,
                result_unit: None,
            },
            EntityId(1),
            &ctx,
        )
    };
    assert_eq!(
        cnt_in(AggregationScope::PerSpace),
        EvalVal::Ok(RuntimeValue::Int(1))
    );
    assert_eq!(
        cnt_in(AggregationScope::PerStorey),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
    assert_eq!(
        cnt_in(AggregationScope::PerFireCompartment),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
    assert_eq!(
        cnt_in(AggregationScope::PerSection),
        EvalVal::Ok(RuntimeValue::Int(1))
    );
    assert_eq!(
        cnt_in(AggregationScope::PerFederation),
        EvalVal::Ok(RuntimeValue::Int(2))
    );
}

#[test]
fn nested_aggregate_and_group_by_exhaust_eval_budget_cpu_dos() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(6);
    for i in 1..=25u32 {
        ctx.insert_entity(
            EntityId(i),
            EntityRecord::new(cls).with_prop(PropId(1), RuntimeValue::Int(i64::from(i))),
        );
    }
    let inner = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "b".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    let outer = Expr::Aggregate {
        op: AggregateOp::All,
        var: "a".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(bin(
            BinaryOp::Ge,
            inner,
            Expr::Literal(LiteralValue::Int(0)),
        ))),
        result_unit: None,
    };
    let mut budget = EvalBudget::new(60);
    assert_eq!(
        evaluate_expr_with_budget(&outer, EntityId(1), &HashMap::new(), &ctx, 1, &mut budget),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 60 })
    );

    // `group_by` также списывает `EvalBudget` на каждую сущность при группировке.
    let gb_expr = Expr::Aggregate {
        op: AggregateOp::All,
        var: "a".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(PropId(1)),
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
        result_unit: None,
    };
    let mut gb_budget = EvalBudget::new(10);
    assert_eq!(
        evaluate_expr_with_budget(
            &gb_expr,
            EntityId(1),
            &HashMap::new(),
            &ctx,
            1,
            &mut gb_budget
        ),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 10 })
    );
}

// ============================================================================
// Группа D: evaluate_rule — 6 статусов, модальности, обоснования, TableCheck, CrossRef
// ============================================================================

#[test]
fn evaluate_rule_all_six_compliance_statuses() {
    let ctx = base_ctx();
    let r_ok = make_rule(
        "ok",
        "1.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_fail = make_rule(
        "fail",
        "1.2",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_na = make_rule(
        "na",
        "1.3",
        DeonticModality::Must,
        ClassId(99),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_miss = make_rule(
        "miss",
        "1.4",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::SelfProp(PropId(404)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_manual = make_rule(
        "manual",
        "1.5",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::ManualCheck {
            instruction_ru: "Проверить сертификат".into(),
            required_evidence: vec!["Сертификат".into()],
        },
    );
    let r_err = make_rule(
        "err",
        "1.6",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: bin(
                BinaryOp::Eq,
                bin(
                    BinaryOp::Div,
                    Expr::Literal(LiteralValue::Int(1)),
                    Expr::Literal(LiteralValue::Int(0)),
                ),
                Expr::Literal(LiteralValue::Int(0)),
            ),
            alternatives: AlternativeCompliance::default(),
        },
    );

    assert_eq!(
        evaluate_rule(&r_ok, EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&r_fail, EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(&r_na, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    assert_eq!(
        evaluate_rule(&r_miss, EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
    assert_eq!(
        evaluate_rule(&r_manual, EntityId(1), &ctx).status,
        ComplianceStatus::HumanRequired
    );
    assert_eq!(
        evaluate_rule(&r_err, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_modalities_context_and_exclude_when() {
    let ctx = base_ctx();
    // `MustNot` инвертирует целевой предикат.
    let must_not_true = make_rule(
        "mn1",
        "2.1",
        DeonticModality::MustNot,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let must_not_false = make_rule(
        "mn2",
        "2.2",
        DeonticModality::MustNot,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&must_not_true, EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(&must_not_false, EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );

    // `May`: `true -> Compliant`, `false -> NotApplicable`.
    let may_false = make_rule(
        "may1",
        "2.3",
        DeonticModality::May,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&may_false, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );

    // `exclude_when == true` -> `NotApplicable`, `exclude_when == Missing` -> `InsufficientInformation`.
    let mut exc_rule = make_rule(
        "exc",
        "2.4",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    exc_rule.exclude_when = Some(Expr::Literal(LiteralValue::Bool(true)));
    assert_eq!(
        evaluate_rule(&exc_rule, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    exc_rule.exclude_when = Some(Expr::SelfProp(PropId(404)));
    assert_eq!(
        evaluate_rule(&exc_rule, EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );

    // `DefinitionOrScope` -> всегда `NotApplicable`.
    let mut def_rule = exc_rule;
    def_rule.verifiability = ClauseVerifiability::DefinitionOrScope;
    assert_eq!(
        evaluate_rule(&def_rule, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
}

#[test]
fn evaluate_rule_alternative_compliance_and_waived_by_substantiation() {
    let mut p = sample_project(Jurisdiction::Ru);
    p.regulatory_baseline_date = date(2025, 6, 1);

    // 1. Альтернативная ветка покрывает `false` и `Missing`.
    let mut ctx_alt = MapEvalContext::new(p.clone(), empty_site());
    ctx_alt.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));
    let alt_rule = make_rule(
        "alt",
        "6.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::Ru,
        RuleBody::Assertion {
            target: Expr::SelfProp(PropId(404)), // Missing
            alternatives: AlternativeCompliance {
                branches: vec![Expr::Literal(LiteralValue::Bool(true))],
                allowed_substantiations: vec![],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&alt_rule, EntityId(1), &ctx_alt).status,
        ComplianceStatus::Compliant
    );

    // 2. Обоснование отступления (`SubstantiationRef`): валидная дата vs дата ПОСЛЕ среза vs `None`!
    let rule_sub = make_rule(
        "sub",
        "6.8",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::Ru,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance {
                branches: vec![],
                allowed_substantiations: vec![SubstantiationKind::FireRiskCalculation],
            },
        },
    );

    // Валидное обоснование (`2025-05-01 <= 2025-06-01`) -> `Compliant` + `is_waived()`.
    let mut p_ok = p.clone();
    p_ok.substantiations.push(SubstantiationRef {
        artifact_id: "risk-ok".into(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "6.8".into(),
        issued_on: Some(date(2025, 5, 1)),
    });
    let mut ctx_ok = MapEvalContext::new(p_ok, empty_site());
    ctx_ok.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));
    let v_ok = evaluate_rule(&rule_sub, EntityId(1), &ctx_ok);
    assert_eq!(v_ok.status, ComplianceStatus::Compliant);
    assert!(v_ok.is_waived());

    // Дата после `regulatory_baseline_date` (`2025-07-01 > 2025-06-01`) -> `NonCompliant`!
    let mut p_late = p.clone();
    p_late.substantiations.push(SubstantiationRef {
        artifact_id: "risk-late".into(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "6.8".into(),
        issued_on: Some(date(2025, 7, 1)),
    });
    let mut ctx_late = MapEvalContext::new(p_late, empty_site());
    ctx_late.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));
    let v_late = evaluate_rule(&rule_sub, EntityId(1), &ctx_late);
    assert_eq!(v_late.status, ComplianceStatus::NonCompliant);
    assert!(!v_late.is_waived());

    // `issued_on: None` -> Fail-Closed `NonCompliant`!
    let mut p_none = p;
    p_none.substantiations.push(SubstantiationRef {
        artifact_id: "risk-nodate".into(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "6.8".into(),
        issued_on: None,
    });
    let mut ctx_none = MapEvalContext::new(p_none, empty_site());
    ctx_none.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));
    assert_eq!(
        evaluate_rule(&rule_sub, EntityId(1), &ctx_none).status,
        ComplianceStatus::NonCompliant
    );
}

#[test]
fn evaluate_rule_table_check_range_out_of_domain_nn_prohibited() {
    let mut ctx = base_ctx();
    let tbl = SmartTable {
        id: "t_range".into(),
        source_span: "Тест диапазонов".into(),
        axes: vec![TableAxis {
            name: "mode".into(),
            domain: TableDomain::IntRange { min: 1, max: 3 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::Range {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
                cell: CellValue::Range {
                    min: rat(10),
                    max: rat(20),
                    unit: Some(UnitOfMeasure::Meter),
                },
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(2))],
                cell: CellValue::NotRegulated,
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(3))],
                cell: CellValue::Prohibited,
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    ctx.insert_table(tbl);

    let mk = |mode: i64, val_m: i64, modality: DeonticModality, alt: Vec<Expr>| {
        make_rule(
            "r_tbl",
            "3.1",
            modality,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::TableCheck {
                table_id: "t_range".into(),
                args: vec![Expr::Literal(LiteralValue::Int(mode))],
                target_expr: lit_qty(rat(val_m), UnitOfMeasure::Meter),
                cmp: TableCmpOp::InRange,
                alternatives: AlternativeCompliance {
                    branches: alt,
                    allowed_substantiations: vec![],
                },
            },
        )
    };
    // Range `[10, 20]`: 15 -> Compliant, 25 -> NonCompliant, `MustNot` на 15 -> NonCompliant.
    assert_eq!(
        evaluate_rule(&mk(1, 15, DeonticModality::Must, vec![]), EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&mk(1, 25, DeonticModality::Must, vec![]), EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(
            &mk(1, 15, DeonticModality::MustNot, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::NonCompliant
    );
    // `OutOfDomain` (mode = 9) -> `NotApplicable`, `NotRegulated` (mode = 2) -> `Compliant`.
    assert_eq!(
        evaluate_rule(&mk(9, 15, DeonticModality::Must, vec![]), EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    assert_eq!(
        evaluate_rule(&mk(2, 15, DeonticModality::Must, vec![]), EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    // `Prohibited` (mode = 3) -> `NonCompliant`, но альтернатива может покрыть -> `Compliant`!
    assert_eq!(
        evaluate_rule(&mk(3, 15, DeonticModality::Must, vec![]), EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(
            &mk(
                3,
                15,
                DeonticModality::Must,
                vec![Expr::Literal(LiteralValue::Bool(true))]
            ),
            EntityId(1),
            &ctx,
        )
        .status,
        ComplianceStatus::Compliant
    );
}

#[test]
fn evaluate_rule_cross_ref_all_statuses_must_not_and_cycle_depth() {
    let mut ctx = base_ctx();
    let tbl = SmartTable {
        id: "t_xref".into(),
        source_span: "Тест CrossRef".into(),
        axes: vec![TableAxis {
            name: "ref".into(),
            domain: TableDomain::EnumSet {
                values: vec![
                    "ok".into(),
                    "fail".into(),
                    "miss".into(),
                    "manual".into(),
                    "na".into(),
                    "cyc_a".into(),
                    "cyc_b".into(),
                ],
            },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: ["ok", "fail", "miss", "manual", "na", "cyc_a", "cyc_b"]
            .into_iter()
            .map(|k| TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Enum(k.into()))],
                cell: CellValue::CrossRef(k.into()),
            })
            .collect(),
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    ctx.insert_table(tbl);

    ctx.insert_cross_ref_rule(make_rule(
        "r_ok",
        "ok",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    ));
    ctx.insert_cross_ref_rule(make_rule(
        "r_fail",
        "fail",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    ));
    ctx.insert_cross_ref_rule(make_rule(
        "r_miss",
        "miss",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::SelfProp(PropId(404)),
            alternatives: AlternativeCompliance::default(),
        },
    ));
    ctx.insert_cross_ref_rule(make_rule(
        "r_manual",
        "manual",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::ManualCheck {
            instruction_ru: "Экспертная проверка".into(),
            required_evidence: vec![],
        },
    ));
    ctx.insert_cross_ref_rule(make_rule(
        "r_na",
        "na",
        DeonticModality::Must,
        ClassId(99),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    ));
    // Взаимная рекурсия `cyc_a -> cyc_b -> cyc_a`.
    ctx.insert_cross_ref_rule(make_rule(
        "r_ca",
        "cyc_a",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_xref".into(),
            args: vec![Expr::Literal(LiteralValue::Enum("cyc_b".into()))],
            target_expr: Expr::Literal(LiteralValue::Int(0)),
            cmp: TableCmpOp::Eq,
            alternatives: AlternativeCompliance::default(),
        },
    ));
    ctx.insert_cross_ref_rule(make_rule(
        "r_cb",
        "cyc_b",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_xref".into(),
            args: vec![Expr::Literal(LiteralValue::Enum("cyc_a".into()))],
            target_expr: Expr::Literal(LiteralValue::Int(0)),
            cmp: TableCmpOp::Eq,
            alternatives: AlternativeCompliance::default(),
        },
    ));

    let call = |k: &str, modality: DeonticModality, alts: Vec<Expr>| {
        make_rule(
            "outer",
            "0.1",
            modality,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::TableCheck {
                table_id: "t_xref".into(),
                args: vec![Expr::Literal(LiteralValue::Enum(k.into()))],
                target_expr: Expr::Literal(LiteralValue::Int(0)),
                cmp: TableCmpOp::Eq,
                alternatives: AlternativeCompliance {
                    branches: alts,
                    allowed_substantiations: vec![],
                },
            },
        )
    };

    assert_eq!(
        evaluate_rule(
            &call("ok", DeonticModality::Must, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::Compliant
    );
    // `CrossRef` при `MustNot` НЕ инвертируется (ссылка сама несёт собственный вердикт)!
    assert_eq!(
        evaluate_rule(
            &call("ok", DeonticModality::MustNot, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(
            &call("fail", DeonticModality::Must, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::NonCompliant
    );
    // `NonCompliant` и `InsufficientInformation` из `CrossRef` открывают `alternatives` внешнего правила!
    assert_eq!(
        evaluate_rule(
            &call(
                "fail",
                DeonticModality::Must,
                vec![Expr::Literal(LiteralValue::Bool(true))]
            ),
            EntityId(1),
            &ctx,
        )
        .status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(
            &call(
                "miss",
                DeonticModality::Must,
                vec![Expr::Literal(LiteralValue::Bool(true))]
            ),
            EntityId(1),
            &ctx,
        )
        .status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(
            &call("manual", DeonticModality::Must, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::HumanRequired
    );
    assert_eq!(
        evaluate_rule(
            &call("na", DeonticModality::Must, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::NotApplicable
    );
    // Цикл `cyc_a -> cyc_b -> cyc_a` останавливается по `MAX_CROSS_REF_DEPTH` -> `Indeterminate`!
    assert_eq!(
        evaluate_rule(
            &call("cyc_a", DeonticModality::Must, vec![]),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_with_shared_budget_exhaustion_across_table_lookup() {
    let mut ctx = base_ctx();
    let rec_tbl = SmartTable {
        id: "t_rec".into(),
        source_span: "Рекурсия".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::IntRange { min: 1, max: 1 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Formula(Expr::TableLookup {
                table_id: "t_rec".into(),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
            }),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    ctx.insert_table(rec_tbl);

    let rule = make_rule(
        "r_rec",
        "9.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_rec".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::Literal(LiteralValue::Int(1)),
            cmp: TableCmpOp::Eq,
            alternatives: AlternativeCompliance::default(),
        },
    );
    let mut budget = EvalBudget::new(12);
    assert_eq!(
        evaluate_rule_with_budget(&rule, EntityId(1), &ctx, 0, &mut budget).status,
        ComplianceStatus::Indeterminate
    );
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn derived_layers_three_layers_and_error_isolation() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(1);
    let (p_w, p_l, p_h) = (PropId(1), PropId(2), PropId(3));
    let (d_area, d_vol, d_ratio) = (PropId(101), PropId(102), PropId(103));

    // Сущность 1: `w = 0 m` -> на слое 3 деление `vol / area` даст `DivisionByZero`.
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls)
            .with_prop(p_w, RuntimeValue::quantity(rat(0), UnitOfMeasure::Meter))
            .with_prop(p_l, RuntimeValue::quantity(rat(5), UnitOfMeasure::Meter))
            .with_prop(p_h, RuntimeValue::quantity(rat(3), UnitOfMeasure::Meter)),
    );
    // Сущность 2: `w = 4 m, l = 5 m, h = 3 m` -> `area = 20 m²`, `vol = 60 m³`, `vol / area = 3 m`.
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(cls)
            .with_prop(p_w, RuntimeValue::quantity(rat(4), UnitOfMeasure::Meter))
            .with_prop(p_l, RuntimeValue::quantity(rat(5), UnitOfMeasure::Meter))
            .with_prop(p_h, RuntimeValue::quantity(rat(3), UnitOfMeasure::Meter)),
    );

    let derived = vec![
        DerivedPropertyDef {
            prop_id: d_vol,
            owner_scope: OntologyScope::for_class(cls),
            layer: 2,
            depends_on: vec![d_area, p_h],
            expr: bin(BinaryOp::Mul, Expr::SelfProp(d_area), Expr::SelfProp(p_h)),
            source_span: "L2".into(),
        },
        DerivedPropertyDef {
            prop_id: d_ratio,
            owner_scope: OntologyScope::for_class(cls),
            layer: 3,
            depends_on: vec![d_vol, d_area],
            expr: bin(BinaryOp::Div, Expr::SelfProp(d_vol), Expr::SelfProp(d_area)),
            source_span: "L3".into(),
        },
        DerivedPropertyDef {
            prop_id: d_area,
            owner_scope: OntologyScope::for_class(cls),
            layer: 1,
            depends_on: vec![p_w, p_l],
            expr: bin(BinaryOp::Mul, Expr::SelfProp(p_w), Expr::SelfProp(p_l)),
            source_span: "L1".into(),
        },
    ];
    ctx.evaluate_derived_layers(&derived);

    // Ошибка в сущности 1 локализована и не помешала расчёту всех 3 слоёв сущности 2!
    assert_eq!(
        ctx.entities[&EntityId(1)].props.get(&d_ratio),
        Some(&EvalVal::Err(EvalError::DivisionByZero))
    );
    assert_eq!(
        ctx.entities[&EntityId(2)].props.get(&d_area),
        Some(&EvalVal::Ok(RuntimeValue::quantity(
            rat(20),
            UnitOfMeasure::SquareMeter
        )))
    );
    assert_eq!(
        ctx.entities[&EntityId(2)].props.get(&d_vol),
        Some(&EvalVal::Ok(RuntimeValue::quantity(
            rat(60),
            UnitOfMeasure::CubicMeter
        )))
    );
    assert_eq!(
        ctx.entities[&EntityId(2)].props.get(&d_ratio),
        Some(&EvalVal::Ok(RuntimeValue::quantity(
            rat(3),
            UnitOfMeasure::Meter
        )))
    );
}

// ============================================================================
// Группа E: 4 полных программных пилота реальных СН/СП (typecheck + eval)
// ============================================================================

#[test]
fn pilot_1_sn_4_02_03_2019_heating_temperature_round_project_field() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).expect("Space");
    let p_t_in = graph
        .add_property(
            "indoor_design_temp",
            "Расчётная температура внутреннего воздуха",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Temperature,
                canonical_unit: UnitOfMeasure::Kelvin,
            },
            None,
            JurisdictionProfile::Specific(Jurisdiction::By),
            Some(space),
        )
        .expect("p_t_in");
    let p_t_out = graph
        .add_property(
            "outdoor_design_temp",
            "Расчётная температура наружного воздуха (параметры Б)",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Temperature,
                canonical_unit: UnitOfMeasure::Kelvin,
            },
            None,
            JurisdictionProfile::Specific(Jurisdiction::By),
            Some(space),
        )
        .expect("p_t_out");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");

    let mut rule = make_rule(
        "sn_4_02_03_p644",
        "6.4.4",
        DeonticModality::Must,
        space,
        Jurisdiction::By,
        RuleBody::Assertion {
            target: bin(
                BinaryOp::And,
                bin(
                    BinaryOp::Ge,
                    Expr::Round {
                        expr: Box::new(Expr::SelfProp(p_t_in)),
                        step: rat(1),
                        unit: Some(UnitOfMeasure::Celsius),
                        mode: RoundMode::HalfUp,
                    },
                    lit_qty(rat(20), UnitOfMeasure::Celsius),
                ),
                bin(
                    BinaryOp::Ge,
                    bin(
                        BinaryOp::Sub,
                        Expr::SelfProp(p_t_in),
                        Expr::SelfProp(p_t_out),
                    ),
                    lit_qty(rat(35), UnitOfMeasure::KelvinDelta),
                ),
            ),
            alternatives: AlternativeCompliance::default(),
        },
    );
    rule.context = Some(bin(
        BinaryOp::And,
        bin(
            BinaryOp::Eq,
            Expr::ProjectField(ProjectContextField::Jurisdiction),
            Expr::Literal(LiteralValue::Enum("BY".into())),
        ),
        bin(
            BinaryOp::Eq,
            Expr::ProjectField(ProjectContextField::ClimateParamClass),
            Expr::Literal(LiteralValue::Enum("CLASS_B".into())),
        ),
    ));

    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "sn-4-02-03-2019".into(),
            code: "СН 4.02.03-2019".into(),
            title_ru: "Отопление, вентиляция и кондиционирование воздуха".into(),
            references: vec![],
        },
        document_scope: DocumentScope {
            regulatory: reg_scope(Jurisdiction::By),
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(space)),
        },
        derived_properties: vec![],
        tables: vec![],
        rules: vec![rule],
    };

    let report = typecheck_package(&pkg, &graph, &closure).expect("typecheck СН 4.02.03");
    assert_eq!(
        report.rule_profiles["sn_4_02_03_p644"],
        DecidabilityProfile::DecidableLinear
    );

    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::By), empty_site()).with_closure(closure);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(space)
            .with_prop(
                p_t_in,
                RuntimeValue::quantity(frac(196, 10), UnitOfMeasure::Celsius),
            )
            .with_prop(
                p_t_out,
                RuntimeValue::quantity(rat(-20), UnitOfMeasure::Celsius),
            ),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(space)
            .with_prop(
                p_t_in,
                RuntimeValue::quantity(frac(194, 10), UnitOfMeasure::Celsius),
            )
            .with_prop(
                p_t_out,
                RuntimeValue::quantity(rat(-20), UnitOfMeasure::Celsius),
            ),
    );
    ctx.insert_entity(EntityId(3), EntityRecord::new(space));

    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(2), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(3), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
}

#[test]
fn pilot_2_sn_2_02_05_2020_table_1_ontology_fire_rating_and_cross_ref() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let env_root = graph
        .root_class_id(UpperRootKind::EnvelopeElement)
        .expect("EnvelopeElement");
    let wall = graph
        .add_class(
            "bearing_wall_p2",
            "Несущая стена",
            UpperRootKind::Wall,
            Some(env_root),
            false,
        )
        .expect("wall");
    let brick = graph
        .add_class(
            "brick_wall_p2",
            "Кирпичная стена",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .expect("brick");
    let part = graph
        .add_class(
            "partition_p2",
            "Ненесущая перегородка",
            UpperRootKind::Wall,
            Some(env_root),
            false,
        )
        .expect("part");
    let p_deg = graph
        .add_property(
            "bldg_fire_degree_p2",
            "Степень огнестойкости здания",
            PropertyType::ScalarEnum {
                allowed_values: vec!["I".into(), "V".into(), "VIII".into()],
            },
            None,
            JurisdictionProfile::Specific(Jurisdiction::By),
            Some(env_root),
        )
        .expect("p_deg");
    let p_rei = graph
        .add_property(
            "actual_fire_rating_p2",
            "Фактический предел огнестойкости",
            PropertyType::FireRating,
            None,
            JurisdictionProfile::Global,
            Some(env_root),
        )
        .expect("p_rei");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");

    let table = SmartTable {
        id: "sn_2_02_05_tab1".into(),
        source_span: "СН 2.02.05-2020 Табл. 1".into(),
        axes: vec![
            TableAxis {
                name: "degree".into(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into(), "V".into(), "VIII".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "element".into(),
                domain: TableDomain::Ontology(OntologyScope::for_class(env_root)),
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
        ],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::FireRating,
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Enum("I".into())),
                    AxisKey::OntologyScope(OntologyScope::for_class(wall)),
                ],
                cell: CellValue::Value(LiteralValue::FireRating(rei(
                    Some(120),
                    Some(120),
                    Some(120),
                ))),
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Enum("VIII".into())),
                    AxisKey::OntologyScope(OntologyScope::for_class(part)),
                ],
                cell: CellValue::NotRegulated,
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Enum("V".into())),
                    AxisKey::OntologyScope(OntologyScope::for_class(wall)),
                ],
                cell: CellValue::Prohibited,
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Enum("I".into())),
                    AxisKey::OntologyScope(OntologyScope::for_class(part)),
                ],
                cell: CellValue::CrossRef("5.4.2".into()),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };

    let rule_main = make_rule(
        "sn_2_02_05_main",
        "5.1",
        DeonticModality::Must,
        env_root,
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "sn_2_02_05_tab1".into(),
            args: vec![Expr::SelfProp(p_deg), Expr::SelfClass],
            target_expr: Expr::SelfProp(p_rei),
            cmp: TableCmpOp::MeetsFireRating,
            alternatives: AlternativeCompliance::default(),
        },
    );
    let rule_xref = make_rule(
        "sn_2_02_05_p542",
        "5.4.2",
        DeonticModality::Must,
        env_root,
        Jurisdiction::By,
        RuleBody::Assertion {
            target: bin(
                BinaryOp::MeetsFireRating,
                Expr::SelfProp(p_rei),
                Expr::Literal(LiteralValue::FireRating(rei(None, Some(45), Some(45)))),
            ),
            alternatives: AlternativeCompliance::default(),
        },
    );

    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "sn-2-02-05-2020".into(),
            code: "СН 2.02.05-2020".into(),
            title_ru: "Пожарная безопасность зданий и сооружений".into(),
            references: vec![],
        },
        document_scope: DocumentScope {
            regulatory: reg_scope(Jurisdiction::By),
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(env_root)),
        },
        derived_properties: vec![],
        tables: vec![table],
        rules: vec![rule_main, rule_xref],
    };

    let report = typecheck_package(&pkg, &graph, &closure).expect("typecheck СН 2.02.05");
    assert_eq!(
        report.rule_profiles["sn_2_02_05_main"],
        DecidabilityProfile::DecidableTable
    );

    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::By), empty_site()).with_closure(closure);
    ctx.register_package(&pkg);
    // 1: кирпичная стена (подкласс wall!), степень I, REI 120 -> Compliant.
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(brick)
            .with_prop(p_deg, RuntimeValue::Enum("I".into()))
            .with_prop(
                p_rei,
                RuntimeValue::FireRating(rei(Some(120), Some(120), Some(120))),
            ),
    );
    // 2: перегородка, степень VIII -> NotRegulated -> Compliant.
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(part).with_prop(p_deg, RuntimeValue::Enum("VIII".into())),
    );
    // 3: стена, степень V -> Prohibited -> NonCompliant.
    ctx.insert_entity(
        EntityId(3),
        EntityRecord::new(brick).with_prop(p_deg, RuntimeValue::Enum("V".into())),
    );
    // 4: перегородка, степень I, EI 60 -> CrossRef("5.4.2") -> Compliant.
    ctx.insert_entity(
        EntityId(4),
        EntityRecord::new(part)
            .with_prop(p_deg, RuntimeValue::Enum("I".into()))
            .with_prop(
                p_rei,
                RuntimeValue::FireRating(rei(None, Some(60), Some(60))),
            ),
    );
    // 5: перегородка, степень I, EI 30 -> CrossRef("5.4.2") -> NonCompliant.
    ctx.insert_entity(
        EntityId(5),
        EntityRecord::new(part)
            .with_prop(p_deg, RuntimeValue::Enum("I".into()))
            .with_prop(
                p_rei,
                RuntimeValue::FireRating(rei(None, Some(30), Some(30))),
            ),
    );

    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(2), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(3), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(4), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(5), &ctx).status,
        ComplianceStatus::NonCompliant
    );
}

#[test]
fn pilot_3_sp_2_13130_2020_table_6_8_aupt_scale_clamp_and_fz123_waiver() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let comp = graph
        .root_class_id(UpperRootKind::FireCompartment)
        .expect("FireCompartment");
    let area_prop = graph.standard_props().expect("std").area;
    let p_deg = graph
        .add_property(
            "fire_deg_p3",
            "Степень огнестойкости",
            PropertyType::ScalarEnum {
                allowed_values: vec!["I".into(), "II".into()],
            },
            None,
            JurisdictionProfile::Specific(Jurisdiction::Ru),
            Some(comp),
        )
        .expect("p_deg");
    let p_storeys = graph
        .add_property(
            "storeys_p3",
            "Этажность",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(comp),
        )
        .expect("p_storeys");
    let p_aupt = graph
        .add_property(
            "has_aupt_p3",
            "Наличие АУПТ",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(comp),
        )
        .expect("p_aupt");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");

    let table = SmartTable {
        id: "sp_2_tab_6_8".into(),
        source_span: "СП 2.13130.2020 Табл. 6.8".into(),
        axes: vec![
            TableAxis {
                name: "degree".into(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into(), "II".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "storeys".into(),
                domain: TableDomain::IntRange { min: 1, max: 16 },
                match_mode: AxisMatchMode::Range,
                unit: None,
            },
        ],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Area,
            canonical_unit: UnitOfMeasure::SquareMeter,
        },
        output_unit: Some(UnitOfMeasure::SquareMeter),
        entries: vec![TableEntry {
            keys: vec![
                AxisKey::Exact(LiteralValue::Enum("I".into())),
                AxisKey::IntRange { min: 1, max: 9 },
            ],
            cell: CellValue::Value(LiteralValue::Quantity {
                value: rat(2_500),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            }),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![
            TableModifier {
                id: "aupt_x2".into(),
                source_note: "прим. 1 (АУПТ x2)".into(),
                when: Expr::SelfProp(p_aupt),
                op: ModifierOp::Scale(rat(2)),
            },
            TableModifier {
                id: "cap_4800".into(),
                source_note: "предел 4800 м²".into(),
                when: Expr::SelfProp(p_aupt),
                op: ModifierOp::Clamp {
                    min: None,
                    max: Some(rat(4_800)),
                },
            },
        ],
    };

    let rule = make_rule(
        "sp_2_tab_6_8_rule",
        "6.8",
        DeonticModality::Must,
        comp,
        Jurisdiction::Ru,
        RuleBody::TableCheck {
            table_id: "sp_2_tab_6_8".into(),
            args: vec![Expr::SelfProp(p_deg), Expr::SelfProp(p_storeys)],
            target_expr: Expr::SelfProp(area_prop),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance {
                branches: vec![],
                allowed_substantiations: vec![SubstantiationKind::FireRiskCalculation],
            },
        },
    );

    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "sp-2-13130-2020".into(),
            code: "СП 2.13130.2020".into(),
            title_ru: "Обеспечение огнестойкости объектов защиты".into(),
            references: vec!["ФЗ-123".into()],
        },
        document_scope: DocumentScope {
            regulatory: reg_scope(Jurisdiction::Ru),
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(comp)),
        },
        derived_properties: vec![],
        tables: vec![table],
        rules: vec![rule],
    };

    let report = typecheck_package(&pkg, &graph, &closure).expect("typecheck СП 2.13130");
    assert_eq!(
        report.rule_profiles["sp_2_tab_6_8_rule"],
        DecidabilityProfile::DecidableTable
    );

    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::Ru), empty_site()).with_closure(closure);
    ctx.register_package(&pkg);
    // С АУПТ: 2500 * 2 = 5000 -> Clamp(4800). 4500 <= 4800 -> Compliant, 4900 > 4800 -> NonCompliant.
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(comp)
            .with_prop(p_deg, RuntimeValue::Enum("I".into()))
            .with_prop(p_storeys, RuntimeValue::Int(5))
            .with_prop(p_aupt, RuntimeValue::Bool(true))
            .with_prop(
                area_prop,
                RuntimeValue::quantity(rat(4_500), UnitOfMeasure::SquareMeter),
            ),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(comp)
            .with_prop(p_deg, RuntimeValue::Enum("I".into()))
            .with_prop(p_storeys, RuntimeValue::Int(5))
            .with_prop(p_aupt, RuntimeValue::Bool(true))
            .with_prop(
                area_prop,
                RuntimeValue::quantity(rat(4_900), UnitOfMeasure::SquareMeter),
            ),
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(2), &ctx).status,
        ComplianceStatus::NonCompliant
    );

    // С расчётом пожарного риска по ФЗ-123 -> `Compliant` + `WaivedBySubstantiation`.
    ctx.project_context.substantiations.push(SubstantiationRef {
        artifact_id: "fz123-risk-01".into(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "6.8".into(),
        issued_on: Some(date(2024, 11, 20)),
    });
    let waived = evaluate_rule(&pkg.rules[0], EntityId(2), &ctx);
    assert_eq!(waived.status, ComplianceStatus::Compliant);
    assert!(waived.is_waived());
}

#[test]
fn pilot_4_sp_1_13130_2020_table_16_simplicial_2d_and_clause_4_2_16_spatial() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).expect("Space");
    let len_prop = graph.standard_props().expect("std").length;
    let p_density = graph
        .add_property(
            "occ_density_p4",
            "Плотность людского потока",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::OccupantDensity,
                canonical_unit: UnitOfMeasure::PersonPerSquareMeter,
            },
            None,
            JurisdictionProfile::Global,
            Some(space),
        )
        .expect("p_density");
    let p_volume = graph
        .add_property(
            "space_volume_p4",
            "Объём помещения",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Volume,
                canonical_unit: UnitOfMeasure::CubicMeter,
            },
            None,
            JurisdictionProfile::Global,
            Some(space),
        )
        .expect("p_volume");
    let p_perim = graph
        .add_property(
            "space_perimeter_p4",
            "Периметр помещения",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Meter,
            },
            None,
            JurisdictionProfile::Global,
            Some(space),
        )
        .expect("p_perim");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");

    let m_cell = |v: i64| {
        CellValue::Value(LiteralValue::Quantity {
            value: rat(v),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Meter,
        })
    };
    let table16 = SmartTable {
        id: "sp_1_tab_16".into(),
        source_span: "СП 1.13130.2020 Табл. 16".into(),
        axes: vec![
            TableAxis {
                name: "density".into(),
                domain: TableDomain::RationalRange {
                    min: rat(1),
                    max: rat(5),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: Some(UnitOfMeasure::PersonPerSquareMeter),
            },
            TableAxis {
                name: "volume".into(),
                domain: TableDomain::RationalRange {
                    min: rat(1_000),
                    max: rat(5_000),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: Some(UnitOfMeasure::CubicMeter),
            },
        ],
        interpolation: InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Main,
        },
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(1))),
                    AxisKey::Exact(LiteralValue::Rational(rat(1_000))),
                ],
                cell: m_cell(60),
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(5))),
                    AxisKey::Exact(LiteralValue::Rational(rat(1_000))),
                ],
                cell: m_cell(30),
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(1))),
                    AxisKey::Exact(LiteralValue::Rational(rat(5_000))),
                ],
                cell: m_cell(80),
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(5))),
                    AxisKey::Exact(LiteralValue::Rational(rat(5_000))),
                ],
                cell: m_cell(40),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };

    let rule_tab16 = make_rule(
        "sp_1_tab_16_rule",
        "7.1.3",
        DeonticModality::Must,
        space,
        Jurisdiction::Ru,
        RuleBody::TableCheck {
            table_id: "sp_1_tab_16".into(),
            args: vec![Expr::SelfProp(p_density), Expr::SelfProp(p_volume)],
            target_expr: Expr::SelfProp(len_prop),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance::default(),
        },
    );
    // п. 4.2.16: `d * d >= 2.25 m * P`, где `d = SpatialCall(EgressExitDispersal)`.
    let dispersal = Expr::SpatialCall {
        predicate: SpatialPredicateKind::EgressExitDispersal,
        locality: SpatialLocality::SameStorey,
        target_scope: None,
        params: vec![],
    };
    let rule_4_2_16 = make_rule(
        "sp_1_p_4_2_16",
        "4.2.16",
        DeonticModality::Must,
        space,
        Jurisdiction::Ru,
        RuleBody::Assertion {
            target: bin(
                BinaryOp::Ge,
                bin(BinaryOp::Mul, dispersal.clone(), dispersal),
                bin(
                    BinaryOp::Mul,
                    lit_qty(frac(9, 4), UnitOfMeasure::Meter),
                    Expr::SelfProp(p_perim),
                ),
            ),
            alternatives: AlternativeCompliance::default(),
        },
    );

    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "sp-1-13130-2020".into(),
            code: "СП 1.13130.2020".into(),
            title_ru: "Системы противопожарной защиты. Эвакуационные пути и выходы".into(),
            references: vec![],
        },
        document_scope: DocumentScope {
            regulatory: reg_scope(Jurisdiction::Ru),
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(space)),
        },
        derived_properties: vec![],
        tables: vec![table16],
        rules: vec![rule_tab16, rule_4_2_16],
    };

    let report = typecheck_package(&pkg, &graph, &closure).expect("typecheck СП 1.13130");
    assert_eq!(
        report.rule_profiles["sp_1_tab_16_rule"],
        DecidabilityProfile::DecidableTable
    );
    assert_eq!(
        report.rule_profiles["sp_1_p_4_2_16"],
        DecidabilityProfile::SpatialOracle
    );

    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::Ru), empty_site()).with_closure(closure);
    ctx.register_package(&pkg);
    // В точке (density=3, volume=3000) на главной диагонали (60..40) допустимый путь = 50 м.
    // Для периметра 30 м: `2.25 * 30 = 67.5 м²`; при `d = 9 м` (81 >= 67.5) -> Compliant.
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(space)
            .with_prop(
                p_density,
                RuntimeValue::quantity(rat(3), UnitOfMeasure::PersonPerSquareMeter),
            )
            .with_prop(
                p_volume,
                RuntimeValue::quantity(rat(3_000), UnitOfMeasure::CubicMeter),
            )
            .with_prop(
                len_prop,
                RuntimeValue::quantity(rat(48), UnitOfMeasure::Meter),
            )
            .with_prop(
                p_perim,
                RuntimeValue::quantity(rat(30), UnitOfMeasure::Meter),
            ),
    );
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Ok(RuntimeValue::quantity(rat(9), UnitOfMeasure::Meter)),
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[1], EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );

    // При `d = 8 м` (64 < 67.5) -> NonCompliant; при сбое 3D-оракула -> Indeterminate!
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Ok(RuntimeValue::quantity(rat(8), UnitOfMeasure::Meter)),
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[1], EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Err(EvalError::External("CSG failed".into())),
    );
    assert_eq!(
        evaluate_rule(&pkg.rules[1], EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_facility_scope_and_missing_facility() {
    let mut ctx = base_ctx();
    let mut rule = make_rule(
        "r_fac",
        "4.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    rule.selector.facility_scope = Some(OntologyScope::for_class(ClassId(50)));
    // `facility_entity == None` -> `InsufficientInformation`.
    assert_eq!(
        evaluate_rule(&rule, EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );

    ctx.insert_entity(EntityId(50), EntityRecord::new(ClassId(50)));
    let ctx_ok = ctx.clone().with_facility_entity(EntityId(50));
    assert_eq!(
        evaluate_rule(&rule, EntityId(1), &ctx_ok).status,
        ComplianceStatus::Compliant
    );

    ctx.insert_entity(EntityId(51), EntityRecord::new(ClassId(51)));
    let ctx_na = ctx.with_facility_entity(EntityId(51));
    assert_eq!(
        evaluate_rule(&rule, EntityId(1), &ctx_na).status,
        ComplianceStatus::NotApplicable
    );
}

#[test]
fn evaluate_rule_regulatory_scope_jurisdiction_lifecycle_and_date() {
    let ctx = base_ctx(); // BY, NewBuild, 2025-01-01
    let mut r = make_rule(
        "r_reg",
        "1.0",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::Ru,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    r.selector.regulatory_scope.jurisdiction = Jurisdiction::Eaeu;
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    r.selector.regulatory_scope.lifecycle_scope = vec![LifecycleScope::Reconstruction];
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    r.selector.regulatory_scope.lifecycle_scope = vec![];
    r.selector.regulatory_scope.effective_from = Some(date(2026, 1, 1));
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
}

#[test]
fn evaluate_rule_context_false_missing_err() {
    let ctx = base_ctx();
    let mut r = make_rule(
        "r_ctx",
        "1.9",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    r.context = Some(Expr::Literal(LiteralValue::Bool(false)));
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    r.context = Some(Expr::SelfProp(PropId(404)));
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
    r.context = Some(Expr::Literal(LiteralValue::Int(1)));
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_table_check_mismatched_cmp_and_missing_arg() {
    let mut ctx = base_ctx();
    ctx.insert_table(SmartTable {
        id: "t_cmp".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(10)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    // `InRange` на скалярном `Teo::Value` -> Fail-Closed `Indeterminate`.
    let r_bad_cmp = make_rule(
        "r_bad_cmp",
        "8.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_cmp".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::Literal(LiteralValue::Int(10)),
            cmp: TableCmpOp::InRange,
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&r_bad_cmp, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    // Отсутствующий аргумент таблицы -> `InsufficientInformation`.
    let r_miss_arg = make_rule(
        "r_miss_arg",
        "8.2",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_cmp".into(),
            args: vec![Expr::SelfProp(PropId(404))],
            target_expr: Expr::Literal(LiteralValue::Int(10)),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&r_miss_arg, EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
}

#[test]
fn derived_property_stratification_with_typecheck_package() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).expect("Space");
    let std = graph.standard_props().expect("std");
    let vol_id = PropId(900);
    graph.add_property_unchecked(PropertyDefinition {
        id: vol_id,
        code: "derived_space_volume_t".into(),
        label_ru: "Производный объём помещения".into(),
        value_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Volume,
            canonical_unit: UnitOfMeasure::CubicMeter,
        },
        measurement_method: None,
        jurisdiction_profile: JurisdictionProfile::Global,
        owner_class: Some(space),
        is_derived: true,
        external_uris: vec![],
        deprecated: false,
    });
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");
    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "derived-test".into(),
            code: "Тест".into(),
            title_ru: "Тест производных свойств".into(),
            references: vec![],
        },
        document_scope: DocumentScope {
            regulatory: reg_scope(Jurisdiction::By),
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(space)),
        },
        derived_properties: vec![DerivedPropertyDef {
            prop_id: vol_id,
            owner_scope: OntologyScope::for_class(space),
            layer: 1,
            depends_on: vec![std.area, std.ceiling_height],
            expr: bin(
                BinaryOp::Mul,
                Expr::SelfProp(std.area),
                Expr::SelfProp(std.ceiling_height),
            ),
            source_span: "L1".into(),
        }],
        tables: vec![],
        rules: vec![make_rule(
            "r_vol",
            "1.1",
            DeonticModality::Must,
            space,
            Jurisdiction::By,
            RuleBody::Assertion {
                target: bin(
                    BinaryOp::Ge,
                    Expr::SelfProp(vol_id),
                    lit_qty(rat(30), UnitOfMeasure::CubicMeter),
                ),
                alternatives: AlternativeCompliance::default(),
            },
        )],
    };
    let report = typecheck_package(&pkg, &graph, &closure).expect("typecheck derived");
    assert_eq!(report.derived_layers[&vol_id], 1);

    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::By), empty_site()).with_closure(closure);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(space)
            .with_prop(
                std.area,
                RuntimeValue::quantity(rat(12), UnitOfMeasure::SquareMeter),
            )
            .with_prop(
                std.ceiling_height,
                RuntimeValue::quantity(rat(3_000), UnitOfMeasure::Millimeter),
            ),
    );
    ctx.evaluate_derived_layers(&pkg.derived_properties);
    assert_eq!(
        evaluate_rule(&pkg.rules[0], EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
}

#[test]
fn logical_k3_and_or_implies_truth_table_in_evaluator() {
    let ctx = base_ctx();
    let t = Expr::Literal(LiteralValue::Bool(true));
    let f = Expr::Literal(LiteralValue::Bool(false));
    let m = Expr::SelfProp(PropId(404));
    let err = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Div,
            Expr::Literal(LiteralValue::Int(1)),
            Expr::Literal(LiteralValue::Int(0)),
        ),
        Expr::Literal(LiteralValue::Int(0)),
    );

    // `false && Missing == false`, `true || Missing == true`, `false -> Missing == true`.
    assert_eq!(
        evaluate_expr(&bin(BinaryOp::And, f.clone(), m.clone()), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    assert_eq!(
        evaluate_expr(&bin(BinaryOp::Or, t.clone(), m.clone()), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&bin(BinaryOp::Implies, f.clone(), m), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    // `Err` строго доминирует даже в `false && Err` и `true || Err`!
    assert_eq!(
        evaluate_expr(&bin(BinaryOp::And, f, err.clone()), EntityId(1), &ctx),
        EvalVal::Err(EvalError::DivisionByZero)
    );
    assert_eq!(
        evaluate_expr(&bin(BinaryOp::Or, t, err), EntityId(1), &ctx),
        EvalVal::Err(EvalError::DivisionByZero)
    );
}

#[test]
fn aggregate_via_relation_and_filter_and_corrupted_group_key() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let rel = RelationId(2);
    let door_cls = ClassId(10);
    let p_w = PropId(1);
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(door_cls).with_prop(
            p_w,
            RuntimeValue::quantity(rat(900), UnitOfMeasure::Millimeter),
        ),
    );
    ctx.insert_entity(
        EntityId(3),
        EntityRecord::new(door_cls).with_prop(
            p_w,
            RuntimeValue::quantity(rat(1_200), UnitOfMeasure::Millimeter),
        ),
    );
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(ClassId(1)).with_relation(rel, vec![EntityId(2), EntityId(3)]),
    );

    let all_wide = Expr::Aggregate {
        op: AggregateOp::All,
        var: "d".into(),
        target_scope: OntologyScope::for_class(door_cls),
        via_relation: Some(rel),
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(bin(
            BinaryOp::Ge,
            Expr::VarProp {
                var: "d".into(),
                prop: p_w,
            },
            lit_qty(frac(4, 5), UnitOfMeasure::Meter),
        ))),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&all_wide, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // Повреждённый ключ `group_by` `(Length, Second)` -> Fail-Closed `Err(Unit)`.
    ctx.insert_entity(
        EntityId(4),
        EntityRecord::new(door_cls).with_prop(
            p_w,
            RuntimeValue::Quantity {
                value: rat(1),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Second,
            },
        ),
    );
    let bad_gb = Expr::Aggregate {
        op: AggregateOp::All,
        var: "d".into(),
        target_scope: OntologyScope::for_class(door_cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_w),
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
        result_unit: None,
    };
    assert!(matches!(
        evaluate_expr(&bad_gb, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities { .. }))
    ));
}

#[test]
fn table_check_value_all_six_cmp_ops() {
    let mut ctx = base_ctx();
    ctx.insert_table(SmartTable {
        id: "t_val".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::BoolDomain,
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Bool(true))],
            cell: CellValue::Value(LiteralValue::Int(10)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    let check = |actual: i64, cmp: TableCmpOp| {
        let r = make_rule(
            "r",
            "1",
            DeonticModality::Must,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::TableCheck {
                table_id: "t_val".into(),
                args: vec![Expr::Literal(LiteralValue::Bool(true))],
                target_expr: Expr::Literal(LiteralValue::Int(actual)),
                cmp,
                alternatives: AlternativeCompliance::default(),
            },
        );
        evaluate_rule(&r, EntityId(1), &ctx).status
    };
    assert_eq!(check(10, TableCmpOp::Eq), ComplianceStatus::Compliant);
    assert_eq!(check(9, TableCmpOp::Neq), ComplianceStatus::Compliant);
    assert_eq!(check(9, TableCmpOp::Lt), ComplianceStatus::Compliant);
    assert_eq!(check(10, TableCmpOp::Le), ComplianceStatus::Compliant);
    assert_eq!(check(11, TableCmpOp::Gt), ComplianceStatus::Compliant);
    assert_eq!(check(10, TableCmpOp::Ge), ComplianceStatus::Compliant);
    assert_eq!(check(11, TableCmpOp::Le), ComplianceStatus::NonCompliant);
}

#[test]
fn si_dimensionless_and_count_scalar_promotion() {
    let ctx = base_ctx();
    let e_cnt = bin(
        BinaryOp::Add,
        lit_qty(rat(3), UnitOfMeasure::Piece),
        Expr::Literal(LiteralValue::Int(2)),
    );
    assert_eq!(
        evaluate_expr(&e_cnt, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(5), UnitOfMeasure::Piece))
    );
    let e_scale = bin(
        BinaryOp::Mul,
        lit_qty(rat(150), UnitOfMeasure::Centimeter),
        Expr::Literal(LiteralValue::Rational(frac(2, 3))),
    );
    assert_eq!(
        evaluate_expr(&e_scale, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(1), UnitOfMeasure::Meter))
    );
}

#[test]
fn evaluate_expr_with_vars_explicit_binding() {
    let mut ctx = base_ctx();
    ctx.insert_entity(
        EntityId(7),
        EntityRecord::new(ClassId(1)).with_prop(PropId(5), RuntimeValue::Int(99)),
    );
    let mut vars = HashMap::new();
    vars.insert("item".to_owned(), EntityId(7));
    assert_eq!(
        normacore_dsl::evaluate_expr_with_vars(
            &Expr::VarProp {
                var: "item".into(),
                prop: PropId(5)
            },
            EntityId(1),
            &vars,
            &ctx,
            1,
        ),
        EvalVal::Ok(RuntimeValue::Int(99))
    );
}

#[test]
fn evaluate_rule_recommended_modality_and_alternative_err_dominance() {
    let ctx = base_ctx();
    let r_rec = make_rule(
        "rec",
        "7.1",
        DeonticModality::Recommended,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance {
                branches: vec![
                    Expr::Literal(LiteralValue::Bool(true)),
                    Expr::Literal(LiteralValue::Int(123)), // не Bool -> Err доминирует!
                ],
                allowed_substantiations: vec![],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&r_rec, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_subject_scope_roles_required_and_excluded() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(ClassId(1)).with_role(RoleId(10)),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(ClassId(1))
            .with_role(RoleId(10))
            .with_role(RoleId(20)),
    );
    let mut r = make_rule(
        "r_role",
        "5.5",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    r.selector.subject_scope.required_roles = vec![RoleId(10)];
    r.selector.subject_scope.excluded_roles = vec![RoleId(20)];

    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&r, EntityId(2), &ctx).status,
        ComplianceStatus::NotApplicable
    );
}

#[test]
fn aggregate_sum_step_error_on_non_numeric_body_without_raw_dump() {
    let mut ctx = base_ctx();
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(ClassId(1))
            .with_prop(PropId(1), RuntimeValue::String("SENSITIVE_TEXT".into())),
    );
    let expr = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "e".into(),
        target_scope: OntologyScope::for_class(ClassId(1)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: PropId(1),
        })),
        result_unit: None,
    };
    match evaluate_expr(&expr, EntityId(1), &ctx) {
        EvalVal::Err(EvalError::TypeMismatch { op, details }) => {
            assert_eq!(op, "aggregate.sum");
            assert!(!details.contains("SENSITIVE_TEXT"));
            assert_eq!(details, "String");
        }
        other => panic!("ожидался безопасный TypeMismatch, получено {other:?}"),
    }
}

#[test]
fn evaluate_rule_zero_budget_immediately_indeterminate() {
    let ctx = base_ctx();
    let r = make_rule(
        "r0",
        "1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let mut budget = EvalBudget::new(0);
    assert_eq!(
        evaluate_rule_with_budget(&r, EntityId(1), &ctx, 0, &mut budget).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_cross_ref_missing_clause_indeterminate() {
    let mut ctx = base_ctx();
    ctx.insert_table(SmartTable {
        id: "t_missing_ref".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::BoolDomain,
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Bool(true))],
            cell: CellValue::CrossRef("nonexistent.9.9".into()),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    let r = make_rule(
        "r_mref",
        "1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_missing_ref".into(),
            args: vec![Expr::Literal(LiteralValue::Bool(true))],
            target_expr: Expr::Literal(LiteralValue::Int(0)),
            cmp: TableCmpOp::Eq,
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn aggregate_min_max_on_dates_and_missing_body() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(12);
    let p_d = PropId(1);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls).with_prop(p_d, RuntimeValue::Date(date(2024, 3, 15))),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(cls).with_prop(p_d, RuntimeValue::Date(date(2022, 11, 1))),
    );
    let mk = |op: AggregateOp| Expr::Aggregate {
        op,
        var: "e".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: p_d,
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::Min), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Date(date(2022, 11, 1)))
    );
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::Max), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Date(date(2024, 3, 15)))
    );
    // Сущность без свойства `p_d` делает `Min`/`Max` -> `Missing`.
    ctx.insert_entity(EntityId(3), EntityRecord::new(cls));
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::Min), EntityId(1), &ctx),
        EvalVal::Missing
    );
}

#[test]
fn round_int_and_length_unit_conversion() {
    let ctx = base_ctx();
    let r_int = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Int(7))),
        step: rat(5),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&r_int, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(5))
    );
    // 1260 мм -> округлить в метрах с шагом 0.1 м (`Ceil`) == 1.3 м.
    let r_len = Expr::Round {
        expr: Box::new(lit_qty(rat(1_260), UnitOfMeasure::Millimeter)),
        step: frac(1, 10),
        unit: Some(UnitOfMeasure::Meter),
        mode: RoundMode::Ceil,
    };
    assert_eq!(
        evaluate_expr(&r_len, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(frac(13, 10), UnitOfMeasure::Meter))
    );
}

#[test]
fn si_temperature_fahrenheit_and_kelvin_conversion() {
    let ctx = base_ctx();
    // 68 °F == 20 °C == 293.15 K.
    let eq_f_c = bin(
        BinaryOp::Eq,
        lit_qty(rat(68), UnitOfMeasure::Fahrenheit),
        lit_qty(rat(20), UnitOfMeasure::Celsius),
    );
    assert_eq!(
        evaluate_expr(&eq_f_c, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    let round_f = Expr::Round {
        expr: Box::new(lit_qty(frac(205, 10), UnitOfMeasure::Celsius)), // 68.9 °F
        step: rat(1),
        unit: Some(UnitOfMeasure::Fahrenheit),
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&round_f, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(69), UnitOfMeasure::Fahrenheit))
    );
}

#[test]
fn aggregate_count_with_filter_and_missing_filter() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(14);
    let p_active = PropId(1);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls).with_prop(p_active, RuntimeValue::Bool(true)),
    );
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(cls).with_prop(p_active, RuntimeValue::Bool(false)),
    );
    let cnt = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "e".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: p_active,
        })),
        body: None,
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&cnt, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(1))
    );
    ctx.insert_entity(EntityId(3), EntityRecord::new(cls));
    assert_eq!(evaluate_expr(&cnt, EntityId(1), &ctx), EvalVal::Missing);
}

#[test]
fn in_set_on_quantities_with_different_units() {
    let ctx = base_ctx();
    let expr = Expr::InSet {
        expr: Box::new(lit_qty(rat(1_500), UnitOfMeasure::Millimeter)),
        values: vec![
            LiteralValue::Quantity {
                value: rat(1),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            },
            LiteralValue::Quantity {
                value: rat(150),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Centimeter,
            },
        ],
    };
    assert_eq!(
        evaluate_expr(&expr, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
fn spatial_call_missing_param_returns_missing_without_calling_oracle() {
    let ctx = base_ctx(); // оракул пустой — если бы вызвался, вернул бы Err!
    let expr = Expr::SpatialCall {
        predicate: SpatialPredicateKind::ClearDistance,
        locality: SpatialLocality::LocalTile { halo_mm: 200 },
        target_scope: None,
        params: vec![("threshold".into(), Expr::SelfProp(PropId(404)))],
    };
    assert_eq!(evaluate_expr(&expr, EntityId(1), &ctx), EvalVal::Missing);
}

#[test]
fn evaluate_rule_alternative_k3_associative_and_err_dominance() {
    let ctx = base_ctx();
    let div0 = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Div,
            Expr::Literal(LiteralValue::Int(1)),
            Expr::Literal(LiteralValue::Int(0)),
        ),
        Expr::Literal(LiteralValue::Int(0)),
    );
    // `primary = true || alt = Err` -> `Indeterminate` (строгая ассоциативная `K_3 + Err`).
    let r_err = make_rule(
        "r_k3_err",
        "1.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance {
                branches: vec![div0],
                allowed_substantiations: vec![],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&r_err, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );

    // `primary = true || alt = Missing` -> `Compliant`.
    let r_miss = make_rule(
        "r_k3_miss",
        "1.2",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance {
                branches: vec![Expr::SelfProp(PropId(404))],
                allowed_substantiations: vec![],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&r_miss, EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );

    // `primary = false || [true, Missing]` -> `Compliant`.
    let r_false_alt = make_rule(
        "r_k3_alt",
        "1.3",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance {
                branches: vec![
                    Expr::Literal(LiteralValue::Bool(true)),
                    Expr::SelfProp(PropId(404)),
                ],
                allowed_substantiations: vec![],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&r_false_alt, EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
}

#[test]
fn evaluate_rule_table_check_range_wrong_cmp_indeterminate() {
    let mut ctx = base_ctx();
    ctx.insert_table(SmartTable {
        id: "t_rng2".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::BoolDomain,
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::Range {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Bool(true))],
            cell: CellValue::Range {
                min: rat(1),
                max: rat(5),
                unit: Some(UnitOfMeasure::Meter),
            },
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    let r = make_rule(
        "r_bad_rng",
        "1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_rng2".into(),
            args: vec![Expr::Literal(LiteralValue::Bool(true))],
            target_expr: lit_qty(rat(3), UnitOfMeasure::Meter),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn si_thermal_transmittance_and_resistance_inverse_relation() {
    let ctx = base_ctx();
    // 1 / R = U: `1 (Ratio) / 4 ((m²·K)/W) == 1/4 (W/(m²·K))`.
    let inv_r = bin(
        BinaryOp::Div,
        Expr::Literal(LiteralValue::Int(1)),
        lit_qty(rat(4), UnitOfMeasure::SquareMeterKelvinPerWatt),
    );
    assert_eq!(
        evaluate_expr(&inv_r, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(
            frac(1, 4),
            UnitOfMeasure::WattPerSquareMeterKelvin
        ))
    );
}

#[test]
fn aggregate_missing_container_returns_missing() {
    let ctx = base_ctx(); // у EntityId(1) не задан `storey`, и никто на него не ссылается.
    let expr = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "e".into(),
        target_scope: OntologyScope::for_class(ClassId(1)),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    assert_eq!(evaluate_expr(&expr, EntityId(1), &ctx), EvalVal::Missing);
}

#[test]
fn aggregate_group_by_all_missing_key_strict_k3() {
    let mut ctx = base_ctx();
    ctx.insert_entity(EntityId(2), EntityRecord::new(ClassId(1)));
    let mk = |body: Expr| Expr::Aggregate {
        op: AggregateOp::All,
        var: "e".into(),
        target_scope: OntologyScope::for_class(ClassId(1)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(PropId(404)),
        filter: None,
        body: Some(Box::new(body)),
        result_unit: None,
    };
    // Для `All` с `body == true` группировка не влияет на результат: `Ok(true)`.
    assert_eq!(
        evaluate_expr(
            &mk(Expr::Literal(LiteralValue::Bool(true))),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    // При `body == Missing` и `gprop == Missing` результат остаётся `Missing`.
    assert_eq!(
        evaluate_expr(&mk(Expr::SelfProp(PropId(405))), EntityId(1), &ctx),
        EvalVal::Missing
    );
}

#[test]
fn evaluate_rule_substantiation_wrong_clause_or_kind_rejected() {
    let mut p = sample_project(Jurisdiction::Ru);
    p.substantiations.push(SubstantiationRef {
        artifact_id: "stu-01".into(),
        kind: SubstantiationKind::SpecialTechnicalConditions,
        basis_clause: "6.8".into(),
        issued_on: Some(date(2024, 1, 1)),
    });
    let mut ctx = MapEvalContext::new(p, empty_site());
    ctx.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));

    // Разрешён только `FireRiskCalculation`, но приложен `SpecialTechnicalConditions` -> `NonCompliant`.
    let r_wrong_kind = make_rule(
        "rk",
        "6.8",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::Ru,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance {
                branches: vec![],
                allowed_substantiations: vec![SubstantiationKind::FireRiskCalculation],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&r_wrong_kind, EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );

    // Вид совпал, но `clause_id` другой (`6.9 != 6.8`) -> `NonCompliant`.
    let r_wrong_clause = make_rule(
        "rc",
        "6.9",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::Ru,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance {
                branches: vec![],
                allowed_substantiations: vec![SubstantiationKind::SpecialTechnicalConditions],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&r_wrong_clause, EntityId(1), &ctx).status,
        ComplianceStatus::NonCompliant
    );
}

#[test]
fn evaluate_rule_may_modality_true_missing_err() {
    let ctx = base_ctx();
    let mk = |target: Expr| {
        make_rule(
            "may",
            "1",
            DeonticModality::May,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::Assertion {
                target,
                alternatives: AlternativeCompliance::default(),
            },
        )
    };
    assert_eq!(
        evaluate_rule(
            &mk(Expr::Literal(LiteralValue::Bool(true))),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(&mk(Expr::SelfProp(PropId(404))), EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
    assert_eq!(
        evaluate_rule(&mk(Expr::Literal(LiteralValue::Int(1))), EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn derived_layers_skips_out_of_range_layer_and_respects_owner_scope() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx.insert_entity(EntityId(1), EntityRecord::new(ClassId(1)));
    ctx.insert_entity(EntityId(2), EntityRecord::new(ClassId(2)));
    let defs = vec![
        DerivedPropertyDef {
            prop_id: PropId(50),
            owner_scope: OntologyScope::for_class(ClassId(1)),
            layer: 1,
            depends_on: vec![],
            expr: Expr::Literal(LiteralValue::Int(77)),
            source_span: "L1".into(),
        },
        DerivedPropertyDef {
            prop_id: PropId(51),
            owner_scope: OntologyScope::for_class(ClassId(1)),
            layer: 0, // некорректный слой игнорируется
            depends_on: vec![],
            expr: Expr::Literal(LiteralValue::Int(88)),
            source_span: "L0".into(),
        },
    ];
    ctx.evaluate_derived_layers(&defs);
    assert_eq!(
        ctx.entities[&EntityId(1)].props.get(&PropId(50)),
        Some(&EvalVal::Ok(RuntimeValue::Int(77)))
    );
    assert!(!ctx.entities[&EntityId(1)].props.contains_key(&PropId(51)));
    assert!(!ctx.entities[&EntityId(2)].props.contains_key(&PropId(50)));
}

#[test]
fn si_mixed_int_and_rational_arithmetic_promotes_to_rational() {
    let ctx = base_ctx();
    let expr = bin(
        BinaryOp::Add,
        Expr::Literal(LiteralValue::Int(2)),
        Expr::Literal(LiteralValue::Rational(frac(1, 3))),
    );
    assert_eq!(
        evaluate_expr(&expr, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Rational(frac(7, 3)))
    );
    let mul_expr = bin(
        BinaryOp::Mul,
        Expr::Literal(LiteralValue::Rational(frac(3, 4))),
        Expr::Literal(LiteralValue::Int(8)),
    );
    assert_eq!(
        evaluate_expr(&mul_expr, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Rational(rat(6)))
    );
}

#[test]
fn round_rejects_non_numeric_without_raw_data_leak() {
    let ctx = base_ctx();
    let expr = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::String("TOP_SECRET_STR".into()))),
        step: rat(1),
        unit: None,
        mode: RoundMode::Floor,
    };
    match evaluate_expr(&expr, EntityId(1), &ctx) {
        EvalVal::Err(EvalError::TypeMismatch {
            op: "round",
            details,
        }) => {
            assert!(!details.contains("TOP_SECRET_STR"));
            assert_eq!(details, "String");
        }
        other => panic!("ожидался безопасный TypeMismatch, получено {other:?}"),
    }
}

#[test]
fn table_lookup_missing_arg_returns_missing() {
    let mut ctx = base_ctx();
    ctx.insert_table(SmartTable {
        id: "t_m".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::IntRange { min: 1, max: 10 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(42)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    assert_eq!(
        evaluate_expr(
            &Expr::TableLookup {
                table_id: "t_m".into(),
                args: vec![Expr::SelfProp(PropId(404))],
            },
            EntityId(1),
            &ctx,
        ),
        EvalVal::Missing
    );
}

#[test]
fn in_set_corrupted_literal_is_fail_closed() {
    let ctx = base_ctx();
    let expr = Expr::InSet {
        expr: Box::new(Expr::SelfProp(PropId(404))), // Missing, но битый литерал не проглатывается!
        values: vec![LiteralValue::Quantity {
            value: rat(1),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Second,
        }],
    };
    assert_eq!(
        evaluate_expr(&expr, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );
}

#[test]
fn cmp_incompatible_quantities_returns_unit_error() {
    let ctx = base_ctx();
    let expr = bin(
        BinaryOp::Lt,
        lit_qty(rat(5), UnitOfMeasure::Meter),
        lit_qty(rat(5), UnitOfMeasure::Second),
    );
    assert_eq!(
        evaluate_expr(&expr, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );
}

#[test]
fn evaluate_expr_with_budget_exact_boundary() {
    let ctx = base_ctx();
    // Выражение из 3 узлов (`Add(Literal, Literal)`): бюджет 3 проходит, бюджет 2 -> `EvalBudgetExceeded`.
    let expr = bin(
        BinaryOp::Add,
        Expr::Literal(LiteralValue::Int(1)),
        Expr::Literal(LiteralValue::Int(2)),
    );
    let mut b3 = EvalBudget::new(3);
    assert_eq!(
        evaluate_expr_with_budget(&expr, EntityId(1), &HashMap::new(), &ctx, 1, &mut b3),
        EvalVal::Ok(RuntimeValue::Int(3))
    );
    assert_eq!(b3.remaining(), 0);

    let mut b2 = EvalBudget::new(2);
    assert_eq!(
        evaluate_expr_with_budget(&expr, EntityId(1), &HashMap::new(), &ctx, 1, &mut b2),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 2 })
    );
}

#[test]
fn round_scalar_with_unit_and_int_step_preservation() {
    let ctx = base_ctx();
    // `Round(Rational(0.1234), step=1, unit=Some(Percent), Floor)` -> `12% (Dimensionless)`.
    let r_pct = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Rational(frac(1_234, 10_000)))),
        step: rat(1),
        unit: Some(UnitOfMeasure::Percent),
        mode: RoundMode::Floor,
    };
    assert_eq!(
        evaluate_expr(&r_pct, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Quantity {
            value: rat(12),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Percent,
        })
    );

    // `Round(Rational(1.5), unit=Some(Meter))` -> Fail-Closed `Unit(IncompatibleQuantities)`.
    let r_bad_unit = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Rational(frac(3, 2)))),
        step: rat(1),
        unit: Some(UnitOfMeasure::Meter),
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&r_bad_unit, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Dimensionless,
            to: PhysicalQuantity::Length,
        }))
    );

    // `Round(Int(5), step=2, HalfUp, None)` сохраняет `Rv::Int(6)`.
    let r_int_even = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Int(5))),
        step: rat(2),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    assert_eq!(
        evaluate_expr(&r_int_even, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(6))
    );

    // `Round(Int(1), step=2/3, Ceil, None)` с дробным шагом возвращает `Rv::Rational(4/3)`.
    let r_int_frac = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Int(1))),
        step: frac(2, 3),
        unit: None,
        mode: RoundMode::Ceil,
    };
    assert_eq!(
        evaluate_expr(&r_int_frac, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Rational(frac(4, 3)))
    );

    // Переполнение `i64::MAX` при округлении вверх с целым шагом -> `Err(IntOverflow)`.
    let r_int_ovf = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Int(i64::MAX))),
        step: rat(2),
        unit: None,
        mode: RoundMode::Ceil,
    };
    assert_eq!(
        evaluate_expr(&r_int_ovf, EntityId(1), &ctx),
        EvalVal::Err(EvalError::IntOverflow)
    );
}

#[test]
fn aggregate_group_by_with_filter_and_missing_key_strict_k3() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let door = ClassId(20);
    let (p_comp, p_evac, p_wide) = (PropId(1), PropId(2), PropId(3));

    // Отсек 1: эвакуационная дверь достаточной ширины (`evac=true, wide=true`).
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(door)
            .with_prop(p_comp, RuntimeValue::Int(1))
            .with_prop(p_evac, RuntimeValue::Bool(true))
            .with_prop(p_wide, RuntimeValue::Bool(true)),
    );
    // Отсек 2: только не-эвакуационная дверь (`evac=false, wide=false`) — не должна создать группу!
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(door)
            .with_prop(p_comp, RuntimeValue::Int(2))
            .with_prop(p_evac, RuntimeValue::Bool(false))
            .with_prop(p_wide, RuntimeValue::Bool(false)),
    );
    // Отфильтрованная дверь с `gprop == Missing` не должна ломать агрегат!
    ctx.insert_entity(
        EntityId(3),
        EntityRecord::new(door)
            .with_prop(p_evac, RuntimeValue::Bool(false))
            .with_prop(p_wide, RuntimeValue::Bool(false)),
    );

    let mk_grouped = |op: AggregateOp| Expr::Aggregate {
        op,
        var: "d".into(),
        target_scope: OntologyScope::for_class(door),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_comp),
        filter: Some(Box::new(Expr::VarProp {
            var: "d".into(),
            prop: p_evac,
        })),
        body: Some(Box::new(Expr::VarProp {
            var: "d".into(),
            prop: p_wide,
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&mk_grouped(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // Прошедшая дверь с `gprop == Missing` (`wide=true`) НЕ проглатывает `Ok(false)` в отсеке 1 для `All`!
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(door)
            .with_prop(p_comp, RuntimeValue::Int(1))
            .with_prop(p_evac, RuntimeValue::Bool(true))
            .with_prop(p_wide, RuntimeValue::Bool(false)),
    );
    ctx.insert_entity(
        EntityId(4),
        EntityRecord::new(door)
            .with_prop(p_evac, RuntimeValue::Bool(true))
            .with_prop(p_wide, RuntimeValue::Bool(true)),
    );
    assert_eq!(
        evaluate_expr(&mk_grouped(AggregateOp::All), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    // А для `Any` та же дверь 4 (`wide=true`, `gprop=Missing`) могла бы лежать в отсеке 1 -> `Missing`!
    assert_eq!(
        evaluate_expr(&mk_grouped(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Missing
    );
    // Если дверь 4 имеет `wide=false`, она не спасёт отсек 1 -> `Any == Ok(false)`.
    ctx.insert_entity(
        EntityId(4),
        EntityRecord::new(door)
            .with_prop(p_evac, RuntimeValue::Bool(true))
            .with_prop(p_wide, RuntimeValue::Bool(false)),
    );
    assert_eq!(
        evaluate_expr(&mk_grouped(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // `gprop == Missing` на прошедшей сущности НЕ проглатывает `Err` другой группы!
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(door)
            .with_prop(p_comp, RuntimeValue::Int(1))
            .with_prop(p_evac, RuntimeValue::Bool(true))
            .with_prop(p_wide, RuntimeValue::Int(999)), // не Bool -> TypeMismatch
    );
    assert!(matches!(
        evaluate_expr(&mk_grouped(AggregateOp::All), EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
    assert!(matches!(
        evaluate_expr(&mk_grouped(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
}

#[test]
fn aggregate_all_any_strict_k3_when_filter_is_missing() {
    let mut ctx = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    let cls = ClassId(21);
    let (p_flt, p_body) = (PropId(1), PropId(2));
    let mk = |op: AggregateOp| Expr::Aggregate {
        op,
        var: "e".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: p_flt,
        })),
        body: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: p_body,
        })),
        result_unit: None,
    };

    // `All`: `Missing => true == true`; `Any`: `Missing && true == Missing`.
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls).with_prop(p_body, RuntimeValue::Bool(true)),
    );
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::All), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Missing
    );

    // `Any`: `Missing && false == false`; `All`: `Missing => false == Missing`.
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls).with_prop(p_body, RuntimeValue::Bool(false)),
    );
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    assert_eq!(
        evaluate_expr(&mk(AggregateOp::All), EntityId(1), &ctx),
        EvalVal::Missing
    );

    // `Err` в `body` при `filter == Missing` доминирует для обоих кванторов (`All` и `Any`).
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(cls).with_prop(p_body, RuntimeValue::Int(42)),
    );
    assert!(matches!(
        evaluate_expr(&mk(AggregateOp::All), EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
    assert!(matches!(
        evaluate_expr(&mk(AggregateOp::Any), EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
}

#[test]
fn evaluate_rule_context_missing_with_exclude_when_true_is_not_applicable() {
    let ctx = base_ctx();
    let mut r = make_rule(
        "r_ctx_exc",
        "4.9",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    // `context == Missing && !exclude_when(true) == Missing && false == false -> NotApplicable`.
    r.context = Some(Expr::SelfProp(PropId(404)));
    r.exclude_when = Some(Expr::Literal(LiteralValue::Bool(true)));
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );

    // `context == false && !exclude_when(Err) == Err -> Indeterminate` (`Err` доминирует!).
    r.context = Some(Expr::Literal(LiteralValue::Bool(false)));
    r.exclude_when = Some(Expr::Literal(LiteralValue::Int(7)));
    assert_eq!(
        evaluate_rule(&r, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn evaluate_rule_cross_depth_guard_enforced_inside_evaluator() {
    let mut ctx = base_ctx();
    let r = make_rule(
        "r_depth",
        "1.1",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let mut budget = EvalBudget::default();
    assert_eq!(
        evaluate_rule_with_budget(&r, EntityId(1), &ctx, MAX_CROSS_REF_DEPTH + 1, &mut budget)
            .status,
        ComplianceStatus::Indeterminate
    );

    // На границе `cross_depth == MAX_CROSS_REF_DEPTH` дальнейший `CrossRef` сразу даёт `Indeterminate`.
    ctx.insert_table(SmartTable {
        id: "t_depth_xref".into(),
        source_span: "Тест глубины".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::BoolDomain,
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Bool(true))],
            cell: CellValue::CrossRef("1.1".into()),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    ctx.insert_cross_ref_rule(r);
    let r_call = make_rule(
        "r_depth_call",
        "1.2",
        DeonticModality::Must,
        ClassId(1),
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_depth_xref".into(),
            args: vec![Expr::Literal(LiteralValue::Bool(true))],
            target_expr: Expr::Literal(LiteralValue::Int(0)),
            cmp: TableCmpOp::Eq,
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert_eq!(
        evaluate_rule_with_budget(&r_call, EntityId(1), &ctx, MAX_CROSS_REF_DEPTH, &mut budget)
            .status,
        ComplianceStatus::Indeterminate
    );
}

#[test]
fn map_context_multiple_rules_same_clause_id_and_via_relation_dedup() {
    let mk_clause_rule = |id: &str, class_id: ClassId, body: RuleBody| {
        make_rule(
            id,
            "5.4.2",
            DeonticModality::Must,
            class_id,
            Jurisdiction::By,
            body,
        )
    };
    let r_na = mk_clause_rule(
        "r_a",
        ClassId(99),
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_ok = mk_clause_rule(
        "r_b",
        ClassId(1),
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_human = mk_clause_rule(
        "r_b",
        ClassId(1),
        RuleBody::ManualCheck {
            instruction_ru: "Проверить".into(),
            required_evidence: vec![],
        },
    );
    let r_miss = mk_clause_rule(
        "r_a",
        ClassId(1),
        RuleBody::Assertion {
            target: Expr::SelfProp(PropId(404)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_fail = mk_clause_rule(
        "r_b",
        ClassId(1),
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_err = mk_clause_rule(
        "r_a",
        ClassId(1),
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Int(1)),
            alternatives: AlternativeCompliance::default(),
        },
    );

    let check_pair = |first: RuleIr, second: RuleIr, expected: ComplianceStatus| {
        let mut ctx = base_ctx();
        let pkg = RulePackageIr {
            schema_version: CORE_IR_SCHEMA_VERSION,
            document: DocumentMeta {
                doc_id: "multi-clause".into(),
                code: "Тест".into(),
                title_ru: "Несколько правил на один пункт".into(),
                references: vec![],
            },
            document_scope: DocumentScope {
                regulatory: reg_scope(Jurisdiction::By),
                facility_scope: None,
                subject_scope: None,
            },
            derived_properties: vec![],
            tables: vec![],
            rules: vec![first, second],
        };
        ctx.register_package(&pkg);
        let mut budget = EvalBudget::default();
        assert_eq!(
            ctx.eval_cross_ref(EntityId(1), "5.4.2", 1, &mut budget),
            EvalVal::Ok(expected)
        );
    };

    // Строгий порядок приоритетов:
    // `Indeterminate > NonCompliant > InsufficientInformation > HumanRequired > Compliant > NotApplicable`.
    check_pair(r_na, r_ok, ComplianceStatus::Compliant);
    check_pair(
        make_rule(
            "r_a",
            "5.4.2",
            DeonticModality::Must,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::Assertion {
                target: Expr::Literal(LiteralValue::Bool(true)),
                alternatives: AlternativeCompliance::default(),
            },
        ),
        r_human.clone(),
        ComplianceStatus::HumanRequired,
    );
    check_pair(
        r_miss.clone(),
        r_human,
        ComplianceStatus::InsufficientInformation,
    );
    check_pair(r_miss, r_fail.clone(), ComplianceStatus::NonCompliant);
    check_pair(r_err, r_fail, ComplianceStatus::Indeterminate);

    // `via_relation` дедуплицирует и сортирует связанные `EntityId` для детерминизма.
    let mut ctx_rel = base_ctx();
    let rel = RelationId(9);
    ctx_rel.insert_entity(EntityId(2), EntityRecord::new(ClassId(2)));
    ctx_rel.insert_entity(EntityId(3), EntityRecord::new(ClassId(2)));
    ctx_rel.insert_entity(
        EntityId(1),
        EntityRecord::new(ClassId(1))
            .with_relation(rel, vec![EntityId(3), EntityId(2), EntityId(3)]),
    );
    assert_eq!(
        ctx_rel.aggregate_entities(
            EntityId(1),
            &OntologyScope::for_class(ClassId(2)),
            Some(rel),
            AggregationScope::PerFederation,
        ),
        EvalVal::Ok(vec![EntityId(2), EntityId(3)])
    );
}

#[test]
fn in_set_consumes_one_budget_step_per_element() {
    let ctx = base_ctx();
    let expr = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Int(0))),
        values: vec![LiteralValue::Int(1); 100],
    };
    let mut budget = EvalBudget::new(20);
    assert_eq!(
        evaluate_expr_with_budget(&expr, EntityId(1), &HashMap::new(), &ctx, 1, &mut budget),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 20 })
    );
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn aggregate_group_by_full_k3_err_matrix() {
    let cls = ClassId(31);
    let (p_grp, p_flt, p_body) = (PropId(1), PropId(2), PropId(3));
    let mk_expr = |op: AggregateOp| Expr::Aggregate {
        op,
        var: "e".into(),
        target_scope: OntologyScope::for_class(cls),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_grp),
        filter: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: p_flt,
        })),
        body: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: p_body,
        })),
        result_unit: None,
    };
    let mk_rec = |g: EvalVal<RuntimeValue>, f: EvalVal<RuntimeValue>, b: EvalVal<RuntimeValue>| {
        EntityRecord::new(cls)
            .with_prop_val(p_grp, g)
            .with_prop_val(p_flt, f)
            .with_prop_val(p_body, b)
    };
    let ok_i = |n: i64| EvalVal::Ok(RuntimeValue::Int(n));
    let ok_b = |b: bool| EvalVal::Ok(RuntimeValue::Bool(b));

    // 1. `Any`: `filter == Missing`, `gprop == Some(1)`, `body == Ok(false)` -> `Missing` (НЕ `Ok(true)`).
    let mut ctx1 = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx1.insert_entity(EntityId(1), mk_rec(ok_i(1), EvalVal::Missing, ok_b(false)));
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::Any), EntityId(1), &ctx1),
        EvalVal::Missing
    );

    // 2. `Any`: все известные группы `Ok(true)` + сирота `(f=Missing, k=Missing, b=Ok(true))` -> `Ok(true)`.
    let mut ctx2 = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx2.insert_entity(EntityId(1), mk_rec(ok_i(1), ok_b(true), ok_b(true)));
    ctx2.insert_entity(
        EntityId(2),
        mk_rec(EvalVal::Missing, EvalVal::Missing, ok_b(true)),
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::Any), EntityId(1), &ctx2),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // 3. `Any`: `groups.is_empty()` + 1 элемент `(f=Ok(true), k=Missing, b=Ok(false))` -> `Ok(false)`.
    let mut ctx3 = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx3.insert_entity(
        EntityId(1),
        mk_rec(EvalVal::Missing, ok_b(true), ok_b(false)),
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::Any), EntityId(1), &ctx3),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // 4. `Any`: 2 провалившиеся группы + 1 сирота `b=true` -> `Ok(false)` (`must_rescue > orphan_true`),
    // а при добавлении 2-го сироты `b=true` -> `Missing`!
    let mut ctx4 = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx4.insert_entity(EntityId(1), mk_rec(ok_i(1), ok_b(true), ok_b(false)));
    ctx4.insert_entity(EntityId(2), mk_rec(ok_i(2), ok_b(true), ok_b(false)));
    ctx4.insert_entity(
        EntityId(3),
        mk_rec(EvalVal::Missing, ok_b(true), ok_b(true)),
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::Any), EntityId(1), &ctx4),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );
    ctx4.insert_entity(
        EntityId(4),
        mk_rec(EvalVal::Missing, EvalVal::Missing, ok_b(true)),
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::Any), EntityId(1), &ctx4),
        EvalVal::Missing
    );

    // 5. `Any` и `All`: при `filter == Missing` и `gprop == Err(...)` ошибка `Err` не теряется!
    let mut ctx5 = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx5.insert_entity(
        EntityId(1),
        mk_rec(
            EvalVal::Err(EvalError::External("сломан ключ группы".into())),
            EvalVal::Missing,
            ok_b(true),
        ),
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::Any), EntityId(1), &ctx5),
        EvalVal::Err(EvalError::External("сломан ключ группы".into()))
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::All), EntityId(1), &ctx5),
        EvalVal::Err(EvalError::External("сломан ключ группы".into()))
    );

    // 6. `All`: `filter == Ok(true), gprop == Missing, body == Ok(true)` -> `Ok(true)` (НЕ `Missing`).
    let mut ctx6 = MapEvalContext::new(sample_project(Jurisdiction::By), empty_site());
    ctx6.insert_entity(
        EntityId(1),
        mk_rec(EvalVal::Missing, ok_b(true), ok_b(true)),
    );
    assert_eq!(
        evaluate_expr(&mk_expr(AggregateOp::All), EntityId(1), &ctx6),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
fn in_range_checks_operand_invariants_even_when_missing() {
    let mut ctx = base_ctx();
    let bad_qty = RuntimeValue::Quantity {
        value: rat(1),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Second,
    };
    let near = near_limit_rational();
    let huge = RuntimeValue::Rational(&near * &near);
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(ClassId(1))
            .with_prop(PropId(10), bad_qty)
            .with_prop(PropId(11), huge),
    );
    let mk = |v: Expr, lo: Expr, hi: Expr| Expr::InRange {
        expr: Box::new(v),
        min: Box::new(lo),
        max: Box::new(hi),
        inclusive_min: true,
        inclusive_max: true,
    };

    // `v == Missing`, битый `lo` `(Length, Second)` -> `Err(Unit)` (НЕ `Missing`).
    assert_eq!(
        evaluate_expr(
            &mk(
                Expr::SelfProp(PropId(404)),
                Expr::SelfProp(PropId(10)),
                Expr::Literal(LiteralValue::Int(10)),
            ),
            EntityId(2),
            &ctx,
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );

    // `v == Missing`, переполненный по битности `hi` -> `Err(RationalBitLimitExceeded)` (НЕ `Missing`).
    assert_eq!(
        evaluate_expr(
            &mk(
                Expr::SelfProp(PropId(404)),
                Expr::Literal(LiteralValue::Int(1)),
                Expr::SelfProp(PropId(11)),
            ),
            EntityId(2),
            &ctx,
        ),
        EvalVal::Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    );

    // Битый `v` при `lo == Missing, hi == Missing` -> `Err(Unit)` (НЕ `Missing`).
    assert_eq!(
        evaluate_expr(
            &mk(
                Expr::SelfProp(PropId(10)),
                Expr::SelfProp(PropId(404)),
                Expr::SelfProp(PropId(405)),
            ),
            EntityId(2),
            &ctx,
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );

    // `5 >= 10` (`false`), но `hi` битый -> `Err` доминирует над `false`!
    assert_eq!(
        evaluate_expr(
            &mk(
                Expr::Literal(LiteralValue::Int(5)),
                Expr::Literal(LiteralValue::Int(10)),
                Expr::SelfProp(PropId(10)),
            ),
            EntityId(2),
            &ctx,
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Length,
            to: PhysicalQuantity::Time,
        }))
    );
}

#[test]
fn in_set_zero_alloc_large_strings_enums_quantities_and_corrupted_literals() {
    let ctx = base_ctx();
    let big_s = "А".repeat(200); // 400 байт UTF-8 <= MAX_TEXT_FIELD_LEN (512)
    let other_s = "Б".repeat(200);
    let big_e = "E".repeat(200); // 200 байт <= MAX_IDENTIFIER_LEN (256)

    // Большие `String` (совпадение и промах).
    let set_str_hit = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::String(big_s.clone()))),
        values: vec![
            LiteralValue::String(other_s.clone()),
            LiteralValue::String(big_s.clone()),
        ],
    };
    let set_str_miss = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::String(big_s))),
        values: vec![LiteralValue::String(other_s)],
    };
    assert_eq!(
        evaluate_expr(&set_str_hit, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    assert_eq!(
        evaluate_expr(&set_str_miss, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // Большой `Enum` + `Quantity` в канонической и неканонической единицах + `Int`/`Rational`.
    let set_enum = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Enum(big_e.clone()))),
        values: vec![LiteralValue::Enum("X".into()), LiteralValue::Enum(big_e)],
    };
    assert_eq!(
        evaluate_expr(&set_enum, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    let set_qty_mix = Expr::InSet {
        expr: Box::new(lit_qty(rat(2), UnitOfMeasure::Meter)),
        values: vec![
            LiteralValue::Quantity {
                value: rat(1),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            },
            LiteralValue::Quantity {
                value: rat(2_000),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Millimeter,
            },
        ],
    };
    assert_eq!(
        evaluate_expr(&set_qty_mix, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    let set_int_rat = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Int(2))),
        values: vec![LiteralValue::Rational(frac(4, 2))],
    };
    assert_eq!(
        evaluate_expr(&set_int_rat, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // Битые литералы (`Enum("")`, раздутый `Rational`) дают `Err` даже после совпадения.
    let bad_enum = Expr::InSet {
        expr: Box::new(Expr::Literal(LiteralValue::Enum("A".into()))),
        values: vec![
            LiteralValue::Enum("A".into()),
            LiteralValue::Enum(String::new()),
        ],
    };
    assert!(matches!(
        evaluate_expr(&bad_enum, EntityId(1), &ctx),
        EvalVal::Err(EvalError::External(_))
    ));
    let near = near_limit_rational();
    let bad_rat = Expr::InSet {
        expr: Box::new(Expr::SelfProp(PropId(404))),
        values: vec![LiteralValue::Rational(&near * &near)],
    };
    assert_eq!(
        evaluate_expr(&bad_rat, EntityId(1), &ctx),
        EvalVal::Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    );
}

#[test]
fn eval_error_sanitizes_crlf_and_truncates_identifiers() {
    let mut ctx = base_ctx();
    let dirty = format!("bad\r\nid\t{}", "x".repeat(400));

    // 1. `UnboundVariable`.
    let res_var = evaluate_expr(
        &Expr::VarProp {
            var: dirty.clone(),
            prop: PropId(1),
        },
        EntityId(1),
        &ctx,
    );
    assert!(matches!(
        &res_var,
        EvalVal::Err(EvalError::UnboundVariable(s))
            if s.len() <= MAX_IDENTIFIER_LEN
                && !s.contains('\r')
                && !s.contains('\n')
                && !s.contains('\t')
                && s.starts_with("bad  id ")
    ));

    // 2. `UnknownTable`.
    let res_unk = evaluate_expr(
        &Expr::TableLookup {
            table_id: dirty.clone(),
            args: vec![],
        },
        EntityId(1),
        &ctx,
    );
    assert!(matches!(
        &res_unk,
        EvalVal::Err(EvalError::UnknownTable(s))
            if s.len() <= MAX_IDENTIFIER_LEN && !s.contains('\r') && !s.contains('\n')
    ));

    // 3. `NonScalarTableLookup`.
    ctx.insert_table(SmartTable {
        id: dirty.clone(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "k".into(),
            domain: TableDomain::BoolDomain,
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Bool(true))],
            cell: CellValue::Prohibited,
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    let res_ns = evaluate_expr(
        &Expr::TableLookup {
            table_id: dirty.clone(),
            args: vec![Expr::Literal(LiteralValue::Bool(true))],
        },
        EntityId(1),
        &ctx,
    );
    assert!(matches!(
        &res_ns,
        EvalVal::Err(EvalError::NonScalarTableLookup(s))
            if s.len() <= MAX_IDENTIFIER_LEN && !s.contains('\r') && !s.contains('\n')
    ));

    // 4. `eval_cross_ref` при отсутствующем правиле.
    let mut budget = EvalBudget::default();
    let res_xr = ctx.eval_cross_ref(EntityId(1), &dirty, 1, &mut budget);
    assert!(matches!(
        &res_xr,
        EvalVal::Err(EvalError::External(msg))
            if msg.contains("bad  id ")
                && !msg.contains('\r')
                && !msg.contains('\n')
                && !msg.contains('\t')
                && msg.len() <= MAX_IDENTIFIER_LEN + 128
    ));
}

#[test]
fn evaluate_rule_facility_subject_k3_and_table_check_missing_alternatives() {
    /// Обёртка `EvalContext`, возвращающая `Err` из `matches_subject_scope` для проверки `K_3 + Err`.
    struct ErrSubjectCtx<'a>(&'a MapEvalContext);

    impl EvalContext for ErrSubjectCtx<'_> {
        fn get_prop(&self, entity: EntityId, prop: PropId) -> EvalVal<RuntimeValue> {
            self.0.get_prop(entity, prop)
        }
        fn entity_class(&self, entity: EntityId) -> EvalVal<ClassId> {
            self.0.entity_class(entity)
        }
        fn has_class(&self, entity: EntityId, class_id: ClassId) -> EvalVal<bool> {
            self.0.has_class(entity, class_id)
        }
        fn has_role(&self, entity: EntityId, role_id: RoleId) -> EvalVal<bool> {
            self.0.has_role(entity, role_id)
        }
        fn matches_subject_scope(&self, _: EntityId, _: &OntologyScope) -> EvalVal<bool> {
            EvalVal::Err(EvalError::External("сбой subject_scope".into()))
        }
        fn matches_facility_scope(&self, scope: &OntologyScope) -> EvalVal<bool> {
            self.0.matches_facility_scope(scope)
        }
        fn related_entities(&self, e: EntityId, r: RelationId) -> EvalVal<Vec<EntityId>> {
            self.0.related_entities(e, r)
        }
        fn aggregate_entities(
            &self,
            e: EntityId,
            ts: &OntologyScope,
            vr: Option<RelationId>,
            sc: AggregationScope,
        ) -> EvalVal<Vec<EntityId>> {
            self.0.aggregate_entities(e, ts, vr, sc)
        }
        fn eval_spatial(
            &self,
            e: EntityId,
            p: SpatialPredicateKind,
            l: SpatialLocality,
            ts: Option<&OntologyScope>,
            params: &[(String, RuntimeValue)],
        ) -> EvalVal<RuntimeValue> {
            self.0.eval_spatial(e, p, l, ts, params)
        }
        fn get_table(&self, table_id: &str) -> Option<&SmartTable> {
            self.0.get_table(table_id)
        }
        fn ontology_closure(&self) -> Option<&OntologyClosure> {
            self.0.ontology_closure()
        }
        fn eval_cross_ref(
            &self,
            e: EntityId,
            cid: &str,
            d: usize,
            b: &mut EvalBudget,
        ) -> EvalVal<ComplianceStatus> {
            self.0.eval_cross_ref(e, cid, d, b)
        }
        fn project_context(&self) -> &ProjectContextData {
            self.0.project_context()
        }
        fn site_context(&self) -> &SiteContextData {
            self.0.site_context()
        }
    }

    // 1. `facility_scope == Missing` && `subject_scope == Ok(false)` -> `NotApplicable`.
    let mut ctx = base_ctx();
    let mut r_scope = make_rule(
        "r_fs_ss",
        "4.2",
        DeonticModality::Must,
        ClassId(99), // у EntityId(1) класс ClassId(1) -> subject_scope == Ok(false)
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(true)),
            alternatives: AlternativeCompliance::default(),
        },
    );
    r_scope.selector.facility_scope = Some(OntologyScope::for_class(ClassId(50)));
    assert_eq!(
        evaluate_rule(&r_scope, EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );

    // 2. `facility_scope == Missing` && `subject_scope == Err` -> `Indeterminate`.
    let err_ctx = ErrSubjectCtx(&ctx);
    assert_eq!(
        evaluate_rule(&r_scope, EntityId(1), &err_ctx).status,
        ComplianceStatus::Indeterminate
    );
    // И `facility_scope == Ok(false)` && `subject_scope == Err` -> `Indeterminate` (`Err` доминирует).
    ctx.insert_entity(EntityId(51), EntityRecord::new(ClassId(51)));
    let ctx_fac_false = ctx.clone().with_facility_entity(EntityId(51));
    assert_eq!(
        evaluate_rule(&r_scope, EntityId(1), &ErrSubjectCtx(&ctx_fac_false)).status,
        ComplianceStatus::Indeterminate
    );

    // 3. `TableCheck` при `eval_table_call == Missing` + `alternatives` (`true`, `Err`, `false`).
    ctx.insert_table(SmartTable {
        id: "t_alt_miss".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(10)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    });
    let mk_tc = |alt: Expr| {
        make_rule(
            "r_tc_miss",
            "8.3",
            DeonticModality::Must,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::TableCheck {
                table_id: "t_alt_miss".into(),
                args: vec![Expr::SelfProp(PropId(404))], // Missing аргумент таблицы
                target_expr: Expr::Literal(LiteralValue::Int(10)),
                cmp: TableCmpOp::Le,
                alternatives: AlternativeCompliance {
                    branches: vec![alt],
                    allowed_substantiations: vec![],
                },
            },
        )
    };
    assert_eq!(
        evaluate_rule(
            &mk_tc(Expr::Literal(LiteralValue::Bool(true))),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(
            &mk_tc(Expr::Literal(LiteralValue::Int(7))),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::Indeterminate
    );
    assert_eq!(
        evaluate_rule(
            &mk_tc(Expr::Literal(LiteralValue::Bool(false))),
            EntityId(1),
            &ctx
        )
        .status,
        ComplianceStatus::InsufficientInformation
    );
}

#[test]
fn aggregate_sum_empty_selection_without_unit_returns_int_zero() {
    let ctx = base_ctx();
    let empty_sum = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "e".into(),
        target_scope: OntologyScope::for_class(ClassId(999)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: PropId(1),
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&empty_sum, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(0))
    );
}

#[test]
fn evaluate_rule_may_modality_with_alternatives_strict_k3_err() {
    let ctx = base_ctx();
    let mk_may = |primary: Expr, alt: Expr| {
        make_rule(
            "r_may_alt",
            "6.1",
            DeonticModality::May,
            ClassId(1),
            Jurisdiction::By,
            RuleBody::Assertion {
                target: primary,
                alternatives: AlternativeCompliance {
                    branches: vec![alt],
                    allowed_substantiations: vec![],
                },
            },
        )
    };
    let t = Expr::Literal(LiteralValue::Bool(true));
    let f = Expr::Literal(LiteralValue::Bool(false));
    let miss = Expr::SelfProp(PropId(404));
    let div_zero = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Div,
            Expr::Literal(LiteralValue::Int(1)),
            Expr::Literal(LiteralValue::Int(0)),
        ),
        Expr::Literal(LiteralValue::Int(0)),
    );

    // (a) `primary == Ok(false), alt == Ok(true)` -> `Compliant`.
    assert_eq!(
        evaluate_rule(&mk_may(f.clone(), t.clone()), EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
    // (b) `primary == Ok(false), alt == Missing` -> `InsufficientInformation`.
    assert_eq!(
        evaluate_rule(&mk_may(f.clone(), miss.clone()), EntityId(1), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
    // (c) `primary == Ok(true | false), alt == Err(DivByZero)` -> `Indeterminate` (`Err` не глотается).
    assert_eq!(
        evaluate_rule(&mk_may(t.clone(), div_zero.clone()), EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    assert_eq!(
        evaluate_rule(&mk_may(f.clone(), div_zero), EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    // Контроль: `Ok(false) || Ok(false)` -> `NotApplicable`, `Ok(true) || Missing` -> `Compliant`.
    assert_eq!(
        evaluate_rule(&mk_may(f.clone(), f), EntityId(1), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    assert_eq!(
        evaluate_rule(&mk_may(t, miss), EntityId(1), &ctx).status,
        ComplianceStatus::Compliant
    );
}

#[test]
fn aggregate_sum_empty_selection_temperature_unit_fails_closed() {
    let ctx = base_ctx();
    let mk_empty_sum = |result_unit| Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "e".into(),
        target_scope: OntologyScope::for_class(ClassId(999)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "e".into(),
            prop: PropId(1),
        })),
        result_unit,
    };

    // Аффинные шкалы абсолютной температуры запрещены в `Sum` даже на пустой выборке.
    for temp_u in [
        UnitOfMeasure::Celsius,
        UnitOfMeasure::Fahrenheit,
        UnitOfMeasure::Kelvin,
    ] {
        assert_eq!(
            evaluate_expr(&mk_empty_sum(Some(temp_u)), EntityId(1), &ctx),
            EvalVal::Err(EvalError::InvalidTemperatureOp("sum"))
        );
    }

    // Разность температур (`TemperatureDelta`) аддитивна: пустая сумма равна `0 ΔK`.
    assert_eq!(
        evaluate_expr(
            &mk_empty_sum(Some(UnitOfMeasure::KelvinDelta)),
            EntityId(1),
            &ctx
        ),
        EvalVal::Ok(RuntimeValue::quantity(rat(0), UnitOfMeasure::KelvinDelta))
    );
}

#[test]
fn aggregate_nested_var_env_outer_inner_and_shadowing() {
    let mut ctx = base_ctx();
    ctx.insert_entity(
        EntityId(101),
        EntityRecord::new(ClassId(10)).with_prop(PropId(1), RuntimeValue::Int(10)),
    );
    ctx.insert_entity(
        EntityId(102),
        EntityRecord::new(ClassId(10)).with_prop(PropId(1), RuntimeValue::Int(20)),
    );
    ctx.insert_entity(
        EntityId(201),
        EntityRecord::new(ClassId(20))
            .with_prop(PropId(1), RuntimeValue::Int(100))
            .with_prop(PropId(2), RuntimeValue::Int(3)),
    );
    ctx.insert_entity(
        EntityId(202),
        EntityRecord::new(ClassId(20))
            .with_prop(PropId(1), RuntimeValue::Int(200))
            .with_prop(PropId(2), RuntimeValue::Int(5)),
    );

    let sum_over = |class_id: ClassId, var: &str, body: Expr| Expr::Aggregate {
        op: AggregateOp::Sum,
        var: var.to_owned(),
        target_scope: OntologyScope::for_class(class_id),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(body)),
        result_unit: None,
    };

    // 1. Вложенные агрегаты с разными переменными (`x` и `y`): `(10+3)+(10+5)+(20+3)+(20+5) == 76`.
    let nested_distinct = sum_over(
        ClassId(10),
        "x",
        sum_over(
            ClassId(20),
            "y",
            bin(
                BinaryOp::Add,
                Expr::VarProp {
                    var: "x".into(),
                    prop: PropId(1),
                },
                Expr::VarProp {
                    var: "y".into(),
                    prop: PropId(2),
                },
            ),
        ),
    );
    assert_eq!(
        evaluate_expr(&nested_distinct, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(76))
    );

    // 2. Затенение переменной `x` во внутреннем `Aggregate` с восстановлением внешней `x` после него:
    // для 101: `(100 + 200) + 10 = 310`; для 102: `(100 + 200) + 20 = 320`; сумма = `630`.
    let nested_shadow = sum_over(
        ClassId(10),
        "x",
        bin(
            BinaryOp::Add,
            sum_over(
                ClassId(20),
                "x",
                Expr::VarProp {
                    var: "x".into(),
                    prop: PropId(1),
                },
            ),
            Expr::VarProp {
                var: "x".into(),
                prop: PropId(1),
            },
        ),
    );
    assert_eq!(
        evaluate_expr(&nested_shadow, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(630))
    );

    // 3. Цепочка `VarEnv::Bind` поверх внешней `VarEnv::Map` с затенением `x` и чтением `ext`.
    let mut ext_vars = HashMap::new();
    ext_vars.insert("ext".to_owned(), EntityId(101));
    ext_vars.insert("x".to_owned(), EntityId(102));
    let map_plus_bind = bin(
        BinaryOp::Add,
        sum_over(
            ClassId(20),
            "x",
            bin(
                BinaryOp::Add,
                Expr::VarProp {
                    var: "x".into(),
                    prop: PropId(2),
                },
                Expr::VarProp {
                    var: "ext".into(),
                    prop: PropId(1),
                },
            ),
        ),
        Expr::VarProp {
            var: "x".into(),
            prop: PropId(1),
        },
    );
    assert_eq!(
        evaluate_expr_with_vars(&map_plus_bind, EntityId(1), &ext_vars, &ctx, 1),
        EvalVal::Ok(RuntimeValue::Int(48))
    );
}

// ============================================================================
// Группа E2: регрессия PR 2B-2 Wave 2 (I9 group_by, канонизация, K_3, OOM/DoS)
// ============================================================================

/// Возводит `2` в степень `exp` в `ExactRational` бинарным возведением в степень.
fn pow2_rational(mut exp: u32) -> ExactRational {
    let mut base = rat(2);
    let mut acc = rat(1);
    while exp > 0 {
        if exp & 1 == 1 {
            acc = &acc * &base;
        }
        exp >>= 1;
        if exp > 0 {
            base = &base * &base;
        }
    }
    acc
}

/// Строит глубокое дерево сложений из `n` слагаемых `1 + 1 + ...` для проверки раннего выхода по `Err`.
fn wide_add_chain(n: usize) -> Expr {
    let mut e = Expr::Literal(LiteralValue::Int(1));
    for _ in 0..n {
        e = bin(BinaryOp::Add, e, Expr::Literal(LiteralValue::Int(1)));
    }
    e
}

#[test]
#[allow(clippy::expect_used)]
fn group_by_numeric_equivalence_with_typecheck_and_derived_layers() {
    // Строим реальный T-Box, который проходит `typecheck_package`, а `evaluate_derived_layers`
    // записывает на `e1..e4` разные варианты `RuntimeValue` одного безразмерного значения `1`:
    // `Int(1)`, `Rational(1/1)`, `Quantity(100%, Dimensionless)`, `Quantity(1000‰, Slope)`.
    let mut g = OntologyGraph::with_upper_ontology();
    let space = g.root_class_id(UpperRootKind::Space).expect("Space");
    let (p_mode, p_flag, p_grp) = (PropId(950), PropId(951), PropId(952));
    for (id, code, label, vt, derived) in [
        (
            p_mode,
            "grp_mode_t",
            "Режим",
            PropertyType::ScalarInt,
            false,
        ),
        (
            p_flag,
            "grp_flag_t",
            "Флаг",
            PropertyType::ScalarBool,
            false,
        ),
        (
            p_grp,
            "grp_key_t",
            "Ключ группы",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Dimensionless,
                canonical_unit: UnitOfMeasure::Ratio,
            },
            true,
        ),
    ] {
        g.add_property_unchecked(PropertyDefinition {
            id,
            code: code.into(),
            label_ru: label.into(),
            value_type: vt,
            measurement_method: None,
            jurisdiction_profile: JurisdictionProfile::Global,
            owner_class: Some(space),
            is_derived: derived,
            external_uris: vec![],
            deprecated: false,
        });
    }
    let closure = OntologyClosure::build_from_graph(&g).expect("closure");

    // `if mode == 1 then 1 else if mode == 2 then 100% else if mode == 3 then 1/1 else 1000‰`.
    let grp_expr = Expr::If {
        cond: Box::new(bin(
            BinaryOp::Eq,
            Expr::SelfProp(p_mode),
            Expr::Literal(LiteralValue::Int(1)),
        )),
        then_branch: Box::new(Expr::Literal(LiteralValue::Int(1))),
        else_branch: Box::new(Expr::If {
            cond: Box::new(bin(
                BinaryOp::Eq,
                Expr::SelfProp(p_mode),
                Expr::Literal(LiteralValue::Int(2)),
            )),
            then_branch: Box::new(lit_qty(rat(100), UnitOfMeasure::Percent)),
            else_branch: Box::new(Expr::If {
                cond: Box::new(bin(
                    BinaryOp::Eq,
                    Expr::SelfProp(p_mode),
                    Expr::Literal(LiteralValue::Int(3)),
                )),
                then_branch: Box::new(Expr::Literal(LiteralValue::Rational(frac(2, 2)))),
                else_branch: Box::new(Expr::Literal(LiteralValue::Quantity {
                    value: rat(1000),
                    quantity: PhysicalQuantity::Slope,
                    unit: UnitOfMeasure::Permille,
                })),
            }),
        }),
    };
    let agg_any = Expr::Aggregate {
        op: AggregateOp::Any,
        var: "x".into(),
        target_scope: OntologyScope::for_class(space),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_grp),
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "x".into(),
            prop: p_flag,
        })),
        result_unit: None,
    };
    let derived = vec![DerivedPropertyDef {
        prop_id: p_grp,
        owner_scope: OntologyScope::for_class(space),
        layer: 1,
        depends_on: vec![p_mode],
        expr: grp_expr,
        source_span: "L1".into(),
    }];
    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "grp-eq-test".into(),
            code: "Тест".into(),
            title_ru: "Тест эквивалентности ключей group_by".into(),
            references: vec![],
        },
        document_scope: DocumentScope {
            regulatory: reg_scope(Jurisdiction::By),
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(space)),
        },
        tables: vec![],
        derived_properties: derived.clone(),
        rules: vec![make_rule(
            "r_grp_eq",
            "1.1",
            DeonticModality::Must,
            space,
            Jurisdiction::By,
            RuleBody::Assertion {
                target: agg_any.clone(),
                alternatives: AlternativeCompliance::default(),
            },
        )],
    };
    // 1. Тайпчекер пакета обязан принять пакет без единой ошибки.
    assert!(
        typecheck_package(&pkg, &g, &closure).is_ok(),
        "пакет с Expr::If и group_by должен проходить typecheck_package"
    );

    // 2. Вычисляем производный ключ и проверяем, что все 4 сущности попали в ОДНУ группу (I9).
    let mut ctx =
        MapEvalContext::new(sample_project(Jurisdiction::By), empty_site()).with_closure(closure);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(space)
            .with_prop(p_mode, RuntimeValue::Int(1))
            .with_prop(p_flag, RuntimeValue::Bool(true)),
    );
    for (idx, mode_v) in [(2u32, 2i64), (3, 3), (4, 4)] {
        ctx.insert_entity(
            EntityId(idx),
            EntityRecord::new(space)
                .with_prop(p_mode, RuntimeValue::Int(mode_v))
                .with_prop(p_flag, RuntimeValue::Bool(false)),
        );
    }
    ctx.evaluate_derived_layers(&derived);
    assert_eq!(
        evaluate_expr(&agg_any, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );

    // 3. Также `Int(2)` и `Quantity(2, Count, Piece)` в одном `group_by` дают одну группу.
    let mut ctx_cnt = base_ctx();
    let (p_cnt, p_ok) = (PropId(77), PropId(78));
    ctx_cnt.insert_entity(
        EntityId(10),
        EntityRecord::new(ClassId(5))
            .with_prop(p_cnt, RuntimeValue::Int(2))
            .with_prop(p_ok, RuntimeValue::Bool(true)),
    );
    ctx_cnt.insert_entity(
        EntityId(11),
        EntityRecord::new(ClassId(5))
            .with_prop(p_cnt, RuntimeValue::quantity(rat(2), UnitOfMeasure::Piece))
            .with_prop(p_ok, RuntimeValue::Bool(false)),
    );
    let agg_cnt = Expr::Aggregate {
        op: AggregateOp::Any,
        var: "c".into(),
        target_scope: OntologyScope::for_class(ClassId(5)),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: Some(p_cnt),
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "c".into(),
            prop: p_ok,
        })),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&agg_cnt, EntityId(10), &ctx_cnt),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
fn validate_literal_rt_canonical_unit_bit_limit_in_literal_and_in_set() {
    let ctx = base_ctx();
    // 2^16380 имеет 16381 бит (≤ 16384 в `Kilometer`), но ×1000 в `Meter` даёт 16391 бит (> 16384).
    let huge_km = LiteralValue::Quantity {
        value: pow2_rational(16_380),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Kilometer,
    };
    assert!(matches!(
        evaluate_expr(&Expr::Literal(huge_km.clone()), EntityId(1), &ctx),
        EvalVal::Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS
        })
    ));

    // Монотонность `K_3 + Err` в `InSet`: и при `Missing`, и при `Ok(1 m)` — единый `Err`.
    let in_set_missing = Expr::InSet {
        expr: Box::new(Expr::SelfProp(PropId(999))),
        values: vec![huge_km.clone()],
    };
    assert!(matches!(
        evaluate_expr(&in_set_missing, EntityId(1), &ctx),
        EvalVal::Err(EvalError::RationalBitLimitExceeded { .. })
    ));
    let in_set_ok = Expr::InSet {
        expr: Box::new(lit_qty(rat(1), UnitOfMeasure::Meter)),
        values: vec![huge_km],
    };
    assert!(matches!(
        evaluate_expr(&in_set_ok, EntityId(1), &ctx),
        EvalVal::Err(EvalError::RationalBitLimitExceeded { .. })
    ));
}

#[test]
#[allow(clippy::expect_used)]
fn map_context_via_relation_with_container_scope_monotonic_k3() {
    let mut ctx = base_ctx();
    let (c_room, c_door, c_wall) = (ClassId(1), ClassId(2), ClassId(3));
    let rel = RelationId(10);
    let (s1, s2) = (EntityId(100), EntityId(200));

    // 1. Пустые связи → `Ok([])` даже при `self.storey == None` (монотонно в `K_3`).
    ctx.insert_entity(EntityId(1), EntityRecord::new(c_room));
    assert_eq!(
        ctx.aggregate_entities(
            EntityId(1),
            &OntologyScope::for_class(c_door),
            Some(rel),
            AggregationScope::PerStorey
        ),
        EvalVal::Ok(vec![])
    );

    // 2. Непустые связи при `self.storey == None` → `Missing` (Fail-Closed).
    let mut d1 = EntityRecord::new(c_door);
    d1.storey = Some(s1);
    let mut d2 = EntityRecord::new(c_door);
    d2.storey = Some(s2);
    let w_no_storey = EntityRecord::new(c_wall); // не подходит по `target_scope`, `storey == None`
    ctx.insert_entity(EntityId(10), d1);
    ctx.insert_entity(EntityId(11), d2);
    ctx.insert_entity(EntityId(12), w_no_storey);
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(c_room)
            .with_relation(rel, vec![EntityId(10), EntityId(11), EntityId(12)]),
    );
    assert_eq!(
        ctx.aggregate_entities(
            EntityId(2),
            &OntologyScope::for_class(c_door),
            Some(rel),
            AggregationScope::PerStorey
        ),
        EvalVal::Missing
    );

    // 3. После заполнения `self.storey = Some(s1)` отбирается только `d1` (неподходящий `w` с `None` не мешает).
    ctx.entities.get_mut(&EntityId(2)).expect("e2").storey = Some(s1);
    assert_eq!(
        ctx.aggregate_entities(
            EntityId(2),
            &OntologyScope::for_class(c_door),
            Some(rel),
            AggregationScope::PerStorey
        ),
        EvalVal::Ok(vec![EntityId(10)])
    );

    // 4. Если подходящая по `target_scope` связанная дверь `d3` имеет `storey == None` → `Missing`!
    ctx.insert_entity(EntityId(13), EntityRecord::new(c_door));
    ctx.entities
        .get_mut(&EntityId(2))
        .expect("e2")
        .relations
        .insert(rel, vec![EntityId(10), EntityId(13)]);
    assert_eq!(
        ctx.aggregate_entities(
            EntityId(2),
            &OntologyScope::for_class(c_door),
            Some(rel),
            AggregationScope::PerStorey
        ),
        EvalVal::Missing
    );
}

#[test]
fn eval_table_call_wrong_arity_before_missing_arg_and_stack_buf() {
    let mut ctx = base_ctx();
    let tbl = SmartTable {
        id: "t_two_axes".into(),
        source_span: "Тест".into(),
        axes: vec![
            TableAxis {
                name: "a".into(),
                match_mode: AxisMatchMode::Exact,
                domain: TableDomain::IntRange { min: 0, max: 10 },
                unit: None,
            },
            TableAxis {
                name: "b".into(),
                match_mode: AxisMatchMode::Exact,
                domain: TableDomain::IntRange { min: 0, max: 10 },
                unit: None,
            },
        ],
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        interpolation: InterpolationMode::ExactMatch,
        entries: vec![TableEntry {
            keys: vec![
                AxisKey::Exact(LiteralValue::Int(1)),
                AxisKey::Exact(LiteralValue::Int(2)),
            ],
            cell: CellValue::Value(LiteralValue::Int(42)),
        }],
        modifiers: vec![],
        modifier_policy: ModifierPolicy::Cumulative,
    };
    ctx.insert_table(tbl);

    // 1 аргумент вместо 2, причём аргумент сам `Missing`: обязана вернуться `WrongTableArity`, не `Missing`!
    let wrong_arity = Expr::TableLookup {
        table_id: "t_two_axes".into(),
        args: vec![Expr::SelfProp(PropId(999))],
    };
    assert_eq!(
        evaluate_expr(&wrong_arity, EntityId(1), &ctx),
        EvalVal::Err(EvalError::WrongTableArity {
            table_id: "t_two_axes".into(),
            expected: 2,
            actual: 1,
        })
    );

    // 2 аргумента: `arg0 == Missing`, `arg1 == DivByZero` → `Err` доминирует над `Missing`.
    let miss_then_err = Expr::TableLookup {
        table_id: "t_two_axes".into(),
        args: vec![
            Expr::SelfProp(PropId(999)),
            bin(
                BinaryOp::Div,
                Expr::Literal(LiteralValue::Int(1)),
                Expr::Literal(LiteralValue::Int(0)),
            ),
        ],
    };
    assert_eq!(
        evaluate_expr(&miss_then_err, EntityId(1), &ctx),
        EvalVal::Err(EvalError::DivisionByZero)
    );

    // Валидный вызов со стековым буфером возвращает 42.
    let ok_call = Expr::TableLookup {
        table_id: "t_two_axes".into(),
        args: vec![
            Expr::Literal(LiteralValue::Int(1)),
            Expr::Literal(LiteralValue::Int(2)),
        ],
    };
    assert_eq!(
        evaluate_expr(&ok_call, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Int(42))
    );
}

#[test]
fn spatial_call_checks_param_invariants_and_budget_cap() {
    let mut ctx = base_ctx();
    let p_bad = PropId(1);
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(ClassId(1)).with_prop(
            p_bad,
            RuntimeValue::Quantity {
                value: rat(5),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Kilogram,
            },
        ),
    );
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Ok(RuntimeValue::quantity(rat(15), UnitOfMeasure::Meter)),
    );

    // Даже после `Missing` в первом параметре повреждённый второй параметр обязан вернуть `Err`.
    let sp = Expr::SpatialCall {
        predicate: SpatialPredicateKind::EgressExitDispersal,
        locality: SpatialLocality::LocalTile { halo_mm: 1_000 },
        target_scope: None,
        params: vec![
            ("missing_p".into(), Expr::SelfProp(PropId(999))),
            ("corrupted_p".into(), Expr::SelfProp(p_bad)),
        ],
    };
    assert!(matches!(
        evaluate_expr(&sp, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities { .. }))
    ));

    // Ограниченный бюджет на большом списке параметров не вызывает OOM и возвращает `EvalBudgetExceeded`.
    let big_sp = Expr::SpatialCall {
        predicate: SpatialPredicateKind::EgressExitDispersal,
        locality: SpatialLocality::LocalTile { halo_mm: 1_000 },
        target_scope: None,
        params: (0..20)
            .map(|i| (format!("p{i}"), Expr::Literal(LiteralValue::Int(1))))
            .collect(),
    };
    let mut budget = EvalBudget::new(3);
    assert!(matches!(
        evaluate_expr_with_budget(&big_sp, EntityId(1), &HashMap::new(), &ctx, 1, &mut budget),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 3 })
    ));
}

#[test]
fn project_latitude_and_site_neighbor_bit_limit_and_budget() {
    // 1. Переполненная `latitude_deg` (> 16384 бит) -> `RationalBitLimitExceeded`.
    let mut proj = sample_project(Jurisdiction::By);
    proj.latitude_deg = pow2_rational(16_400);
    let ctx_lat = MapEvalContext::new(proj, empty_site());
    assert!(matches!(
        evaluate_expr(
            &Expr::ProjectField(ProjectContextField::LatitudeDeg),
            EntityId(1),
            &ctx_lat
        ),
        EvalVal::Err(EvalError::RationalBitLimitExceeded { .. })
    ));

    // 2. Переполненная `distance_m` у ВТОРОГО (не-минимального) соседа -> `RationalBitLimitExceeded`.
    let site_bad = SiteContextData {
        site_id: "S-1".into(),
        neighbors: vec![
            NeighborBuildingInfo {
                building_id: "n1".into(),
                fire_resistance_degree: "II".into(),
                fire_hazard_class: "С0".into(),
                height_m: rat(18),
                distance_m: rat(10),
            },
            NeighborBuildingInfo {
                building_id: "n2".into(),
                fire_resistance_degree: "II".into(),
                fire_hazard_class: "С0".into(),
                height_m: rat(18),
                distance_m: pow2_rational(16_400),
            },
        ],
        has_fire_lanes: true,
        has_shading_buildings: false,
    };
    let ctx_site = MapEvalContext::new(sample_project(Jurisdiction::By), site_bad);
    assert!(matches!(
        evaluate_expr(
            &Expr::SiteField(SiteContextField::MinNeighborDistanceM),
            EntityId(1),
            &ctx_site
        ),
        EvalVal::Err(EvalError::RationalBitLimitExceeded { .. })
    ));

    // 3. Бюджет списывает `neighbors.len() / 64`: на 256 соседях бюджет 3 (1 на узел + 4 > 3) исчерпывается.
    let site_many = SiteContextData {
        site_id: "S-256".into(),
        neighbors: (0..256)
            .map(|i| NeighborBuildingInfo {
                building_id: format!("n{i}"),
                fire_resistance_degree: "II".into(),
                fire_hazard_class: "С0".into(),
                height_m: rat(18),
                distance_m: rat(10),
            })
            .collect(),
        has_fire_lanes: true,
        has_shading_buildings: false,
    };
    let ctx_many = MapEvalContext::new(sample_project(Jurisdiction::By), site_many);
    let mut b = EvalBudget::new(3);
    assert!(matches!(
        evaluate_expr_with_budget(
            &Expr::SiteField(SiteContextField::MinNeighborDistanceM),
            EntityId(1),
            &HashMap::new(),
            &ctx_many,
            1,
            &mut b
        ),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 3 })
    ));
}

#[test]
fn aggregate_header_validated_before_entities_and_sum_result_unit_checked() {
    let mut ctx = base_ctx();
    let c_room = ClassId(1);
    let (p_mass, p_int, p_len) = (PropId(1), PropId(2), PropId(3));
    // Сущность без `storey` — `aggregate_entities(PerStorey)` вернула бы `Missing`, но ошибки заголовка первичны!
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(c_room)
            .with_prop(
                p_mass,
                RuntimeValue::quantity(rat(5), UnitOfMeasure::Kilogram),
            )
            .with_prop(p_int, RuntimeValue::Int(5))
            .with_prop(
                p_len,
                RuntimeValue::quantity(rat(50), UnitOfMeasure::Centimeter),
            ),
    );

    let bad_all_no_body = Expr::Aggregate {
        op: AggregateOp::All,
        var: "r".into(),
        target_scope: OntologyScope::for_class(c_room),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    assert!(matches!(
        evaluate_expr(&bad_all_no_body, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch {
            op: "aggregate",
            ..
        })
    ));

    let bad_count_with_body = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "r".into(),
        target_scope: OntologyScope::for_class(c_room),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Int(1)))),
        result_unit: None,
    };
    assert!(matches!(
        evaluate_expr(&bad_count_with_body, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch {
            op: "aggregate",
            ..
        })
    ));

    let bad_all_with_unit = Expr::Aggregate {
        op: AggregateOp::All,
        var: "r".into(),
        target_scope: OntologyScope::for_class(c_room),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
        result_unit: Some(UnitOfMeasure::Meter),
    };
    assert!(matches!(
        evaluate_expr(&bad_all_with_unit, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch {
            op: "aggregate",
            ..
        })
    ));

    let bad_sum_temp_missing_container = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "r".into(),
        target_scope: OntologyScope::for_class(c_room),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop: p_len,
        })),
        result_unit: Some(UnitOfMeasure::Celsius),
    };
    assert_eq!(
        evaluate_expr(&bad_sum_temp_missing_container, EntityId(1), &ctx),
        EvalVal::Err(EvalError::InvalidTemperatureOp("sum"))
    );

    // Непустая выборка `Sum` с `result_unit: Some(Meter)` проверяет размерность элементов.
    let mk_sum = |prop| Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "r".into(),
        target_scope: OntologyScope::for_class(c_room),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "r".into(),
            prop,
        })),
        result_unit: Some(UnitOfMeasure::Meter),
    };
    assert_eq!(
        evaluate_expr(&mk_sum(p_mass), EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Mass,
            to: PhysicalQuantity::Length,
        }))
    );
    assert_eq!(
        evaluate_expr(&mk_sum(p_int), EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Dimensionless,
            to: PhysicalQuantity::Length,
        }))
    );
    assert_eq!(
        evaluate_expr(&mk_sum(p_len), EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(50), UnitOfMeasure::Centimeter))
    );
}

#[test]
fn binary_and_in_range_short_circuit_left_err_and_same_unit_fast_path() {
    let ctx = base_ctx();
    let div0 = bin(
        BinaryOp::Div,
        Expr::Literal(LiteralValue::Int(1)),
        Expr::Literal(LiteralValue::Int(0)),
    );
    let heavy = wide_add_chain(25);

    // `Binary`: левый `Err` возвращается немедленно без вычисления правой ветки и без `EvalBudgetExceeded`.
    let bin_sc = bin(BinaryOp::Add, div0.clone(), heavy.clone());
    let mut b1 = EvalBudget::new(6);
    assert_eq!(
        evaluate_expr_with_budget(&bin_sc, EntityId(1), &HashMap::new(), &ctx, 1, &mut b1),
        EvalVal::Err(EvalError::DivisionByZero)
    );

    // `InRange`: левый `Err` на `expr` и `min` возвращается немедленно без вычисления `max`.
    let ir_v = Expr::InRange {
        expr: Box::new(div0.clone()),
        min: Box::new(heavy.clone()),
        max: Box::new(heavy.clone()),
        inclusive_min: true,
        inclusive_max: true,
    };
    let mut b2 = EvalBudget::new(6);
    assert_eq!(
        evaluate_expr_with_budget(&ir_v, EntityId(1), &HashMap::new(), &ctx, 1, &mut b2),
        EvalVal::Err(EvalError::DivisionByZero)
    );
    let ir_lo = Expr::InRange {
        expr: Box::new(Expr::Literal(LiteralValue::Int(5))),
        min: Box::new(div0),
        max: Box::new(heavy),
        inclusive_min: true,
        inclusive_max: true,
    };
    let mut b3 = EvalBudget::new(8);
    assert_eq!(
        evaluate_expr_with_budget(&ir_lo, EntityId(1), &HashMap::new(), &ctx, 1, &mut b3),
        EvalVal::Err(EvalError::DivisionByZero)
    );

    // Fast-path одинаковых единиц `Small` и ветка `BigRational` в `InSet` дают идентичное равенство.
    let in_set_small = Expr::InSet {
        expr: Box::new(lit_qty(rat(500), UnitOfMeasure::Millimeter)),
        values: vec![
            LiteralValue::Quantity {
                value: rat(100),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Millimeter,
            },
            LiteralValue::Quantity {
                value: rat(500),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Millimeter,
            },
        ],
    };
    assert_eq!(
        evaluate_expr(&in_set_small, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
    let big200 = pow2_rational(200);
    let in_set_big = Expr::InSet {
        expr: Box::new(lit_qty(big200.clone(), UnitOfMeasure::Millimeter)),
        values: vec![LiteralValue::Quantity {
            value: big200,
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Millimeter,
        }],
    };
    assert_eq!(
        evaluate_expr(&in_set_big, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(true))
    );
}

#[test]
#[allow(clippy::expect_used)]
fn map_context_container_scope_monotonic_k3_missing_target_and_lazy_via() {
    let mut ctx = base_ctx();
    let (c_room, c_door, c_wall, c_storey) = (ClassId(1), ClassId(2), ClassId(3), ClassId(4));
    let rel = RelationId(15);
    let p_w = PropId(1);
    let s1 = EntityId(100);

    // 1. `via: None, PerStorey`: `Door2` подходит под `target_scope`, но `storey == None` → `Missing`!
    ctx.insert_entity(s1, EntityRecord::new(c_storey));
    let mut room = EntityRecord::new(c_room);
    room.storey = Some(s1);
    ctx.insert_entity(EntityId(1), room);
    let mut d1 = EntityRecord::new(c_door)
        .with_prop(p_w, RuntimeValue::quantity(rat(1), UnitOfMeasure::Meter));
    d1.storey = Some(s1);
    ctx.insert_entity(EntityId(10), d1);
    // `Door2` без этажа и с узкой шириной 0.5 м: НЕ должна молча отбрасываться!
    ctx.insert_entity(
        EntityId(11),
        EntityRecord::new(c_door).with_prop(
            p_w,
            RuntimeValue::quantity(frac(1, 2), UnitOfMeasure::Meter),
        ),
    );
    let all_doors_ok = Expr::Aggregate {
        op: AggregateOp::All,
        var: "d".into(),
        target_scope: OntologyScope::for_class(c_door),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(bin(
            BinaryOp::Ge,
            Expr::VarProp {
                var: "d".into(),
                prop: p_w,
            },
            lit_qty(frac(4, 5), UnitOfMeasure::Meter),
        ))),
        result_unit: None,
    };
    assert_eq!(
        evaluate_expr(&all_doors_ok, EntityId(1), &ctx),
        EvalVal::Missing
    );
    // Дозаполнение `Door2.storey = Some(s1)` монотонно переводит `Missing -> Ok(false)`.
    ctx.entities.get_mut(&EntityId(11)).expect("d2").storey = Some(s1);
    assert_eq!(
        evaluate_expr(&all_doors_ok, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // 2. `via: Some(rel)` при `self.storey == None` и связанной стене (не подходит под `Door`) → `Ok([])`.
    ctx.insert_entity(EntityId(20), EntityRecord::new(c_wall));
    ctx.insert_entity(
        EntityId(2),
        EntityRecord::new(c_room).with_relation(rel, vec![EntityId(20)]),
    );
    assert_eq!(
        ctx.aggregate_entities(
            EntityId(2),
            &OntologyScope::for_class(c_door),
            Some(rel),
            AggregationScope::PerStorey
        ),
        EvalVal::Ok(vec![])
    );

    // 3. `via: Some(rel)` к самому контейнеру `s1` (`cid == c` с `storey == None`) включается в выборку.
    ctx.entities
        .get_mut(&EntityId(1))
        .expect("room")
        .relations
        .insert(rel, vec![s1]);
    assert_eq!(
        ctx.aggregate_entities(
            EntityId(1),
            &OntologyScope::for_class(c_storey),
            Some(rel),
            AggregationScope::PerStorey
        ),
        EvalVal::Ok(vec![s1])
    );
}

#[test]
fn eval_context_boundary_checks_rv_invariants_and_spatial_return_type() {
    let mut ctx = base_ctx();
    let (c_item, rel) = (ClassId(1), RelationId(7));
    let (p_bad_unit, p_huge) = (PropId(1), PropId(2));
    ctx.insert_entity(
        EntityId(1),
        EntityRecord::new(c_item)
            .with_prop(
                p_bad_unit,
                RuntimeValue::Quantity {
                    value: rat(1),
                    quantity: PhysicalQuantity::Length,
                    unit: UnitOfMeasure::Second,
                },
            )
            .with_prop(p_huge, RuntimeValue::Rational(pow2_rational(16_400)))
            .with_relation(rel, vec![EntityId(1)]),
    );

    // `SelfProp`, `VarProp`, `RelatedProp` обязаны валидировать `RuntimeValue` прямо на границе!
    assert!(matches!(
        evaluate_expr(&Expr::SelfProp(p_bad_unit), EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities { .. }))
    ));
    assert!(matches!(
        evaluate_expr(&Expr::SelfProp(p_huge), EntityId(1), &ctx),
        EvalVal::Err(EvalError::RationalBitLimitExceeded { .. })
    ));
    let mut vars = HashMap::new();
    vars.insert("v".into(), EntityId(1));
    assert!(matches!(
        evaluate_expr_with_vars(
            &Expr::VarProp {
                var: "v".into(),
                prop: p_bad_unit,
            },
            EntityId(1),
            &vars,
            &ctx,
            1
        ),
        EvalVal::Err(EvalError::Unit(_))
    ));
    assert!(matches!(
        evaluate_expr(
            &Expr::RelatedProp {
                relation: rel,
                prop: p_bad_unit,
            },
            EntityId(1),
            &ctx
        ),
        EvalVal::Err(EvalError::Unit(_))
    ));
    // В паре с `Missing` ошибка на границе `SelfProp` доминирует (`Err > Missing`).
    assert!(matches!(
        evaluate_expr(
            &bin(
                BinaryOp::Add,
                Expr::SelfProp(PropId(999)),
                Expr::SelfProp(p_bad_unit),
            ),
            EntityId(1),
            &ctx
        ),
        EvalVal::Err(EvalError::Unit(_))
    ));

    // Контракт `SpatialPredicateKind::return_type()`: `ClearDistance` требует `Length`, `Intersects` — `Bool`.
    let sp_dist = Expr::SpatialCall {
        predicate: SpatialPredicateKind::ClearDistance,
        locality: SpatialLocality::LocalTile { halo_mm: 500 },
        target_scope: None,
        params: vec![],
    };
    for bad in [
        RuntimeValue::Bool(true),
        RuntimeValue::quantity(rat(3), UnitOfMeasure::Kilogram),
        RuntimeValue::Quantity {
            value: rat(3),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Second,
        },
        RuntimeValue::quantity(pow2_rational(16_400), UnitOfMeasure::Meter),
    ] {
        ctx.set_spatial_result(
            EntityId(1),
            SpatialPredicateKind::ClearDistance,
            EvalVal::Ok(bad),
        );
        assert!(evaluate_expr(&sp_dist, EntityId(1), &ctx).is_err());
    }
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::ClearDistance,
        EvalVal::Ok(RuntimeValue::quantity(rat(1500), UnitOfMeasure::Millimeter)),
    );
    assert_eq!(
        evaluate_expr(&sp_dist, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::quantity(rat(1500), UnitOfMeasure::Millimeter))
    );

    let sp_inter = Expr::SpatialCall {
        predicate: SpatialPredicateKind::Intersects,
        locality: SpatialLocality::LocalTile { halo_mm: 500 },
        target_scope: None,
        params: vec![],
    };
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::Intersects,
        EvalVal::Ok(RuntimeValue::Int(1)),
    );
    assert!(matches!(
        evaluate_expr(&sp_inter, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch {
            op: "spatial_call",
            ..
        })
    ));
    ctx.set_spatial_result(
        EntityId(1),
        SpatialPredicateKind::Intersects,
        EvalVal::Ok(RuntimeValue::Bool(false)),
    );
    assert_eq!(
        evaluate_expr(&sp_inter, EntityId(1), &ctx),
        EvalVal::Ok(RuntimeValue::Bool(false))
    );

    // Превышение `MAX_SPATIAL_PARAMS` отклоняется Fail-Closed до выделения памяти.
    let too_many_params = Expr::SpatialCall {
        predicate: SpatialPredicateKind::Intersects,
        locality: SpatialLocality::LocalTile { halo_mm: 500 },
        target_scope: None,
        params: (0..33)
            .map(|i| (format!("p{i}"), Expr::Literal(LiteralValue::Int(1))))
            .collect(),
    };
    assert!(matches!(
        evaluate_expr(&too_many_params, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch {
            op: "spatial_params",
            ..
        })
    ));
}

#[test]
fn eval_table_call_err_dominates_missing_for_axis_type_and_ontology() {
    let mut ctx = base_ctx();
    let tbl_len = SmartTable {
        id: "t_len_len".into(),
        source_span: "Тест".into(),
        axes: vec![
            TableAxis {
                name: "x".into(),
                match_mode: AxisMatchMode::Exact,
                domain: TableDomain::RationalRange {
                    min: rat(0),
                    max: rat(10),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                unit: Some(UnitOfMeasure::Meter),
            },
            TableAxis {
                name: "y".into(),
                match_mode: AxisMatchMode::Exact,
                domain: TableDomain::IntRange { min: 1, max: 5 },
                unit: None,
            },
        ],
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        interpolation: InterpolationMode::ExactMatch,
        entries: vec![TableEntry {
            keys: vec![
                AxisKey::Exact(LiteralValue::Quantity {
                    value: rat(1),
                    quantity: PhysicalQuantity::Length,
                    unit: UnitOfMeasure::Meter,
                }),
                AxisKey::Exact(LiteralValue::Int(1)),
            ],
            cell: CellValue::Value(LiteralValue::Int(10)),
        }],
        modifiers: vec![],
        modifier_policy: ModifierPolicy::Cumulative,
    };
    ctx.insert_table(tbl_len);

    // `[Missing, Bool(true)]` и `[Bool(true), Missing]` обязаны вернуть `Err`, не `Missing` (`DRT-Full`).
    let miss_bad = Expr::TableLookup {
        table_id: "t_len_len".into(),
        args: vec![
            Expr::SelfProp(PropId(999)),
            Expr::Literal(LiteralValue::Bool(true)),
        ],
    };
    assert!(matches!(
        evaluate_expr(&miss_bad, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
    let bad_miss = Expr::TableLookup {
        table_id: "t_len_len".into(),
        args: vec![
            Expr::Literal(LiteralValue::Bool(true)),
            Expr::SelfProp(PropId(999)),
        ],
    };
    assert!(matches!(
        evaluate_expr(&bad_miss, EntityId(1), &ctx),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
    // Несовместимая единица СИ на оси 0 с `Missing` на оси 1 → `UnitError`.
    let bad_unit_miss = Expr::TableLookup {
        table_id: "t_len_len".into(),
        args: vec![
            lit_qty(rat(2), UnitOfMeasure::Kilogram),
            Expr::SelfProp(PropId(999)),
        ],
    };
    assert!(matches!(
        evaluate_expr(&bad_unit_miss, EntityId(1), &ctx),
        EvalVal::Err(EvalError::Unit(_))
    ));
    // Валидный по типу аргумент вне домена (`999`) при `Missing` на другой оси остаётся `Missing` (не `Err`).
    let miss_ood = Expr::TableLookup {
        table_id: "t_len_len".into(),
        args: vec![
            Expr::SelfProp(PropId(999)),
            Expr::Literal(LiteralValue::Int(999)),
        ],
    };
    assert_eq!(
        evaluate_expr(&miss_ood, EntityId(1), &ctx),
        EvalVal::Missing
    );

    // `Ontology`-ось без `OntologyClosure` при `Missing` на 2-й оси → `MissingOntologyClosure`.
    let tbl_ont = SmartTable {
        id: "t_ont_int".into(),
        source_span: "Тест".into(),
        axes: vec![
            TableAxis {
                name: "cls".into(),
                match_mode: AxisMatchMode::Exact,
                domain: TableDomain::Ontology(OntologyScope::for_class(ClassId(1))),
                unit: None,
            },
            TableAxis {
                name: "k".into(),
                match_mode: AxisMatchMode::Exact,
                domain: TableDomain::IntRange { min: 1, max: 5 },
                unit: None,
            },
        ],
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        interpolation: InterpolationMode::ExactMatch,
        entries: vec![],
        modifiers: vec![],
        modifier_policy: ModifierPolicy::Cumulative,
    };
    ctx.insert_table(tbl_ont);
    let ont_miss = Expr::TableLookup {
        table_id: "t_ont_int".into(),
        args: vec![
            Expr::Literal(LiteralValue::Class(ClassId(1))),
            Expr::SelfProp(PropId(999)),
        ],
    };
    assert_eq!(
        evaluate_expr(&ont_miss, EntityId(1), &ctx),
        EvalVal::Err(EvalError::MissingOntologyClosure("t_ont_int".into()))
    );
}

#[test]
fn table_check_not_regulated_runs_alternatives_and_substantiation_budget() {
    let mut ctx = base_ctx();
    let cls = ClassId(1);
    ctx.insert_entity(EntityId(1), EntityRecord::new(cls));
    let tbl_nn = SmartTable {
        id: "t_nn_alt".into(),
        source_span: "Тест".into(),
        axes: vec![TableAxis {
            name: "k".into(),
            match_mode: AxisMatchMode::Exact,
            domain: TableDomain::IntRange { min: 1, max: 2 },
            unit: None,
        }],
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        interpolation: InterpolationMode::ExactMatch,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::NotRegulated,
        }],
        modifiers: vec![],
        modifier_policy: ModifierPolicy::Cumulative,
    };
    ctx.insert_table(tbl_nn);

    let div0 = bin(
        BinaryOp::Div,
        Expr::Literal(LiteralValue::Int(1)),
        Expr::Literal(LiteralValue::Int(0)),
    );
    // `NotRegulated` (`Ok(true)`) + альтернатива с `Err` → `Indeterminate` (`DRT-Full`).
    let rule_nn_err = make_rule(
        "r_nn_err",
        "1.1",
        DeonticModality::Must,
        cls,
        Jurisdiction::By,
        RuleBody::TableCheck {
            table_id: "t_nn_alt".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::Literal(LiteralValue::Int(0)),
            cmp: TableCmpOp::Ge,
            alternatives: AlternativeCompliance {
                branches: vec![bin(BinaryOp::Eq, div0, Expr::Literal(LiteralValue::Int(1)))],
                allowed_substantiations: vec![],
            },
        },
    );
    assert_eq!(
        evaluate_rule(&rule_nn_err, EntityId(1), &ctx).status,
        ComplianceStatus::Indeterminate
    );

    // `NotRegulated` с `Missing`-альтернативой и модальностью `MustNot`/`May` остаётся `Compliant`.
    for modality in [
        DeonticModality::Must,
        DeonticModality::MustNot,
        DeonticModality::May,
    ] {
        let rule_nn_ok = make_rule(
            "r_nn_ok",
            "1.1",
            modality,
            cls,
            Jurisdiction::By,
            RuleBody::TableCheck {
                table_id: "t_nn_alt".into(),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
                target_expr: Expr::Literal(LiteralValue::Int(0)),
                cmp: TableCmpOp::Ge,
                alternatives: AlternativeCompliance {
                    branches: vec![Expr::SelfProp(PropId(999))],
                    allowed_substantiations: vec![],
                },
            },
        );
        assert_eq!(
            evaluate_rule(&rule_nn_ok, EntityId(1), &ctx).status,
            ComplianceStatus::Compliant
        );
    }

    // Большой список `substantiations` списывает `EvalBudget` (`len / 64`).
    let mut proj = sample_project(Jurisdiction::By);
    proj.substantiations = (0..512)
        .map(|i| SubstantiationRef {
            kind: SubstantiationKind::FireRiskCalculation,
            artifact_id: format!("DOC-{i}"),
            basis_clause: "OTHER".into(),
            issued_on: Some(date(2024, 1, 1)),
        })
        .collect();
    let mut ctx_sub = MapEvalContext::new(proj, empty_site());
    ctx_sub.insert_entity(EntityId(1), EntityRecord::new(cls));
    let rule_fail = make_rule(
        "r_sub_budget",
        "9.9",
        DeonticModality::Must,
        cls,
        Jurisdiction::By,
        RuleBody::Assertion {
            target: Expr::Literal(LiteralValue::Bool(false)),
            alternatives: AlternativeCompliance {
                branches: vec![],
                allowed_substantiations: vec![SubstantiationKind::FireRiskCalculation],
            },
        },
    );
    let mut b = EvalBudget::new(6);
    assert_eq!(
        evaluate_rule_with_budget(&rule_fail, EntityId(1), &ctx_sub, 0, &mut b).status,
        ComplianceStatus::Indeterminate
    );
}

// ============================================================================
// Группа F: proptest на коммутативность `+` и обращение `(a + b) - b == a`
// ============================================================================

/// Стратегия выбора одной из 3 линейных единиц длины (`mm`, `cm`, `m`).
fn length_unit_strategy() -> impl Strategy<Value = UnitOfMeasure> {
    prop_oneof![
        Just(UnitOfMeasure::Millimeter),
        Just(UnitOfMeasure::Centimeter),
        Just(UnitOfMeasure::Meter),
    ]
}

proptest! {
    #[test]
    fn prop_add_sub_exact_rational_commutative_and_cancellative(
        na in -10_000i64..=10_000,
        da in 1i64..=500,
        nb in -10_000i64..=10_000,
        db in 1i64..=500,
    ) {
        let ctx = base_ctx();
        let a = Expr::Literal(LiteralValue::Rational(frac(i128::from(na), i128::from(da))));
        let b = Expr::Literal(LiteralValue::Rational(frac(i128::from(nb), i128::from(db))));

        let ab = bin(BinaryOp::Add, a.clone(), b.clone());
        let ba = bin(BinaryOp::Add, b.clone(), a.clone());
        prop_assert_eq!(
            evaluate_expr(&ab, EntityId(1), &ctx),
            evaluate_expr(&ba, EntityId(1), &ctx)
        );

        let back = bin(BinaryOp::Sub, ab, b);
        prop_assert_eq!(
            evaluate_expr(&back, EntityId(1), &ctx),
            evaluate_expr(&a, EntityId(1), &ctx)
        );
    }

    #[test]
    fn prop_add_sub_length_units_commutative_and_cancellative(
        na in -5_000i64..=5_000,
        da in 1i64..=100,
        ua in length_unit_strategy(),
        nb in -5_000i64..=5_000,
        db in 1i64..=100,
        ub in length_unit_strategy(),
    ) {
        let ctx = base_ctx();
        let a = lit_qty(frac(i128::from(na), i128::from(da)), ua);
        let b = lit_qty(frac(i128::from(nb), i128::from(db)), ub);

        let ab = bin(BinaryOp::Add, a.clone(), b.clone());
        let ba = bin(BinaryOp::Add, b.clone(), a.clone());
        prop_assert_eq!(
            evaluate_expr(&ab, EntityId(1), &ctx),
            evaluate_expr(&ba, EntityId(1), &ctx)
        );

        // `(a + b) - b == a` проверяем через `BinaryOp::Eq` (учитывает `mm`/`cm`/`m`).
        let back_eq = bin(BinaryOp::Eq, bin(BinaryOp::Sub, ab, b), a);
        prop_assert_eq!(
            evaluate_expr(&back_eq, EntityId(1), &ctx),
            EvalVal::Ok(RuntimeValue::Bool(true))
        );
    }
}
