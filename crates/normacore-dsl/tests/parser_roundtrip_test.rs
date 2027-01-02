//! Интеграционные и `proptest`-тесты текстового языка `Rule DSL` (`.ncdsl`):
//! - 53 единицы СИ, 24 физические размерности, `%`, `‰`, `permille`, `slope(...)`, `quantity(...)`;
//! - все 9 вариантов `DslLit`, все 18 вариантов `DslExpr`, приоритеты, ассоциативность и комментарии;
//! - все конструкции `SmartTables v3` и `SubstantiationKind`;
//! - `lower_package` и `compile_dsl` (4-уровневый `Scope Inheritance`, sound `RuleSelector`,
//!   3-слойная стратификация `DerivedProperties`, вывод `DecidabilityProfile`, резолвинг связей);
//! - точный round-trip `parse_dsl(&format_dsl(&ast)) == Ok(ast)`, идемпотентность и `proptest!`;
//! - Fail-Closed проверки и защита от `DoS` (включая итеративный `Drop` на глубоком `DslExpr`);
//! - детерминированный перевод в контролируемый русский язык CNL (`to_cnl_ru`/`rule_to_cnl_ru`/`expr_to_cnl_ru`).

#![allow(clippy::expect_used)]

use std::fmt::Write as _;

use normacore_core::{
    Cardinality, ClassId, ClassLifecycle, ClassMutability, DeonticModality, ExactRational,
    FireResistanceRating, Jurisdiction, JurisdictionProfile, LifecycleScope, NormDate,
    OntologyClosure, OntologyGraph, OntologyScope, PhysicalQuantity, PropId, PropertyDefinition,
    PropertyType, RelationId, RoleDefinition, RoleId, RoundMode, SubstantiationKind, UnitOfMeasure,
    UpperRoleKind, UpperRootKind,
};
use normacore_dsl::{
    AggregateOp, AggregationScope, AxisMatchMode, BinaryOp, BonusDirection, ClauseVerifiability,
    DecidabilityProfile, DslAlternatives, DslAxisKey, DslCell, DslDocument, DslDocumentScope,
    DslDomain, DslExpr, DslLit, DslModifierOp, DslOntologyScope, DslOutputType, DslPackage,
    DslRule, DslRuleBody, Expr, InterpolationMode, IrValidationError, LiteralValue, MAX_EXPR_DEPTH,
    MAX_EXPR_NODES, MAX_IDENTIFIER_LEN, MAX_SOURCE_BYTES, MAX_TEXT_FIELD_LEN, MandatoryLevel,
    ModifierPolicy, ProjectContextField, RuleBody, ScopeError, SelectorCmpOp, SelectorPredicate,
    SimplicialDiagonal, SiteContextField, SpatialLocality, SpatialPredicateKind, SyntaxError,
    TableCmpOp, UnaryOp, compile_dsl, expr_to_cnl_ru, format_dsl, lower_package, parse_dsl,
    rule_to_cnl_ru, to_cnl_ru,
};
use proptest::prelude::*;

/// Все 53 пары `(UnitOfMeasure, DSL-код)` в исчерпывающем порядке для тестов парсера и `proptest`.
const ALL_53_UNITS: [(UnitOfMeasure, &str); 53] = [
    (UnitOfMeasure::Ratio, "ratio"),
    (UnitOfMeasure::Percent, "%"),
    (UnitOfMeasure::Permille, "permille"),
    (UnitOfMeasure::Meter, "m"),
    (UnitOfMeasure::Millimeter, "mm"),
    (UnitOfMeasure::Centimeter, "cm"),
    (UnitOfMeasure::Kilometer, "km"),
    (UnitOfMeasure::SquareMeter, "m2"),
    (UnitOfMeasure::SquareMillimeter, "mm2"),
    (UnitOfMeasure::SquareCentimeter, "cm2"),
    (UnitOfMeasure::Hectare, "ha"),
    (UnitOfMeasure::CubicMeter, "m3"),
    (UnitOfMeasure::CubicMillimeter, "mm3"),
    (UnitOfMeasure::Liter, "L"),
    (UnitOfMeasure::Degree, "deg"),
    (UnitOfMeasure::ArcMinute, "arcmin"),
    (UnitOfMeasure::ArcSecond, "arcsec"),
    (UnitOfMeasure::Grad, "grad"),
    (UnitOfMeasure::Turn, "turn"),
    (UnitOfMeasure::Kilogram, "kg"),
    (UnitOfMeasure::Gram, "g"),
    (UnitOfMeasure::Tonne, "t"),
    (UnitOfMeasure::KgPerCubicMeter, "kg_m3"),
    (UnitOfMeasure::Second, "s"),
    (UnitOfMeasure::Minute, "min"),
    (UnitOfMeasure::Hour, "h"),
    (UnitOfMeasure::MeterPerSecond, "m_s"),
    (UnitOfMeasure::MeterPerMinute, "m_min"),
    (UnitOfMeasure::CubicMeterPerSecond, "m3_s"),
    (UnitOfMeasure::CubicMeterPerHour, "m3_h"),
    (UnitOfMeasure::LiterPerSecond, "L_s"),
    (UnitOfMeasure::Kelvin, "K"),
    (UnitOfMeasure::Celsius, "C"),
    (UnitOfMeasure::Fahrenheit, "F"),
    (UnitOfMeasure::KelvinDelta, "dK"),
    (UnitOfMeasure::CelsiusDelta, "dC"),
    (UnitOfMeasure::Pascal, "Pa"),
    (UnitOfMeasure::Kilopascal, "kPa"),
    (UnitOfMeasure::Megapascal, "MPa"),
    (UnitOfMeasure::Bar, "bar"),
    (UnitOfMeasure::Newton, "N"),
    (UnitOfMeasure::Kilonewton, "kN"),
    (UnitOfMeasure::Watt, "W"),
    (UnitOfMeasure::Kilowatt, "kW"),
    (UnitOfMeasure::Joule, "J"),
    (UnitOfMeasure::KilowattHour, "kWh"),
    (UnitOfMeasure::WattPerMeterKelvin, "W_mK"),
    (UnitOfMeasure::WattPerSquareMeterKelvin, "W_m2K"),
    (UnitOfMeasure::SquareMeterKelvinPerWatt, "m2K_W"),
    (UnitOfMeasure::Lux, "lx"),
    (UnitOfMeasure::Decibel, "dB"),
    (UnitOfMeasure::PersonPerSquareMeter, "ppl_m2"),
    (UnitOfMeasure::Piece, "pcs"),
];

/// Все 24 пары `(PhysicalQuantity, DSL-код, совместимый код единицы СИ)` для исчерпывающего покрытия.
const ALL_24_QUANTITIES: [(PhysicalQuantity, &str, &str, UnitOfMeasure); 24] = [
    (
        PhysicalQuantity::Dimensionless,
        "dimensionless",
        "ratio",
        UnitOfMeasure::Ratio,
    ),
    (
        PhysicalQuantity::Slope,
        "slope",
        "permille",
        UnitOfMeasure::Permille,
    ),
    (
        PhysicalQuantity::Length,
        "length",
        "m",
        UnitOfMeasure::Meter,
    ),
    (
        PhysicalQuantity::Area,
        "area",
        "m2",
        UnitOfMeasure::SquareMeter,
    ),
    (
        PhysicalQuantity::Volume,
        "volume",
        "m3",
        UnitOfMeasure::CubicMeter,
    ),
    (
        PhysicalQuantity::Angle,
        "angle",
        "deg",
        UnitOfMeasure::Degree,
    ),
    (
        PhysicalQuantity::Mass,
        "mass",
        "kg",
        UnitOfMeasure::Kilogram,
    ),
    (
        PhysicalQuantity::Density,
        "density",
        "kg_m3",
        UnitOfMeasure::KgPerCubicMeter,
    ),
    (PhysicalQuantity::Time, "time", "s", UnitOfMeasure::Second),
    (
        PhysicalQuantity::Velocity,
        "velocity",
        "m_s",
        UnitOfMeasure::MeterPerSecond,
    ),
    (
        PhysicalQuantity::VolumeFlowRate,
        "volume_flow_rate",
        "m3_s",
        UnitOfMeasure::CubicMeterPerSecond,
    ),
    (
        PhysicalQuantity::Temperature,
        "temperature",
        "C",
        UnitOfMeasure::Celsius,
    ),
    (
        PhysicalQuantity::TemperatureDelta,
        "temperature_delta",
        "dK",
        UnitOfMeasure::KelvinDelta,
    ),
    (
        PhysicalQuantity::Pressure,
        "pressure",
        "Pa",
        UnitOfMeasure::Pascal,
    ),
    (PhysicalQuantity::Force, "force", "N", UnitOfMeasure::Newton),
    (PhysicalQuantity::Power, "power", "W", UnitOfMeasure::Watt),
    (
        PhysicalQuantity::Energy,
        "energy",
        "J",
        UnitOfMeasure::Joule,
    ),
    (
        PhysicalQuantity::ThermalConductivity,
        "thermal_conductivity",
        "W_mK",
        UnitOfMeasure::WattPerMeterKelvin,
    ),
    (
        PhysicalQuantity::ThermalTransmittance,
        "thermal_transmittance",
        "W_m2K",
        UnitOfMeasure::WattPerSquareMeterKelvin,
    ),
    (
        PhysicalQuantity::ThermalResistance,
        "thermal_resistance",
        "m2K_W",
        UnitOfMeasure::SquareMeterKelvinPerWatt,
    ),
    (
        PhysicalQuantity::Illuminance,
        "illuminance",
        "lx",
        UnitOfMeasure::Lux,
    ),
    (
        PhysicalQuantity::SoundLevel,
        "sound_level",
        "dB",
        UnitOfMeasure::Decibel,
    ),
    (
        PhysicalQuantity::OccupantDensity,
        "occupant_density",
        "ppl_m2",
        UnitOfMeasure::PersonPerSquareMeter,
    ),
    (
        PhysicalQuantity::Count,
        "count",
        "pcs",
        UnitOfMeasure::Piece,
    ),
];

/// Все 10 полей контекста проекта `ProjectContextField` и их DSL-коды.
const ALL_10_PROJECT_FIELDS: [(ProjectContextField, &str); 10] = [
    (ProjectContextField::Jurisdiction, "jurisdiction"),
    (ProjectContextField::ClimateRegion, "climate_region"),
    (
        ProjectContextField::ClimateParamClass,
        "climate_param_class",
    ),
    (ProjectContextField::LatitudeDeg, "latitude_deg"),
    (ProjectContextField::WindRegion, "wind_region"),
    (ProjectContextField::SnowRegion, "snow_region"),
    (ProjectContextField::SeismicIntensity, "seismic_intensity"),
    (ProjectContextField::DesignStage, "design_stage"),
    (ProjectContextField::LifecycleScope, "lifecycle_scope"),
    (
        ProjectContextField::RegulatoryBaselineDate,
        "regulatory_baseline_date",
    ),
];

/// Все 5 полей контекста площадки `SiteContextField` и их DSL-коды.
const ALL_5_SITE_FIELDS: [(SiteContextField, &str); 5] = [
    (SiteContextField::SiteId, "site_id"),
    (
        SiteContextField::MinNeighborDistanceM,
        "min_neighbor_distance_m",
    ),
    (SiteContextField::NeighborCount, "neighbor_count"),
    (SiteContextField::HasFireLanes, "has_fire_lanes"),
    (
        SiteContextField::HasShadingBuildings,
        "has_shading_buildings",
    ),
];

/// Все 10 3D-предикатов `SpatialPredicateKind` и их DSL-имена.
const ALL_10_SPATIAL_PREDS: [(SpatialPredicateKind, &str); 10] = [
    (SpatialPredicateKind::ClearDistance, "clear_distance"),
    (
        SpatialPredicateKind::CenterlineDistance,
        "centerline_distance",
    ),
    (SpatialPredicateKind::Intersects, "intersects"),
    (SpatialPredicateKind::TransitThrough, "transit_through"),
    (SpatialPredicateKind::ContainedIn, "contained_in"),
    (SpatialPredicateKind::ClearHeadroom, "clear_headroom"),
    (
        SpatialPredicateKind::FreeTurningCircle,
        "free_turning_circle",
    ),
    (
        SpatialPredicateKind::DoorSwingClearance,
        "door_swing_clearance",
    ),
    (SpatialPredicateKind::EgressPathLength, "egress_path_length"),
    (
        SpatialPredicateKind::EgressExitDispersal,
        "egress_exit_dispersal",
    ),
];

/// Создаёт `ExactRational` из дроби `num / den` для краткости тестов.
fn frac(num: i128, den: i128) -> ExactRational {
    ExactRational::new(num, den).expect("ненулевой знаменатель")
}

/// Создаёт календарную дату `NormDate` для тестов.
fn date(y: u16, m: u8, d: u8) -> NormDate {
    NormDate::new(y, m, d).expect("валидная дата")
}

/// Создаёт скалярный тип физической величины `PropertyType::ScalarQuantity`.
const fn qty_ty(q: PhysicalQuantity) -> PropertyType {
    PropertyType::ScalarQuantity {
        quantity: q,
        canonical_unit: q.canonical_unit(),
    }
}

/// Оборачивает одно выражение `expr_src` в минимальный валидный пакет `.ncdsl`.
fn wrap_expr(expr_src: &str) -> String {
    format!(
        r#"document "doc_test" {{
  code: "СН 0.00.00-2026",
  title: "Тестовый пакет выражений",
  references: [],
}}

scope {{
  jurisdiction: BY,
  mandatory: mandatory,
  subject: Wall,
}}

rule "r1" {{
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  assert: {expr_src},
}}
"#
    )
}

/// Оборачивает тело пакета (таблицы/derived/chapters/clauses/rules) в базовую шапку `.ncdsl`.
fn wrap_pkg(body: &str) -> String {
    format!(
        r#"document "doc_pkg" {{
  code: "СН 2.02.05-2020",
  title: "Тестовый пакет",
  references: ["СП 2.13130.2020"],
}}

scope {{
  jurisdiction: BY,
  mandatory: mandatory,
  subject: Wall,
}}

{body}
"#
    )
}

/// Оборачивает `DslExpr` в минимальный символический `DslPackage` для round-trip проверки.
fn pkg_with_expr(expr: DslExpr) -> DslPackage {
    DslPackage {
        document: DslDocument {
            doc_id: "doc_rt".to_owned(),
            code: "СН 1.00.00-2026".to_owned(),
            title_ru: "Тест round-trip".to_owned(),
            references: vec![],
        },
        document_scope: DslDocumentScope {
            jurisdiction: Jurisdiction::By,
            mandatory_level: MandatoryLevel::Mandatory,
            lifecycle_scope: vec![],
            effective_from: None,
            effective_until: None,
            facility_scope: None,
            subject_scope: Some(DslOntologyScope {
                include_classes: vec!["Wall".to_owned()],
                exclude_classes: vec![],
                required_roles: vec![],
                excluded_roles: vec![],
            }),
        },
        derived: vec![],
        tables: vec![],
        chapters: vec![],
        clauses: vec![],
        rules: vec![DslRule {
            id: "r_rt".to_owned(),
            clause_id: "1.1".to_owned(),
            source_span: "п. 1.1".to_owned(),
            verifiability: ClauseVerifiability::ExecutableNative,
            modality: DeonticModality::Must,
            authority_rank: 0,
            scope: None,
            context: None,
            exclude_when: None,
            overrides: vec![],
            body: DslRuleBody::Assertion {
                target: expr,
                alternatives: DslAlternatives::default(),
            },
        }],
    }
}

/// Разбирает выражение `expr_src` через `wrap_expr` и извлекает целевой `DslExpr` правила `r1`.
fn parse_single_expr(expr_src: &str) -> Result<DslExpr, SyntaxError> {
    let pkg = parse_dsl(&wrap_expr(expr_src))?;
    let Some(DslRule {
        body: DslRuleBody::Assertion { target, .. },
        ..
    }) = pkg.rules.into_iter().next()
    else {
        return Err(SyntaxError::Parse {
            line: 0,
            col: 0,
            message: "нет правила r1".to_owned(),
            snippet: String::new(),
        });
    };
    Ok(target)
}

/// Проверяет полный round-trip AST и идемпотентность `format_dsl` на пакете.
fn assert_pkg_roundtrip(pkg: &DslPackage) {
    let formatted1 = format_dsl(pkg);
    assert!(
        !formatted1.contains('\r'),
        "вывод format_dsl обязан использовать строго LF"
    );
    let reparsed = parse_dsl(&formatted1).expect("повторный разбор канонического DSL");
    assert_eq!(pkg, &reparsed, "AST обязан совпадать после round-trip");
    let formatted2 = format_dsl(&reparsed);
    assert_eq!(
        formatted1, formatted2,
        "format_dsl обязан быть идемпотентным"
    );
}

/// Проверяет round-trip одного выражения `DslExpr` через `pkg_with_expr`.
fn assert_expr_roundtrip(expr: &DslExpr) {
    assert_pkg_roundtrip(&pkg_with_expr(expr.clone()));
}

/// Тестовая онтология с подклассами, ролями, базовыми и производными свойствами и связями.
struct DslTestEnv {
    /// Граф T-Box.
    graph: OntologyGraph,
    /// Предвычисленное транзитивное замыкание.
    closure: OntologyClosure,
    /// Код и ID подкласса наружной стены.
    ext_wall: ClassId,
    /// Код и ID подкласса внутренней стены.
    int_wall: ClassId,
    /// Функциональная связь `located_in_space` (`0..1`).
    rel_located_in: RelationId,
    /// Множественная связь `has_doors` (`0..*`).
    rel_has_doors: RelationId,
    /// Булево свойство `is_heated`.
    prop_is_heated: PropId,
    /// Перечислимое свойство `fire_class`.
    prop_fire_class: PropId,
    /// Свойство предела огнестойкости `fire_rating`.
    prop_fire_rating: PropId,
    /// Производное свойство 1-го слоя `derived_l1`.
    prop_derived_l1: PropId,
    /// Производное свойство 2-го слоя `derived_l2`.
    prop_derived_l2: PropId,
    /// Производное свойство 3-го слоя `derived_l3`.
    prop_derived_l3: PropId,
}

impl DslTestEnv {
    /// Строит богатую тестовую онтологию на базе замороженной `Upper Ontology`.
    fn new() -> Self {
        let mut graph = OntologyGraph::with_upper_ontology();
        let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
        let door = graph.root_class_id(UpperRootKind::Door).expect("Door");
        let space = graph.root_class_id(UpperRootKind::Space).expect("Space");

        let ext_wall = graph
            .add_class(
                "ExtWall",
                "Наружная стена",
                UpperRootKind::Wall,
                Some(wall),
                false,
            )
            .expect("ExtWall");
        let int_wall = graph
            .add_class(
                "IntWall",
                "Внутренняя стена",
                UpperRootKind::Wall,
                Some(wall),
                false,
            )
            .expect("IntWall");

        let rel_located_in = graph
            .add_relation(
                "located_in_space",
                "Расположен в помещении",
                OntologyScope::for_classes([door, wall]),
                OntologyScope::for_class(space),
                Cardinality::new(0, Some(1)),
                None,
            )
            .expect("rel_located_in");
        let rel_has_doors = graph
            .add_relation(
                "has_doors",
                "Содержит двери",
                OntologyScope::for_classes([space, wall]),
                OntologyScope::for_class(door),
                Cardinality::new(0, None),
                None,
            )
            .expect("rel_has_doors");

        let prop_is_heated = graph
            .add_property(
                "is_heated",
                "Отапливаемый объект",
                PropertyType::ScalarBool,
                None,
                JurisdictionProfile::Global,
                None,
            )
            .expect("is_heated");
        let prop_fire_class = graph
            .add_property(
                "fire_class",
                "Класс пожарной опасности",
                PropertyType::ScalarEnum {
                    allowed_values: vec![
                        "С0".to_owned(),
                        "С1".to_owned(),
                        "К0".to_owned(),
                        "К1".to_owned(),
                    ],
                },
                None,
                JurisdictionProfile::Global,
                None,
            )
            .expect("fire_class");
        let prop_fire_rating = graph
            .add_property(
                "fire_rating",
                "Предел огнестойкости",
                PropertyType::FireRating,
                None,
                JurisdictionProfile::Global,
                None,
            )
            .expect("fire_rating");

        let mut add_der = |raw_id: u32, code: &str, label_ru: &str, vt: PropertyType| {
            let id = PropId(raw_id);
            graph.add_property_unchecked(PropertyDefinition {
                id,
                code: code.to_owned(),
                label_ru: label_ru.to_owned(),
                value_type: vt,
                measurement_method: None,
                jurisdiction_profile: JurisdictionProfile::Global,
                owner_class: None,
                is_derived: true,
                external_uris: vec![],
                deprecated: false,
            });
            id
        };
        let prop_derived_l1 = add_der(
            5001,
            "derived_l1",
            "Расчётная площадь проёма",
            qty_ty(PhysicalQuantity::Area),
        );
        let prop_derived_l2 = add_der(
            5002,
            "derived_l2",
            "Скорректированная площадь",
            qty_ty(PhysicalQuantity::Area),
        );
        let prop_derived_l3 = add_der(
            5003,
            "derived_l3",
            "Итоговая приведённая площадь",
            qty_ty(PhysicalQuantity::Area),
        );

        let closure = graph.build_closure().expect("build_closure");
        Self {
            graph,
            closure,
            ext_wall,
            int_wall,
            rel_located_in,
            rel_has_doors,
            prop_is_heated,
            prop_fire_class,
            prop_fire_rating,
            prop_derived_l1,
            prop_derived_l2,
            prop_derived_l3,
        }
    }
}

// ============================================================================
// Группа 1: Все 53 единицы СИ, 24 размерности, %, ‰, permille, slope, quantity
// ============================================================================

/// 1. Проверяет разбор и round-trip всех 53 единиц СИ (`UnitOfMeasure`).
#[test]
fn all_53_si_units_parse_and_roundtrip() {
    // Исчерпывающая проверка компилятором, что ни одна из 53 единиц СИ не пропущена.
    let mut covered = std::collections::HashSet::new();
    for (idx, &(unit, code)) in ALL_53_UNITS.iter().enumerate() {
        let _exhaustive_check: u8 = match unit {
            UnitOfMeasure::Ratio
            | UnitOfMeasure::Percent
            | UnitOfMeasure::Permille
            | UnitOfMeasure::Meter
            | UnitOfMeasure::Millimeter
            | UnitOfMeasure::Centimeter
            | UnitOfMeasure::Kilometer
            | UnitOfMeasure::SquareMeter
            | UnitOfMeasure::SquareMillimeter
            | UnitOfMeasure::SquareCentimeter
            | UnitOfMeasure::Hectare
            | UnitOfMeasure::CubicMeter
            | UnitOfMeasure::CubicMillimeter
            | UnitOfMeasure::Liter
            | UnitOfMeasure::Degree
            | UnitOfMeasure::ArcMinute
            | UnitOfMeasure::ArcSecond
            | UnitOfMeasure::Grad
            | UnitOfMeasure::Turn
            | UnitOfMeasure::Kilogram
            | UnitOfMeasure::Gram
            | UnitOfMeasure::Tonne
            | UnitOfMeasure::KgPerCubicMeter
            | UnitOfMeasure::Second
            | UnitOfMeasure::Minute
            | UnitOfMeasure::Hour
            | UnitOfMeasure::MeterPerSecond
            | UnitOfMeasure::MeterPerMinute
            | UnitOfMeasure::CubicMeterPerSecond
            | UnitOfMeasure::CubicMeterPerHour
            | UnitOfMeasure::LiterPerSecond
            | UnitOfMeasure::Kelvin
            | UnitOfMeasure::Celsius
            | UnitOfMeasure::Fahrenheit
            | UnitOfMeasure::KelvinDelta
            | UnitOfMeasure::CelsiusDelta
            | UnitOfMeasure::Pascal
            | UnitOfMeasure::Kilopascal
            | UnitOfMeasure::Megapascal
            | UnitOfMeasure::Bar
            | UnitOfMeasure::Newton
            | UnitOfMeasure::Kilonewton
            | UnitOfMeasure::Watt
            | UnitOfMeasure::Kilowatt
            | UnitOfMeasure::Joule
            | UnitOfMeasure::KilowattHour
            | UnitOfMeasure::WattPerMeterKelvin
            | UnitOfMeasure::WattPerSquareMeterKelvin
            | UnitOfMeasure::SquareMeterKelvinPerWatt
            | UnitOfMeasure::Lux
            | UnitOfMeasure::Decibel
            | UnitOfMeasure::PersonPerSquareMeter
            | UnitOfMeasure::Piece => 1,
        };
        assert!(covered.insert(unit), "дубликат единицы {unit:?}");
        let val_num = i64::try_from(idx + 1).expect("idx fits i64");
        let lit_src = if unit == UnitOfMeasure::Percent {
            format!("{val_num}%")
        } else {
            format!("{val_num} {code}")
        };
        let expr = parse_single_expr(&lit_src).expect("разбор единицы СИ");
        assert_eq!(
            expr,
            DslExpr::Literal(DslLit::Quantity {
                value: ExactRational::from_i64(val_num),
                quantity: unit.quantity(),
                unit,
            }),
            "несоответствие для единицы {code}"
        );
        assert_expr_roundtrip(&expr);
    }
    assert_eq!(covered.len(), 53);
}

/// 2. Проверяет все 24 `PhysicalQuantity` в `quantity(...)` и в типах `output` таблиц.
#[test]
fn all_24_physical_quantities_in_quantity_lit_and_table_output() {
    let mut covered = std::collections::HashSet::new();
    for &(pq, pq_code, unit_code, expected_unit) in &ALL_24_QUANTITIES {
        let _exhaustive_check: u8 = match pq {
            PhysicalQuantity::Dimensionless
            | PhysicalQuantity::Slope
            | PhysicalQuantity::Length
            | PhysicalQuantity::Area
            | PhysicalQuantity::Volume
            | PhysicalQuantity::Angle
            | PhysicalQuantity::Mass
            | PhysicalQuantity::Density
            | PhysicalQuantity::Time
            | PhysicalQuantity::Velocity
            | PhysicalQuantity::VolumeFlowRate
            | PhysicalQuantity::Temperature
            | PhysicalQuantity::TemperatureDelta
            | PhysicalQuantity::Pressure
            | PhysicalQuantity::Force
            | PhysicalQuantity::Power
            | PhysicalQuantity::Energy
            | PhysicalQuantity::ThermalConductivity
            | PhysicalQuantity::ThermalTransmittance
            | PhysicalQuantity::ThermalResistance
            | PhysicalQuantity::Illuminance
            | PhysicalQuantity::SoundLevel
            | PhysicalQuantity::OccupantDensity
            | PhysicalQuantity::Count => 1,
        };
        assert!(covered.insert(pq), "дубликат размерности {pq:?}");

        // Литерал `quantity(pq, 3/2, unit)`.
        let expr = parse_single_expr(&format!("quantity({pq_code}, 3/2, {unit_code})"))
            .expect("разбор quantity(...)");
        assert_eq!(
            expr,
            DslExpr::Literal(DslLit::Quantity {
                value: frac(3, 2),
                quantity: pq,
                unit: expected_unit,
            })
        );
        assert_expr_roundtrip(&expr);

        // Выходные типы `output: quantity(...)` и `output: range(...)` в `SmartTable`.
        let tbl_src = wrap_pkg(&format!(
            r#"table "t_qty" {{
  span: "табл. 1",
  axes: [
    flag: exact bool,
  ],
  interpolation: exact,
  output: quantity({pq_code}, {unit_code}),
  entries: [
    (true) => quantity({pq_code}, 5, {unit_code}),
  ],
}}

table "t_rng" {{
  span: "табл. 2",
  axes: [
    flag: exact bool,
  ],
  interpolation: exact,
  output: range({pq_code}, {unit_code}),
  entries: [
    (true) => range [1..10],
  ],
}}"#
        ));
        let pkg = parse_dsl(&tbl_src).expect("разбор таблиц с output quantity/range");
        assert_eq!(
            pkg.tables[0].output_type,
            DslOutputType::Quantity {
                quantity: pq,
                unit: expected_unit,
            }
        );
        assert_eq!(
            pkg.tables[1].output_type,
            DslOutputType::Range {
                quantity: pq,
                unit: expected_unit,
            }
        );
        assert_pkg_roundtrip(&pkg);
    }
    assert_eq!(covered.len(), 24);
}

/// 3. Проверяет `%`, `‰`, `permille`, `slope(...)` и канонизацию `quantity(slope, ...)`.
#[test]
fn percent_permille_unicode_and_slope_literals() {
    let cases = [
        (
            "75%",
            DslLit::Quantity {
                value: ExactRational::from_i64(75),
                quantity: PhysicalQuantity::Dimensionless,
                unit: UnitOfMeasure::Percent,
            },
        ),
        (
            "75 %",
            DslLit::Quantity {
                value: ExactRational::from_i64(75),
                quantity: PhysicalQuantity::Dimensionless,
                unit: UnitOfMeasure::Percent,
            },
        ),
        (
            "50‰",
            DslLit::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Dimensionless,
                unit: UnitOfMeasure::Permille,
            },
        ),
        (
            "50 ‰",
            DslLit::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Dimensionless,
                unit: UnitOfMeasure::Permille,
            },
        ),
        (
            "50 permille",
            DslLit::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Dimensionless,
                unit: UnitOfMeasure::Permille,
            },
        ),
        (
            "slope(50 permille)",
            DslLit::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Slope,
                unit: UnitOfMeasure::Permille,
            },
        ),
        (
            "slope(50‰)",
            DslLit::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Slope,
                unit: UnitOfMeasure::Permille,
            },
        ),
        (
            "slope(5%)",
            DslLit::Quantity {
                value: ExactRational::from_i64(5),
                quantity: PhysicalQuantity::Slope,
                unit: UnitOfMeasure::Percent,
            },
        ),
        (
            "slope(1/20 ratio)",
            DslLit::Quantity {
                value: frac(1, 20),
                quantity: PhysicalQuantity::Slope,
                unit: UnitOfMeasure::Ratio,
            },
        ),
        (
            "quantity(slope, 50, permille)",
            DslLit::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Slope,
                unit: UnitOfMeasure::Permille,
            },
        ),
    ];
    for (src, expected) in cases {
        let expr = parse_single_expr(src).expect("разбор доли/уклона");
        assert_eq!(expr, DslExpr::Literal(expected), "выражение `{src}`");
        assert_expr_roundtrip(&expr);
    }
    // Проверяем, что форматтер канонизирует `Slope` именно в `slope(...)`.
    let slope_pkg = pkg_with_expr(DslExpr::Literal(DslLit::Quantity {
        value: ExactRational::from_i64(50),
        quantity: PhysicalQuantity::Slope,
        unit: UnitOfMeasure::Permille,
    }));
    let formatted = format_dsl(&slope_pkg);
    assert!(
        formatted.contains("slope(50 permille)"),
        "ожидался канонический вид slope(50 permille), получено:\n{formatted}"
    );
}

/// 4. Проверяет границу слова единиц, запрет переноса строки перед единицей и жадный разбор префиксов.
#[test]
fn unit_suffix_word_boundary_and_newline_isolation() {
    // `then` начинается с `t` (`Tonne`), но граница слова обязана защитить `1` от приклеивания `t`.
    let if_expr = parse_single_expr("if self.x == 1 then 2 else 3").expect("if с целыми");
    assert_eq!(
        if_expr,
        DslExpr::If {
            cond: Box::new(DslExpr::Binary {
                op: BinaryOp::Eq,
                left: Box::new(DslExpr::SelfProp("x".to_owned())),
                right: Box::new(DslExpr::Literal(DslLit::Int(1))),
            }),
            then_branch: Box::new(DslExpr::Literal(DslLit::Int(2))),
            else_branch: Box::new(DslExpr::Literal(DslLit::Int(3))),
        }
    );

    // Единица на новой строке НЕ должна приклеиваться к числу.
    let newline_unit = parse_single_expr("12\nm");
    assert!(
        matches!(newline_unit, Err(SyntaxError::Parse { .. })),
        "единица на следующей строке не должна склеиваться с числом"
    );

    // Жадный разбор длинных составных единиц (`m_min`, `m2K_W`, `mm2`, `m3_h`, `kWh`) не обрывается на `m`/`k`.
    for (src, expected_u) in [
        ("12 m_min", UnitOfMeasure::MeterPerMinute),
        ("12 mm2", UnitOfMeasure::SquareMillimeter),
        ("12 m2K_W", UnitOfMeasure::SquareMeterKelvinPerWatt),
        ("12 m3_h", UnitOfMeasure::CubicMeterPerHour),
        ("12 kWh", UnitOfMeasure::KilowattHour),
        ("12 dC", UnitOfMeasure::CelsiusDelta),
    ] {
        let e = parse_single_expr(src).expect("составная единица");
        assert_eq!(
            e,
            DslExpr::Literal(DslLit::Quantity {
                value: ExactRational::from_i64(12),
                quantity: expected_u.quantity(),
                unit: expected_u,
            })
        );
    }
}

/// 5. Отклоняет несовместимую пару `(PhysicalQuantity, UnitOfMeasure)` в литералах и таблицах.
#[test]
fn incompatible_unit_in_quantity_slope_and_table_output_rejected() {
    for bad_expr in [
        "quantity(length, 5, s)",
        "quantity(temperature, 20, dC)",
        "slope(5 m)",
        "slope(10 deg)",
        "quantity(unknown_qty, 5, m)",
        "quantity(length, 5, unknown_u)",
    ] {
        assert!(
            matches!(parse_single_expr(bad_expr), Err(SyntaxError::Parse { .. })),
            "выражение `{bad_expr}` обязано отклоняться"
        );
    }
    let bad_table = wrap_pkg(
        r#"table "t_bad" {
  span: "табл. 1",
  axes: [flag: exact bool],
  interpolation: exact,
  output: quantity(area, m),
  entries: [],
}"#,
    );
    assert!(matches!(
        parse_dsl(&bad_table),
        Err(SyntaxError::Parse { .. })
    ));
}

// ============================================================================
// Группа 2: Все 9 вариантов DslLit
// ============================================================================

/// 6. Проверяет все 9 вариантов `DslLit`, их точный AST и round-trip.
#[test]
fn all_nine_dsl_literals_exact_ast_and_roundtrip() {
    let cases = [
        ("42", DslLit::Int(42)),
        ("3/4", DslLit::Rational(frac(3, 4))),
        (
            "1.5 m",
            DslLit::Quantity {
                value: frac(3, 2),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            },
        ),
        ("true", DslLit::Bool(true)),
        ("false", DslLit::Bool(false)),
        (
            r#""Стена наружная""#,
            DslLit::String("Стена наружная".to_owned()),
        ),
        ("@REI120", DslLit::Enum("REI120".to_owned())),
        ("date(2020-02-29)", DslLit::Date(date(2020, 2, 29))),
        (
            "fire_rating(REI120)",
            DslLit::FireRating(FireResistanceRating {
                r: Some(120),
                e: Some(120),
                i: Some(120),
                w: None,
                s: None,
            }),
        ),
        ("class(Wall)", DslLit::Class("Wall".to_owned())),
    ];
    for (src, expected) in cases {
        let expr = parse_single_expr(src).expect("разбор литерала");
        assert_eq!(expr, DslExpr::Literal(expected), "литерал `{src}`");
        assert_expr_roundtrip(&expr);
    }
}

/// 7. Проверяет отрицательную температуру `-20 C` и отрицательные числа строго БЕЗ `Unary(Neg)`.
#[test]
fn negative_temperature_and_numeric_literals_without_unary_neg() {
    let temp = parse_single_expr("-20 C").expect("разбор -20 C");
    assert_eq!(
        temp,
        DslExpr::Literal(DslLit::Quantity {
            value: ExactRational::from_i64(-20),
            quantity: PhysicalQuantity::Temperature,
            unit: UnitOfMeasure::Celsius,
        })
    );
    assert_expr_roundtrip(&temp);

    let neg_int = parse_single_expr("-5").expect("разбор -5");
    assert_eq!(neg_int, DslExpr::Literal(DslLit::Int(-5)));
    assert_expr_roundtrip(&neg_int);

    let neg_dec = parse_single_expr("-3.25").expect("разбор -3.25");
    assert_eq!(neg_dec, DslExpr::Literal(DslLit::Rational(frac(-13, 4))));
    assert_expr_roundtrip(&neg_dec);

    let neg_frac_unit = parse_single_expr("-7/2 m").expect("разбор -7/2 m");
    assert_eq!(
        neg_frac_unit,
        DslExpr::Literal(DslLit::Quantity {
            value: frac(-7, 2),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Meter,
        })
    );
    assert_expr_roundtrip(&neg_frac_unit);

    let min_i64 = parse_single_expr("-9223372036854775808").expect("разбор i64::MIN");
    assert_eq!(min_i64, DslExpr::Literal(DslLit::Int(i64::MIN)));
    assert_expr_roundtrip(&min_i64);
}

/// 8. Проверяет строгое различие `3/1` (`Rational`) vs `3` (`Int`) и числа за пределами `i64`.
#[test]
fn rational_3_over_1_distinct_from_int_3_and_large_rational() {
    let rat_three = parse_single_expr("3/1").expect("разбор 3/1");
    let int_three = parse_single_expr("3").expect("разбор 3");
    assert_eq!(
        rat_three,
        DslExpr::Literal(DslLit::Rational(ExactRational::from_i64(3)))
    );
    assert_eq!(int_three, DslExpr::Literal(DslLit::Int(3)));
    assert_ne!(rat_three, int_three);

    // Проверяем, что `format_dsl` сохраняет `/1` для целых `DslLit::Rational`.
    let formatted_rat = format_dsl(&pkg_with_expr(rat_three.clone()));
    assert!(formatted_rat.contains("assert: 3/1,"));
    assert_expr_roundtrip(&rat_three);
    assert_expr_roundtrip(&int_three);

    let neg_rat_zero = parse_single_expr("-3/1").expect("разбор -3/1");
    assert_eq!(
        neg_rat_zero,
        DslExpr::Literal(DslLit::Rational(ExactRational::from_i64(-3)))
    );
    assert_expr_roundtrip(&neg_rat_zero);

    // Целое больше `i64::MAX` должно стать `DslLit::Rational`, а не `DslLit::Int`.
    let huge = parse_single_expr("9223372036854775808").expect("разбор i64::MAX + 1");
    assert_eq!(
        huge,
        DslExpr::Literal(DslLit::Rational(ExactRational::from_i128(
            i128::from(i64::MAX) + 1
        )))
    );
    assert_expr_roundtrip(&huge);
}

/// 9. Проверяет экранированные строки (`\"`, `\\`, `\n`, `\t`, `\r`) и кириллические `@ENUM`.
#[test]
fn string_escapes_and_cyrillic_enum_codes() {
    let str_src = r#""строка \"в кавычках\" \\ слэш\nперенос\tтаб\rвозврат""#;
    let parsed_str = parse_single_expr(str_src).expect("разбор экранированной строки");
    assert_eq!(
        parsed_str,
        DslExpr::Literal(DslLit::String(
            "строка \"в кавычках\" \\ слэш\nперенос\tтаб\rвозврат".to_owned()
        ))
    );
    assert_expr_roundtrip(&parsed_str);

    for code in ["С0", "К0", "Ф1.3", "II-A", "НГ", "E_120"] {
        let e = parse_single_expr(&format!("@{code}")).expect("разбор @ENUM");
        assert_eq!(e, DslExpr::Literal(DslLit::Enum(code.to_owned())));
        assert_expr_roundtrip(&e);
    }
}

/// 10. Проверяет високосные даты (`date(2020-02-29)`) и отклонение невалидных календарных дат.
#[test]
fn date_leap_year_and_invalid_dates() {
    for (raw, y, m, d) in [
        ("date(2020-02-29)", 2020, 2, 29),
        ("date(2000-02-29)", 2000, 2, 29),
    ] {
        let e = parse_single_expr(raw).expect("валидная високосная дата");
        assert_eq!(e, DslExpr::Literal(DslLit::Date(date(y, m, d))));
        assert_expr_roundtrip(&e);
    }
    for bad in [
        "date(2021-02-29)",
        "date(1900-02-29)",
        "date(2024-13-01)",
        "date(2024-00-10)",
        "date(2024-04-31)",
    ] {
        assert!(
            matches!(parse_single_expr(bad), Err(SyntaxError::Parse { .. })),
            "дата `{bad}` обязана отклоняться"
        );
    }
}

/// 11. Проверяет простые и составные `fire_rating(...)`, сворачивание компонент и `class(Wall)`.
#[test]
fn fire_rating_single_composite_and_component_roundtrip() {
    let comp =
        parse_single_expr("fire_rating(R90, E60, I60, W30, S15)").expect("составной fire_rating");
    assert_eq!(
        comp,
        DslExpr::Literal(DslLit::FireRating(FireResistanceRating {
            r: Some(90),
            e: Some(60),
            i: Some(60),
            w: Some(30),
            s: Some(15),
        }))
    );
    // Форматтер сворачивает смежные равные компоненты (`E60, I60` → `EI60`) с сохранением AST.
    let formatted = format_dsl(&pkg_with_expr(comp.clone()));
    assert!(formatted.contains("fire_rating(R90, EI60, W30, S15)"));
    assert_expr_roundtrip(&comp);

    for src in [
        "fire_rating(REI120)",
        "fire_rating(EIW45)",
        "fire_rating(EIS30)",
        "fire_rating(R15, E15, I15, W15, S15)",
        "class(Wall)",
    ] {
        let e = parse_single_expr(src).expect("разбор fire_rating/class");
        assert_expr_roundtrip(&e);
    }
}

// ============================================================================
// Группа 3: Все 18 вариантов DslExpr
// ============================================================================

/// 12. Проверяет листовые варианты: `Literal`, `SelfProp`, `SelfClass`, `VarProp`, `RelatedProp`, `HasRole`, `IsClass`.
#[test]
fn expr_leaf_variants_self_var_related_has_role_is_class() {
    let cases = [
        (
            "self.clear_width",
            DslExpr::SelfProp("clear_width".to_owned()),
        ),
        ("self.class", DslExpr::SelfClass),
        (
            "d.area",
            DslExpr::VarProp {
                var: "d".to_owned(),
                prop: "area".to_owned(),
            },
        ),
        (
            "self.located_in_space->ceiling_height",
            DslExpr::RelatedProp {
                relation: "located_in_space".to_owned(),
                prop: "ceiling_height".to_owned(),
            },
        ),
        (
            "self.has_role(FireBarrier)",
            DslExpr::HasRole("FireBarrier".to_owned()),
        ),
        (
            "self.is_class(ExtWall)",
            DslExpr::IsClass("ExtWall".to_owned()),
        ),
    ];
    for (src, expected) in cases {
        let e = parse_single_expr(src).expect("листовое выражение");
        assert_eq!(e, expected);
        assert_expr_roundtrip(&e);
    }
}

/// 13. Проверяет все 10 `ProjectContextField`, все 5 `SiteContextField` и отклонение неизвестных полей.
#[test]
fn expr_all_10_project_fields_and_all_5_site_fields() {
    for &(field, name) in &ALL_10_PROJECT_FIELDS {
        let _exhaustive: u8 = match field {
            ProjectContextField::Jurisdiction
            | ProjectContextField::ClimateRegion
            | ProjectContextField::ClimateParamClass
            | ProjectContextField::LatitudeDeg
            | ProjectContextField::WindRegion
            | ProjectContextField::SnowRegion
            | ProjectContextField::SeismicIntensity
            | ProjectContextField::DesignStage
            | ProjectContextField::LifecycleScope
            | ProjectContextField::RegulatoryBaselineDate => 1,
        };
        let e = parse_single_expr(&format!("project.{name}")).expect("project field");
        assert_eq!(e, DslExpr::ProjectField(field));
        assert_expr_roundtrip(&e);
    }
    for &(field, name) in &ALL_5_SITE_FIELDS {
        let _exhaustive: u8 = match field {
            SiteContextField::SiteId
            | SiteContextField::MinNeighborDistanceM
            | SiteContextField::NeighborCount
            | SiteContextField::HasFireLanes
            | SiteContextField::HasShadingBuildings => 1,
        };
        let e = parse_single_expr(&format!("site.{name}")).expect("site field");
        assert_eq!(e, DslExpr::SiteField(field));
        assert_expr_roundtrip(&e);
    }
    assert!(matches!(
        parse_single_expr("project.unknown_field"),
        Err(SyntaxError::Parse { .. })
    ));
    assert!(matches!(
        parse_single_expr("site.unknown_field"),
        Err(SyntaxError::Parse { .. })
    ));
}

/// 14. Проверяет все 3 `UnaryOp` (`Not`/`Neg`/`Abs`), вкл. `-(5)` и `-(-5)` vs `-5`.
#[test]
fn expr_unary_not_neg_abs_and_neg_disambiguation() {
    let neg_paren_5 = parse_single_expr("-(5)").expect("-(5)");
    assert_eq!(
        neg_paren_5,
        DslExpr::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(DslExpr::Literal(DslLit::Int(5))),
        }
    );
    assert_expr_roundtrip(&neg_paren_5);

    let neg_neg_5 = parse_single_expr("-(-5)").expect("-(-5)");
    assert_eq!(
        neg_neg_5,
        DslExpr::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(DslExpr::Literal(DslLit::Int(-5))),
        }
    );
    assert_expr_roundtrip(&neg_neg_5);

    // С пробелом `- 5` трактуется как `Unary(Neg, 5)`, а без пробела `-5` — как `Literal(Int(-5))`.
    let neg_space_5 = parse_single_expr("- 5").expect("- 5");
    assert_eq!(neg_space_5, neg_paren_5);
    assert_ne!(neg_space_5, parse_single_expr("-5").expect("-5"));

    for src in [
        "-self.clear_width",
        "-(-self.clear_width)",
        "-(!self.is_heated)",
        "!self.is_heated",
        "!!self.is_heated",
        "abs(-self.clear_width)",
        "-abs(self.clear_width)",
    ] {
        let e = parse_single_expr(src).expect("унарное выражение");
        assert_expr_roundtrip(&e);
    }
}

/// 15. Проверяет все 14 `BinaryOp` (13 символьных + `meets_fire_rating`) и их round-trip.
#[test]
fn expr_all_14_binary_ops_including_meets_fire_rating() {
    let ops = [
        (BinaryOp::Add, "+"),
        (BinaryOp::Sub, "-"),
        (BinaryOp::Mul, "*"),
        (BinaryOp::Div, "/"),
        (BinaryOp::Eq, "=="),
        (BinaryOp::Neq, "!="),
        (BinaryOp::Lt, "<"),
        (BinaryOp::Le, "<="),
        (BinaryOp::Gt, ">"),
        (BinaryOp::Ge, ">="),
        (BinaryOp::MeetsFireRating, "meets_fire_rating"),
        (BinaryOp::And, "&&"),
        (BinaryOp::Or, "||"),
        (BinaryOp::Implies, "=>"),
    ];
    for (op, tok) in ops {
        let _exhaustive: u8 = match op {
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Eq
            | BinaryOp::Neq
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::MeetsFireRating
            | BinaryOp::And
            | BinaryOp::Or
            | BinaryOp::Implies => 1,
        };
        let e = parse_single_expr(&format!("self.a {tok} self.b")).expect("бинарный оператор");
        assert_eq!(
            e,
            DslExpr::Binary {
                op,
                left: Box::new(DslExpr::SelfProp("a".to_owned())),
                right: Box::new(DslExpr::SelfProp("b".to_owned())),
            }
        );
        assert_expr_roundtrip(&e);
    }

    // `3 / 4` (с пробелами) обязан быть `Binary(Div, Int(3), Int(4))`, а не `Rational(3/4)`.
    let div_expr = parse_single_expr("3 / 4").expect("деление целых");
    assert_eq!(
        div_expr,
        DslExpr::Binary {
            op: BinaryOp::Div,
            left: Box::new(DslExpr::Literal(DslLit::Int(3))),
            right: Box::new(DslExpr::Literal(DslLit::Int(4))),
        }
    );
    assert_expr_roundtrip(&div_expr);
}

/// 16. Проверяет `Round` со всеми 4 `RoundMode` — как с явной единицей `unit`, так и без неё.
#[test]
fn expr_round_all_4_modes_with_and_without_unit() {
    let modes = [
        (RoundMode::Floor, "floor"),
        (RoundMode::Ceil, "ceil"),
        (RoundMode::HalfUp, "half_up"),
        (RoundMode::HalfEven, "half_even"),
    ];
    for (mode, mode_s) in modes {
        let no_unit = parse_single_expr(&format!("round(self.clear_width, 0.05, {mode_s})"))
            .expect("round без unit");
        assert_eq!(
            no_unit,
            DslExpr::Round {
                expr: Box::new(DslExpr::SelfProp("clear_width".to_owned())),
                step: frac(1, 20),
                unit: None,
                mode,
            }
        );
        assert_expr_roundtrip(&no_unit);

        let with_unit = parse_single_expr(&format!("round(self.clear_width, 10, mm, {mode_s})"))
            .expect("round с unit");
        assert_eq!(
            with_unit,
            DslExpr::Round {
                expr: Box::new(DslExpr::SelfProp("clear_width".to_owned())),
                step: ExactRational::from_i64(10),
                unit: Some(UnitOfMeasure::Millimeter),
                mode,
            }
        );
        assert_expr_roundtrip(&with_unit);
    }
}

/// 17. Проверяет `If`, `InRange` (все 4 комбинации границ), `InSet` и `TableLookup`.
#[test]
fn expr_if_in_range_4_bounds_in_set_table_lookup() {
    // Вложенные `If` во всех трёх ветках.
    let nested_if = parse_single_expr(
        "if (if self.a then self.b else self.c) then (if self.d then 1 else 2) else if self.e then 3 else 4",
    )
    .expect("вложенный if");
    assert_expr_roundtrip(&nested_if);

    // Все 4 комбинации границ `InRange`.
    for (lo, hi, inc_lo, inc_hi) in [
        ('[', ']', true, true),
        ('(', ')', false, false),
        ('[', ')', true, false),
        ('(', ']', false, true),
    ] {
        let src = format!("self.clear_width in {lo}0.9 m..2.5 m{hi}");
        let e = parse_single_expr(&src).expect("in_range");
        assert_eq!(
            e,
            DslExpr::InRange {
                expr: Box::new(DslExpr::SelfProp("clear_width".to_owned())),
                min: Box::new(DslExpr::Literal(DslLit::Quantity {
                    value: frac(9, 10),
                    quantity: PhysicalQuantity::Length,
                    unit: UnitOfMeasure::Meter,
                })),
                max: Box::new(DslExpr::Literal(DslLit::Quantity {
                    value: frac(5, 2),
                    quantity: PhysicalQuantity::Length,
                    unit: UnitOfMeasure::Meter,
                })),
                inclusive_min: inc_lo,
                inclusive_max: inc_hi,
            }
        );
        assert_expr_roundtrip(&e);
    }

    // `InSet` с кириллическими кодами перечисления.
    let in_set = parse_single_expr("self.fire_class in {@С0, @С1, @К0}").expect("in_set");
    assert_eq!(
        in_set,
        DslExpr::InSet {
            expr: Box::new(DslExpr::SelfProp("fire_class".to_owned())),
            values: vec![
                DslLit::Enum("С0".to_owned()),
                DslLit::Enum("С1".to_owned()),
                DslLit::Enum("К0".to_owned()),
            ],
        }
    );
    assert_expr_roundtrip(&in_set);

    // `TableLookup` с 0, 1 и 3 аргументами.
    for src in [
        r#"table("tbl_zero")"#,
        r#"table("tbl_one", self.fire_class)"#,
        r#"table("tbl_three", self.fire_class, self.floor_index, 12.5 m)"#,
    ] {
        let e = parse_single_expr(src).expect("table lookup");
        assert_expr_roundtrip(&e);
    }
}

/// 18. Проверяет все 6 `AggregateOp` × все 5 `AggregationScope` + `via`, `group_by`, `where`, `: body`, `unit`.
#[test]
fn expr_aggregate_all_6_ops_x_5_scopes_and_all_clauses() {
    let ops = [
        (AggregateOp::All, "all"),
        (AggregateOp::Any, "any"),
        (AggregateOp::Count, "count"),
        (AggregateOp::Sum, "sum"),
        (AggregateOp::Min, "min"),
        (AggregateOp::Max, "max"),
    ];
    let scopes = [
        (AggregationScope::PerSpace, "per_space"),
        (AggregationScope::PerStorey, "per_storey"),
        (AggregationScope::PerFireCompartment, "per_fire_compartment"),
        (AggregationScope::PerSection, "per_section"),
        (AggregationScope::PerFederation, "per_federation"),
    ];

    for (op, op_s) in ops {
        for (sc, sc_s) in scopes {
            let src = format!(
                "{op_s}(d in [Door, Window] - Opening with [External, FireBarrier] without WetZone via has_doors scope {sc_s} group_by floor_index where d.is_heated == true : d.area unit m2)"
            );
            let e = parse_single_expr(&src).expect("разбор агрегата");
            assert_eq!(
                e,
                DslExpr::Aggregate {
                    op,
                    var: "d".to_owned(),
                    target_scope: DslOntologyScope {
                        include_classes: vec!["Door".to_owned(), "Window".to_owned()],
                        exclude_classes: vec!["Opening".to_owned()],
                        required_roles: vec!["External".to_owned(), "FireBarrier".to_owned()],
                        excluded_roles: vec!["WetZone".to_owned()],
                    },
                    via_relation: Some("has_doors".to_owned()),
                    agg_scope: sc,
                    group_by: Some("floor_index".to_owned()),
                    filter: Some(Box::new(DslExpr::Binary {
                        op: BinaryOp::Eq,
                        left: Box::new(DslExpr::VarProp {
                            var: "d".to_owned(),
                            prop: "is_heated".to_owned(),
                        }),
                        right: Box::new(DslExpr::Literal(DslLit::Bool(true))),
                    })),
                    body: Some(Box::new(DslExpr::VarProp {
                        var: "d".to_owned(),
                        prop: "area".to_owned(),
                    })),
                    result_unit: Some(UnitOfMeasure::SquareMeter),
                }
            );
            assert_expr_roundtrip(&e);
        }
    }
}

/// 19. Проверяет все 10 `SpatialPredicateKind` × все 4 `SpatialLocality` с `target:` и именованными параметрами.
#[test]
fn expr_spatial_all_10_predicates_x_4_localities_with_target_and_params() {
    let locs = [
        (
            SpatialLocality::LocalTile { halo_mm: 1500 },
            "local_tile(1500 mm)",
        ),
        (SpatialLocality::SameStorey, "same_storey"),
        (SpatialLocality::AdjacentStorey, "adjacent_storey"),
        (SpatialLocality::GlobalGraph, "global_graph"),
    ];
    for &(pred, pred_s) in &ALL_10_SPATIAL_PREDS {
        let _exhaustive: u8 = match pred {
            SpatialPredicateKind::ClearDistance
            | SpatialPredicateKind::CenterlineDistance
            | SpatialPredicateKind::Intersects
            | SpatialPredicateKind::TransitThrough
            | SpatialPredicateKind::ContainedIn
            | SpatialPredicateKind::ClearHeadroom
            | SpatialPredicateKind::FreeTurningCircle
            | SpatialPredicateKind::DoorSwingClearance
            | SpatialPredicateKind::EgressPathLength
            | SpatialPredicateKind::EgressExitDispersal => 1,
        };
        for &(loc, loc_s) in &locs {
            let src = format!(
                "spatial.{pred_s}({loc_s}, target: Door with EscapeRoute, min_width = 1.2 m, include_frames = false)"
            );
            let e = parse_single_expr(&src).expect("разбор spatial-вызова");
            assert_eq!(
                e,
                DslExpr::SpatialCall {
                    predicate: pred,
                    locality: loc,
                    target_scope: Some(DslOntologyScope {
                        include_classes: vec!["Door".to_owned()],
                        exclude_classes: vec![],
                        required_roles: vec!["EscapeRoute".to_owned()],
                        excluded_roles: vec![],
                    }),
                    params: vec![
                        (
                            "min_width".to_owned(),
                            DslExpr::Literal(DslLit::Quantity {
                                value: frac(6, 5),
                                quantity: PhysicalQuantity::Length,
                                unit: UnitOfMeasure::Meter,
                            }),
                        ),
                        (
                            "include_frames".to_owned(),
                            DslExpr::Literal(DslLit::Bool(false)),
                        ),
                    ],
                }
            );
            assert_expr_roundtrip(&e);
        }
    }
}

// ============================================================================
// Группа 4: Приоритеты операторов, ассоциативность и комментарии
// ============================================================================

/// 20. Проверяет полную иерархию приоритетов операторов и левоассоциативность арифметики/логики.
#[test]
fn operator_precedence_full_hierarchy() {
    let actual =
        parse_single_expr("self.a => self.b || self.c && !self.d == self.e + self.f * -self.g")
            .expect("иерархия приоритетов");
    let sp = |n: &str| Box::new(DslExpr::SelfProp(n.to_owned()));
    let bin = |op, l, r| {
        Box::new(DslExpr::Binary {
            op,
            left: l,
            right: r,
        })
    };
    let expected = *bin(
        BinaryOp::Implies,
        sp("a"),
        bin(
            BinaryOp::Or,
            sp("b"),
            bin(
                BinaryOp::And,
                sp("c"),
                Box::new(DslExpr::Unary {
                    op: UnaryOp::Not,
                    expr: bin(
                        BinaryOp::Eq,
                        sp("d"),
                        bin(
                            BinaryOp::Add,
                            sp("e"),
                            bin(
                                BinaryOp::Mul,
                                sp("f"),
                                Box::new(DslExpr::Unary {
                                    op: UnaryOp::Neg,
                                    expr: sp("g"),
                                }),
                            ),
                        ),
                    ),
                }),
            ),
        ),
    );
    assert_eq!(actual, expected);
    assert_expr_roundtrip(&actual);

    // Левоассоциативность `-`, `/`, `*`, `||`, `&&`.
    let sub_chain = parse_single_expr("self.a - self.b - self.c").expect("цепочка вычитания");
    assert_eq!(
        sub_chain,
        *bin(BinaryOp::Sub, bin(BinaryOp::Sub, sp("a"), sp("b")), sp("c"))
    );
    let mul_div = parse_single_expr("self.a / self.b * self.c").expect("цепочка деления/умножения");
    assert_eq!(
        mul_div,
        *bin(BinaryOp::Mul, bin(BinaryOp::Div, sp("a"), sp("b")), sp("c"))
    );
    let or_chain = parse_single_expr("self.a || self.b || self.c").expect("цепочка ИЛИ");
    assert_eq!(
        or_chain,
        *bin(BinaryOp::Or, bin(BinaryOp::Or, sp("a"), sp("b")), sp("c"))
    );
}

/// 21. Проверяет правоассоциативность импликации `=>` и сохранение явной левой группировки `(a => b) => c`.
#[test]
fn implies_is_right_associative() {
    let sp = |n: &str| Box::new(DslExpr::SelfProp(n.to_owned()));
    let imp = |l, r| DslExpr::Binary {
        op: BinaryOp::Implies,
        left: l,
        right: r,
    };

    let right = parse_single_expr("self.a => self.b => self.c").expect("a => b => c");
    assert_eq!(right, imp(sp("a"), Box::new(imp(sp("b"), sp("c")))));
    assert_expr_roundtrip(&right);

    let left = parse_single_expr("(self.a => self.b) => self.c").expect("(a => b) => c");
    assert_eq!(left, imp(Box::new(imp(sp("a"), sp("b"))), sp("c")));
    assert_ne!(left, right);
    assert_expr_roundtrip(&left);
}

/// 22. Проверяет запрет цепочек сравнений (неассоциативность `a < b < c` и аналогов).
#[test]
fn chained_comparisons_rejected_all_variants() {
    for bad in [
        "self.a < self.b < self.c",
        "self.a == self.b == self.c",
        "self.a <= self.b >= self.c",
        "self.a != self.b > self.c",
        "self.a in [1..5] == true",
        "self.a meets_fire_rating fire_rating(REI60) == true",
    ] {
        assert!(
            matches!(parse_single_expr(bad), Err(SyntaxError::Parse { .. })),
            "цепочка сравнений `{bad}` обязана давать синтаксическую ошибку"
        );
    }

    // Со скобками вложенное сравнение допустимо и проходит round-trip.
    let ok = parse_single_expr("(self.a < self.b) == true").expect("сравнение в скобках");
    assert_expr_roundtrip(&ok);
}

/// 23. Проверяет приоритет `!` относительно сравнений, `in`, `&&` и сохранение скобок `(!a) == true`.
#[test]
fn unary_not_vs_comparisons_and_in_range() {
    let not_eq = parse_single_expr("!self.a == 1").expect("!a == 1");
    assert!(matches!(
        &not_eq,
        DslExpr::Unary {
            op: UnaryOp::Not,
            expr
        } if matches!(expr.as_ref(), DslExpr::Binary { op: BinaryOp::Eq, .. })
    ));
    assert_expr_roundtrip(&not_eq);

    let not_in = parse_single_expr("!self.x in [0..10]").expect("!x in [0..10]");
    assert!(matches!(
        &not_in,
        DslExpr::Unary {
            op: UnaryOp::Not,
            expr
        } if matches!(expr.as_ref(), DslExpr::InRange { .. })
    ));
    assert_expr_roundtrip(&not_in);

    let not_and = parse_single_expr("!self.a && self.b").expect("!a && b");
    assert!(matches!(
        &not_and,
        DslExpr::Binary {
            op: BinaryOp::And,
            left,
            ..
        } if matches!(left.as_ref(), DslExpr::Unary { op: UnaryOp::Not, .. })
    ));
    assert_expr_roundtrip(&not_and);

    let paren_not_eq = parse_single_expr("(!self.a) == true").expect("(!a) == true");
    assert!(matches!(
        &paren_not_eq,
        DslExpr::Binary {
            op: BinaryOp::Eq,
            left,
            ..
        } if matches!(left.as_ref(), DslExpr::Unary { op: UnaryOp::Not, .. })
    ));
    assert_expr_roundtrip(&paren_not_eq);
}

/// 24. Проверяет однострочные `//` и блочные `/* ... */` комментарии во всех позициях пакета.
#[test]
fn comments_line_and_block_everywhere_in_package() {
    let src = r#"// Ведущий комментарий
/* многострочный
   комментарий перед document */
document /* id */ "doc_comm" {
  code: "СН 1.0", // шифр
  title: "Документ /* не комментарий внутри строки */ // тоже строка",
  references: [/* пусто */],
}

scope {
  jurisdiction: /* РБ */ BY,
  mandatory: mandatory,
  subject: Wall /* базовый класс */,
}

rule "r_comm" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  assert: (self.clear_width /* в метрах */ + 0.1 m) >= /* порог */ 1.2 m,
}
/* завершающий блочный комментарий */
// хвостовой однострочный комментарий без переноса строки"#;
    let pkg = parse_dsl(src).expect("разбор пакета с комментариями");
    assert_eq!(
        pkg.document.title_ru,
        "Документ /* не комментарий внутри строки */ // тоже строка"
    );
    assert_eq!(pkg.rules.len(), 1);
    assert_pkg_roundtrip(&pkg);
}

// ============================================================================
// Группа 5: Все конструкции SmartTables v3 и SubstantiationKind
// ============================================================================

/// 25. Проверяет все 5 `TableDomain`, все 3 `AxisMatchMode`, 3 формы оси `ontology` и все 4 `DslAxisKey`.
#[test]
fn smart_table_all_5_domains_and_all_axis_key_kinds() {
    let src = wrap_pkg(
        r#"table "t_domains" {
  span: "табл. 5.1",
  axes: [
    ax_rat: range rational (0..100] unit m,
    ax_int: range int [-2..50],
    ax_enum: exact enum { @I, @II, @С0 },
    ax_bool: exact bool,
    ax_ont_exact: exact ontology(Wall - IntWall),
    ax_ont_short: ontology(Wall),
    ax_ont_double: ontology ontology(Door),
    ax_interp: interpolate rational [0..10) unit m,
  ],
  interpolation: exact,
  output: quantity(length, m),
  entries: [
    (range (0..50], int_range [-2..5], @I, true, ontology(ExtWall), ontology(Wall), ontology(Door), 0 m) => 1.5 m,
  ],
}"#,
    );
    let pkg = parse_dsl(&src).expect("разбор таблицы со всеми 5 доменами");
    let tbl = &pkg.tables[0];
    assert_eq!(tbl.axes.len(), 8);
    assert!(matches!(
        tbl.axes[0].domain,
        DslDomain::RationalRange {
            inclusive_min: false,
            inclusive_max: true,
            ..
        }
    ));
    assert_eq!(tbl.axes[0].match_mode, AxisMatchMode::Range);
    assert_eq!(tbl.axes[1].domain, DslDomain::IntRange { min: -2, max: 50 });
    assert!(matches!(tbl.axes[2].domain, DslDomain::EnumSet { .. }));
    assert_eq!(tbl.axes[3].domain, DslDomain::BoolDomain);
    assert!(matches!(tbl.axes[4].domain, DslDomain::Ontology(_)));
    assert_eq!(tbl.axes[5].match_mode, AxisMatchMode::Exact);
    assert!(matches!(tbl.axes[5].domain, DslDomain::Ontology(_)));
    assert_eq!(tbl.axes[6].match_mode, AxisMatchMode::Exact);
    assert!(matches!(tbl.axes[6].domain, DslDomain::Ontology(_)));
    assert_eq!(tbl.axes[7].match_mode, AxisMatchMode::Interpolate);

    let keys = &tbl.entries[0].keys;
    assert!(matches!(keys[0], DslAxisKey::RationalRange { .. }));
    assert_eq!(keys[1], DslAxisKey::IntRange { min: -2, max: 5 });
    assert!(matches!(keys[2], DslAxisKey::Exact(DslLit::Enum(_))));
    assert!(matches!(keys[4], DslAxisKey::Ontology(_)));
    assert_pkg_roundtrip(&pkg);
}

/// 26. Проверяет все 4 `InterpolationMode` (вкл. диагонали `main`/`anti` для `simplicial_2d`).
#[test]
fn smart_table_all_4_interpolation_modes_and_diagonals() {
    let cases = [
        ("exact", InterpolationMode::ExactMatch),
        ("linear_1d(0)", InterpolationMode::Interpolate1D { axis: 0 }),
        (
            "simplicial_2d(0, 1, main)",
            InterpolationMode::Interpolate2DSimplicial {
                axis_x: 0,
                axis_y: 1,
                diagonal: SimplicialDiagonal::Main,
            },
        ),
        (
            "simplicial_2d(0, 1, anti)",
            InterpolationMode::Interpolate2DSimplicial {
                axis_x: 0,
                axis_y: 1,
                diagonal: SimplicialDiagonal::Anti,
            },
        ),
        (
            "bilinear_2d(0, 1)",
            InterpolationMode::Interpolate2DBilinear {
                axis_x: 0,
                axis_y: 1,
            },
        ),
    ];
    for (mode_src, expected) in cases {
        let src = wrap_pkg(&format!(
            r#"table "t_interp" {{
  span: "табл. 1",
  axes: [
    x: interpolate rational [0..10] unit m,
    y: interpolate rational [0..10] unit m,
  ],
  interpolation: {mode_src},
  output: quantity(length, m),
  entries: [],
}}"#
        ));
        let pkg = parse_dsl(&src).expect("разбор режима интерполяции");
        assert_eq!(pkg.tables[0].interpolation, expected);
        assert_pkg_roundtrip(&pkg);
    }
}

/// 27. Проверяет все 6 `CellValue`, алиасы `NN`/`not_regulated` и `PROHIBITED`/`prohibited`.
#[test]
fn smart_table_all_6_cell_values_and_aliases() {
    let src = wrap_pkg(
        r#"table "t_cells" {
  span: "табл. 6",
  axes: [
    code: exact enum { @A, @B, @C, @D, @E, @F, @G, @H },
  ],
  interpolation: exact,
  output: quantity(length, m),
  entries: [
    (@A) => NN,
    (@B) => not_regulated,
    (@C) => PROHIBITED,
    (@D) => prohibited,
    (@E) => range [1.2..2.4],
    (@F) => formula(self.clear_width * 2),
    (@G) => cross_ref("5.2.3"),
    (@H) => 3.5 m,
  ],
}"#,
    );
    let pkg = parse_dsl(&src).expect("разбор всех 6 CellValue");
    let cells: Vec<&DslCell> = pkg.tables[0].entries.iter().map(|e| &e.cell).collect();
    assert_eq!(cells[0], &DslCell::NotRegulated);
    assert_eq!(cells[1], &DslCell::NotRegulated);
    assert_eq!(cells[2], &DslCell::Prohibited);
    assert_eq!(cells[3], &DslCell::Prohibited);
    assert_eq!(
        cells[4],
        &DslCell::Range {
            min: frac(6, 5),
            max: frac(12, 5),
        }
    );
    assert!(matches!(cells[5], DslCell::Formula(_)));
    assert_eq!(cells[6], &DslCell::CrossRef("5.2.3".to_owned()));
    assert!(matches!(cells[7], DslCell::Value(DslLit::Quantity { .. })));

    let canonical = format_dsl(&pkg);
    assert!(canonical.contains("=> NN,"));
    assert!(canonical.contains("=> PROHIBITED,"));
    assert!(!canonical.contains("not_regulated"));
    assert!(!canonical.contains("prohibited"));
    assert_pkg_roundtrip(&pkg);
}

/// 28. Проверяет все 4 `ModifierOp` и все 3 `ModifierPolicy` (`cumulative`, `first_match`, `best_of(max/min)`).
#[test]
fn smart_table_all_4_modifier_ops_and_3_policies() {
    let policies = [
        ("cumulative", ModifierPolicy::Cumulative),
        ("first_match", ModifierPolicy::FirstMatch),
        (
            "best_of(max)",
            ModifierPolicy::BestOf(BonusDirection::Maximize),
        ),
        (
            "best_of(min)",
            ModifierPolicy::BestOf(BonusDirection::Minimize),
        ),
    ];
    for (pol_s, expected_pol) in policies {
        let src = wrap_pkg(&format!(
            r#"table "t_mods" {{
  span: "табл. 7",
  axes: [k: exact int [1..5]],
  interpolation: exact,
  output: quantity(area, m2),
  policy: {pol_s},
  entries: [
    (1) => 100 m2,
  ],
  modifiers: [
    "m_scale" {{
      note: "Прим. 1",
      when: self.is_heated == true,
      op: scale(1.25),
    }},
    "m_add" {{
      note: "Прим. 2",
      when: self.floor_index >= 2,
      op: add(15),
    }},
    "m_override" {{
      note: "Прим. 3",
      when: self.has_role(FireBarrier),
      op: override(PROHIBITED),
    }},
    "m_clamp_both" {{
      note: "Прим. 4",
      when: true,
      op: clamp(min: 50, max: 500),
    }},
    "m_clamp_min" {{
      note: "Прим. 5",
      when: true,
      op: clamp(min: 10),
    }},
    "m_clamp_max" {{
      note: "Прим. 6",
      when: true,
      op: clamp(max: 1000),
    }},
  ],
}}"#
        ));
        let pkg = parse_dsl(&src).expect("разбор модификаторов");
        let tbl = &pkg.tables[0];
        assert_eq!(tbl.modifier_policy, expected_pol);
        assert_eq!(tbl.modifiers.len(), 6);
        assert_eq!(tbl.modifiers[0].op, DslModifierOp::Scale(frac(5, 4)));
        assert_eq!(
            tbl.modifiers[1].op,
            DslModifierOp::Add(ExactRational::from_i64(15))
        );
        assert_eq!(
            tbl.modifiers[2].op,
            DslModifierOp::OverrideCell(DslCell::Prohibited)
        );
        assert_eq!(
            tbl.modifiers[3].op,
            DslModifierOp::Clamp {
                min: Some(ExactRational::from_i64(50)),
                max: Some(ExactRational::from_i64(500)),
            }
        );
        assert_eq!(
            tbl.modifiers[4].op,
            DslModifierOp::Clamp {
                min: Some(ExactRational::from_i64(10)),
                max: None,
            }
        );
        assert_eq!(
            tbl.modifiers[5].op,
            DslModifierOp::Clamp {
                min: None,
                max: Some(ExactRational::from_i64(1000)),
            }
        );
        assert_pkg_roundtrip(&pkg);
    }
}

/// 29. Проверяет все 8 `DslOutputType` и все 8 `TableCmpOp` в `check_table`.
#[test]
fn smart_table_all_8_output_types_and_check_table_8_cmp_ops() {
    let outputs = [
        (
            "quantity(length, m)",
            DslOutputType::Quantity {
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            },
        ),
        (
            "range(length, m)",
            DslOutputType::Range {
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            },
        ),
        ("int", DslOutputType::Int),
        ("bool", DslOutputType::Bool),
        ("string", DslOutputType::String),
        ("date", DslOutputType::Date),
        ("fire_rating", DslOutputType::FireRating),
        (
            "enum { @С0, @С1 }",
            DslOutputType::Enum {
                allowed_values: vec!["С0".to_owned(), "С1".to_owned()],
            },
        ),
    ];
    for (out_s, expected) in outputs {
        let src = wrap_pkg(&format!(
            r#"table "t_out" {{
  span: "табл. 1",
  axes: [b: exact bool],
  interpolation: exact,
  output: {out_s},
  entries: [],
}}"#
        ));
        let pkg = parse_dsl(&src).expect("разбор output");
        assert_eq!(pkg.tables[0].output_type, expected);
        assert_pkg_roundtrip(&pkg);
    }

    let cmps = [
        ("==", TableCmpOp::Eq),
        ("!=", TableCmpOp::Neq),
        ("<", TableCmpOp::Lt),
        ("<=", TableCmpOp::Le),
        (">", TableCmpOp::Gt),
        (">=", TableCmpOp::Ge),
        ("meets_fire_rating", TableCmpOp::MeetsFireRating),
        ("in_range", TableCmpOp::InRange),
    ];
    for (cmp_s, expected_cmp) in cmps {
        let src = wrap_pkg(&format!(
            r#"rule "r_tbl" {{
  clause: "5.1",
  span: "п. 5.1",
  modality: must,
  check_table: self.clear_width {cmp_s} "t_out"(self.is_heated),
}}"#
        ));
        let pkg = parse_dsl(&src).expect("разбор check_table");
        assert!(matches!(
            pkg.rules[0].body,
            DslRuleBody::TableCheck { cmp, .. } if cmp == expected_cmp
        ));
        assert_pkg_roundtrip(&pkg);
    }
}

/// 30. Проверяет все 5 `SubstantiationKind` и оба синонима (`modeling_report`/`simulation_study`, `expert_opinion`/`expert_conclusion`).
#[test]
fn substantiation_kind_all_5_variants_and_both_synonyms() {
    let src = wrap_pkg(
        r#"rule "r_syn_1" {
  clause: "6.1",
  span: "п. 6.1",
  modality: must,
  assert: self.clear_width >= 1.2 m,
  alternatives: [self.has_role(FireBarrier)],
  substantiations: [
    fire_risk_calculation,
    special_technical_conditions,
    test_protocol,
    modeling_report,
    expert_opinion,
  ],
}

rule "r_syn_2" {
  clause: "6.2",
  span: "п. 6.2",
  modality: must,
  assert: self.clear_width >= 1.2 m,
  substantiations: [
    fire_risk_calculation,
    special_technical_conditions,
    test_protocol,
    simulation_study,
    expert_conclusion,
  ],
}"#,
    );
    let pkg = parse_dsl(&src).expect("разбор substantiations и синонимов");
    let expected = vec![
        SubstantiationKind::FireRiskCalculation,
        SubstantiationKind::SpecialTechnicalConditions,
        SubstantiationKind::TestProtocol,
        SubstantiationKind::ModelingReport,
        SubstantiationKind::ExpertOpinion,
    ];
    let DslRuleBody::Assertion {
        alternatives: alt1, ..
    } = &pkg.rules[0].body
    else {
        unreachable!("ожидалось Assertion");
    };
    let DslRuleBody::Assertion {
        alternatives: alt2, ..
    } = &pkg.rules[1].body
    else {
        unreachable!("ожидалось Assertion");
    };
    assert_eq!(alt1.allowed_substantiations, expected);
    assert_eq!(alt2.allowed_substantiations, expected);
    // Канонический вывод `format_dsl` обязан печатать именно `modeling_report` и `expert_opinion`.
    let formatted = format_dsl(&pkg);
    assert!(formatted.contains("modeling_report"));
    assert!(formatted.contains("expert_opinion"));
    assert!(!formatted.contains("simulation_study"));
    assert!(!formatted.contains("expert_conclusion"));
    assert_pkg_roundtrip(&pkg);
}

// ============================================================================
// Группа 6: lower_package и compile_dsl
// ============================================================================

/// 31. Проверяет 4-уровневый `Scope Inheritance` (`document → chapter → clause → rule`).
#[test]
fn lower_4_level_scope_inheritance_doc_chapter_clause_rule() {
    let env = DslTestEnv::new();
    let src = r#"document "doc_inh" {
  code: "ТР ЕАЭС 043/2017",
  title: "Наследование областей",
  references: [],
}

scope {
  jurisdiction: EAEU,
  mandatory: voluntary,
  lifecycle: [new_build, reconstruction, overhaul],
  effective_from: 2020-01-01,
  facility: Building,
  subject: Wall,
}

chapter "ch_1" {
  scope {
    jurisdiction: BY,
    mandatory: mandatory,
    lifecycle: [new_build, reconstruction],
    effective_until: 2030-12-31,
  }

  clause "cl_1_1" {
    scope {
      subject: ExtWall with External,
    }

    rule "r_deep" {
      clause: "1.1.1",
      span: "п. 1.1.1",
      modality: must,
      scope {
        lifecycle: [new_build],
        effective_from: 2022-06-01,
        subject: ExtWall without FireBarrier,
      },
      assert: self.thickness >= 0.25 m,
    }
  }

  rule "r_chapter_direct" {
    clause: "1.2",
    span: "п. 1.2",
    modality: recommended,
    assert: self.thickness >= 0.15 m,
  }
}

clause "cl_top" {
  scope {
    subject: IntWall,
  }
  rule "r_clause_top" {
    clause: "2.1",
    span: "п. 2.1",
    modality: may,
    assert: self.thickness >= 0.1 m,
  }
}

rule "r_pkg_top" {
  clause: "3.1",
  span: "п. 3.1",
  modality: must,
  assert: self.thickness >= 0.1 m,
}
"#;
    let (pkg, report) = compile_dsl(src, &env.graph, &env.closure).expect("compile_dsl");
    assert_eq!(pkg.rules.len(), 4);
    assert_eq!(report.rule_profiles.len(), 4);

    let r_deep = pkg
        .rules
        .iter()
        .find(|r| r.id == "r_deep")
        .expect("правило r_deep");
    let sel = &r_deep.selector;
    assert_eq!(sel.regulatory_scope.jurisdiction, Jurisdiction::By);
    assert_eq!(
        sel.regulatory_scope.mandatory_level,
        MandatoryLevel::Mandatory
    );
    assert_eq!(
        sel.regulatory_scope.lifecycle_scope,
        vec![LifecycleScope::NewBuild]
    );
    assert_eq!(sel.regulatory_scope.effective_from, Some(date(2022, 6, 1)));
    assert_eq!(
        sel.regulatory_scope.effective_until,
        Some(date(2030, 12, 31))
    );
    assert_eq!(sel.subject_scope.include_classes, vec![env.ext_wall]);
    assert_eq!(
        sel.subject_scope.required_roles,
        vec![
            env.graph
                .root_role_id(UpperRoleKind::External)
                .expect("External")
        ]
    );
    assert_eq!(
        sel.subject_scope.excluded_roles,
        vec![
            env.graph
                .root_role_id(UpperRoleKind::FireBarrier)
                .expect("FireBarrier")
        ]
    );
    assert!(sel.facility_scope.is_some());

    let r_top = pkg
        .rules
        .iter()
        .find(|r| r.id == "r_clause_top")
        .expect("r_clause_top");
    assert_eq!(
        r_top.selector.subject_scope.include_classes,
        vec![env.int_wall]
    );
}

/// 32. Проверяет sound `RuleSelector`: при чистом `when` извлекает CSC-предикаты, при `derived` очищает их (Fail-Closed).
#[test]
fn lower_sound_rule_selector_excludes_derived_and_non_csc_types() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"derived derived_l1 on Wall {
  span: "п. 2.1",
  expr: self.clear_width * self.ceiling_height,
}

rule "r_sel_clean" {
  clause: "3.1",
  span: "п. 3.1",
  modality: must,
  when: self.clear_width >= 1.2 m
    && self.is_heated
    && self.fire_class in {@С0, @С1}
    && self.fire_rating == fire_rating(REI60),
  assert: self.thickness >= 0.2 m,
}

rule "r_sel_dirty_derived" {
  clause: "3.2",
  span: "п. 3.2",
  modality: must,
  when: self.clear_width >= 1.2 m
    && self.is_heated
    && self.derived_l1 >= 10 m2,
  assert: self.thickness >= 0.2 m,
}"#,
    );
    let (pkg, _report) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    let clean = &pkg.rules[0];
    let dirty = &pkg.rules[1];
    let std_props = env.graph.standard_props().expect("StandardProps");

    // 1. Чистое правило: вошли ровно 3 безопасных CSC-предиката (без не-CSC `fire_rating`), pushdown звучен.
    let preds = &clean.selector.context_predicates;
    assert_eq!(preds.len(), 3, "фактические предикаты: {preds:?}");
    assert!(preds.iter().any(|p| matches!(
        p,
        SelectorPredicate::PropCmp {
            prop,
            op: SelectorCmpOp::Ge,
            ..
        } if *prop == std_props.clear_width
    )));
    assert!(preds.iter().any(|p| matches!(
        p,
        SelectorPredicate::PropBool { prop, expected: true } if *prop == env.prop_is_heated
    )));
    assert!(preds.iter().any(|p| matches!(
        p,
        SelectorPredicate::PropIn { prop, .. } if *prop == env.prop_fire_class
    )));
    assert!(!preds.iter().any(|p| p.prop_id() == env.prop_fire_rating));
    assert!(clean.is_pushdown_safe(&env.graph, &pkg.derived_properties));

    // 2. Правило с `derived_l1` в `when`: pushdown мог бы скрыть `Err`, поэтому `context_predicates` очищается!
    assert!(
        dirty.selector.context_predicates.is_empty(),
        "при наличии derived в when ранний pushdown обязан сбрасываться"
    );
    assert!(dirty.is_pushdown_safe(&env.graph, &pkg.derived_properties));
}

/// 33. Проверяет автоматическую стратификацию `DerivedProperties` на 3 слоя (включая обратный порядок объявления).
#[test]
fn compile_dsl_derived_properties_3_layer_stratification() {
    let env = DslTestEnv::new();
    let std_props = env.graph.standard_props().expect("StandardProps");
    // Намеренно объявляем свойства в обратном порядке: слой 3 → слой 2 → слой 1.
    let src = wrap_pkg(
        r#"derived derived_l3 on Wall {
  span: "п. 4.3",
  expr: self.derived_l2 * 2,
}

derived derived_l2 on Wall {
  span: "п. 4.2",
  expr: self.derived_l1 + 5 m2,
}

derived derived_l1 on Wall {
  span: "п. 4.1",
  expr: self.clear_width * self.ceiling_height,
}

rule "r_der" {
  clause: "4.4",
  span: "п. 4.4",
  modality: must,
  assert: self.derived_l3 >= 20 m2,
}"#,
    );
    let (pkg, _report) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    assert_eq!(pkg.derived_properties.len(), 3);

    // `stratify_derived` сортирует по слоям 1 → 2 → 3 и заполняет `depends_on` (включая базовые свойства).
    assert_eq!(pkg.derived_properties[0].prop_id, env.prop_derived_l1);
    assert_eq!(pkg.derived_properties[0].layer, 1);
    assert!(
        pkg.derived_properties[0]
            .depends_on
            .contains(&std_props.clear_width)
    );
    assert!(
        pkg.derived_properties[0]
            .depends_on
            .contains(&std_props.ceiling_height)
    );
    assert!(
        !pkg.derived_properties[0]
            .depends_on
            .contains(&env.prop_derived_l2)
    );

    assert_eq!(pkg.derived_properties[1].prop_id, env.prop_derived_l2);
    assert_eq!(pkg.derived_properties[1].layer, 2);
    assert_eq!(
        pkg.derived_properties[1].depends_on,
        vec![env.prop_derived_l1]
    );

    assert_eq!(pkg.derived_properties[2].prop_id, env.prop_derived_l3);
    assert_eq!(pkg.derived_properties[2].layer, 3);
    assert_eq!(
        pkg.derived_properties[2].depends_on,
        vec![env.prop_derived_l2]
    );
}

/// 34. Проверяет автоматический вывод всех 5 уровней решётки `DecidabilityProfile`.
#[test]
fn compile_dsl_auto_infers_all_5_decidability_profiles() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"table "t_lin" {
  span: "табл. 1",
  axes: [k: exact enum { @С0, @С1 }],
  interpolation: exact,
  output: quantity(length, m),
  entries: [
    (@С0) => 1.2 m,
    (@С1) => 1.5 m,
  ],
}

table "t_bilin" {
  span: "табл. 2",
  axes: [
    x: interpolate rational [0..10] unit m,
    y: interpolate rational [0..10] unit m,
  ],
  interpolation: bilinear_2d(0, 1),
  output: quantity(length, m),
  entries: [
    (0 m, 0 m) => 1 m,
    (10 m, 0 m) => 2 m,
    (0 m, 10 m) => 3 m,
    (10 m, 10 m) => 4 m,
  ],
}

rule "r_linear" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  assert: self.clear_width >= 1.2 m,
}

rule "r_table" {
  clause: "1.2",
  span: "п. 1.2",
  modality: must,
  check_table: self.clear_width <= "t_lin"(self.fire_class),
}

rule "r_agg" {
  clause: "1.3",
  span: "п. 1.3",
  modality: must,
  assert: count(d in Door scope per_storey) >= 2,
}

rule "r_nonlinear" {
  clause: "1.4",
  span: "п. 1.4",
  modality: must,
  check_table: self.thickness <= "t_bilin"(self.clear_width, self.ceiling_height),
}

rule "r_spatial" {
  clause: "1.5",
  span: "п. 1.5",
  modality: must,
  assert: spatial.clear_distance(same_storey, target: Door) >= 1.5 m,
}"#,
    );
    let (pkg, report) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    let expected = [
        ("r_linear", DecidabilityProfile::DecidableLinear),
        ("r_table", DecidabilityProfile::DecidableTable),
        ("r_agg", DecidabilityProfile::AggregateBounded),
        ("r_nonlinear", DecidabilityProfile::NonlinearBestEffort),
        ("r_spatial", DecidabilityProfile::SpatialOracle),
    ];
    for (id, prof) in expected {
        let rule = pkg
            .rules
            .iter()
            .find(|r| r.id == id)
            .expect("правило найдено");
        assert_eq!(rule.profile, prof, "неверный профиль у правила `{id}`");
        assert_eq!(report.rule_profiles.get(id), Some(&prof));
    }
}

/// 35. Проверяет резолвинг `RelationId` в `RelatedProp` (`0..1`) и `Aggregate.via_relation` (`0..*`).
#[test]
fn compile_dsl_resolves_relations_in_related_prop_and_aggregate_via() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"rule "r_rel" {
  clause: "7.1",
  span: "п. 7.1",
  modality: must,
  assert: self.located_in_space->ceiling_height >= 2.5 m
    && count(d in Door via has_doors scope per_space) >= 1,
}"#,
    );
    let (pkg, _report) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    let RuleBody::Assertion {
        target:
            Expr::Binary {
                op: BinaryOp::And,
                left,
                right,
            },
        ..
    } = &pkg.rules[0].body
    else {
        unreachable!("ожидалась конъюнкция");
    };
    assert!(matches!(
        left.as_ref(),
        Expr::Binary {
            left: l,
            ..
        } if matches!(l.as_ref(), Expr::RelatedProp { relation, .. } if *relation == env.rel_located_in)
    ));
    assert!(matches!(
        right.as_ref(),
        Expr::Binary {
            left: l,
            ..
        } if matches!(l.as_ref(), Expr::Aggregate { via_relation: Some(r), .. } if *r == env.rel_has_doors)
    ));
}

/// 36. Проверяет значения `verifiability` по умолчанию, все 4 значения `ClauseVerifiability`, `overrides` и `exclude_when`.
#[test]
fn compile_dsl_end_to_end_rules_verifiability_defaults_and_overrides() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"rule "r_base" {
  clause: "8.1",
  span: "п. 8.1",
  modality: must,
  authority_rank: 10,
  assert: self.clear_width >= 1 m,
}

rule "r_override" {
  clause: "8.2",
  span: "п. 8.2",
  verifiability: requires_calc_artifact,
  modality: must_not,
  authority_rank: 20,
  exclude_when: self.has_role(WetZone),
  overrides: ["r_base"],
  assert: self.clear_width < 0.8 m,
  alternatives: [self.is_heated == true],
  substantiations: [fire_risk_calculation],
}

rule "r_manual_default" {
  clause: "8.3",
  span: "п. 8.3",
  modality: recommended,
  manual: "Проверить сертификат соответствия конструкции",
  evidence: ["Сертификат пожарной безопасности", "Протокол испытаний"],
}

rule "r_def_scope" {
  clause: "8.4",
  span: "п. 8.4",
  verifiability: definition_or_scope,
  modality: may,
  manual: "Терминологическое определение без прямой проверки",
}"#,
    );
    let (pkg, _report) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    assert_eq!(
        pkg.rules[0].verifiability,
        ClauseVerifiability::ExecutableNative
    );
    assert_eq!(pkg.rules[0].authority_rank, 10);
    assert_eq!(
        pkg.rules[1].verifiability,
        ClauseVerifiability::RequiresCalcArtifact
    );
    assert_eq!(pkg.rules[1].overrides, vec!["r_base".to_owned()]);
    assert!(pkg.rules[1].exclude_when.is_some());
    assert_eq!(
        pkg.rules[2].verifiability,
        ClauseVerifiability::DocumentOnly
    );
    assert_eq!(
        pkg.rules[3].verifiability,
        ClauseVerifiability::DefinitionOrScope
    );
}

// ============================================================================
// Группа 7: Round-trip, идемпотентность и proptest!
// ============================================================================

/// 37. Проверяет полный round-trip и идемпотентность крупного пакета со всеми секциями.
#[test]
fn full_package_roundtrip_and_formatter_idempotence() {
    let src = r#"document "sn_full_rt" {
  code: "СН 2.02.05-2020",
  title: "Пожарная безопасность зданий и сооружений",
  references: ["ТКП 45-2.02-315-2018", "ГОСТ 30247.0"],
}

scope {
  jurisdiction: BY,
  mandatory: mandatory,
  lifecycle: [new_build, reconstruction],
  effective_from: 2021-02-01,
  effective_until: 2035-12-31,
  facility: Building,
  subject: [Wall, Door] - IntWall with External without WetZone,
}

derived derived_l1 on Wall {
  span: "п. 4.1",
  expr: round(self.clear_width * self.ceiling_height, 0.01, m2, half_even),
}

table "t_fire" {
  span: "табл. 4",
  axes: [
    cls: exact enum { @С0, @С1 },
    h: interpolate rational [0..50] unit m,
  ],
  interpolation: linear_1d(1),
  output: fire_rating,
  policy: best_of(max),
  entries: [
    (@С0, 0 m) => fire_rating(REI45),
    (@С0, 50 m) => fire_rating(REI120),
    (@С1, 0 m) => NN,
    (@С1, 50 m) => PROHIBITED,
  ],
  modifiers: [
    "fn_1" {
      note: "Прим. 1",
      when: self.has_role(FireBarrier),
      op: override(fire_rating(REI150)),
    },
  ],
}

chapter "ch_fire" {
  scope {}
  clause "cl_5_1" {
    scope {
      subject: ExtWall,
    }
    rule "r_tbl_check" {
      clause: "5.1.1",
      span: "п. 5.1.1",
      verifiability: executable_native,
      modality: must,
      authority_rank: 5,
      when: self.floor_index >= 0 && !self.is_heated == false,
      exclude_when: self.has_role(WetZone),
      overrides: ["r_old"],
      check_table: self.fire_rating meets_fire_rating "t_fire"(self.fire_class, self.fire_height),
      alternatives: [self.fire_rating meets_fire_rating fire_rating(REI180)],
      substantiations: [fire_risk_calculation, modeling_report],
    }
  }
  rule "r_manual" {
    clause: "5.2",
    span: "п. 5.2",
    verifiability: document_only,
    modality: recommended,
    authority_rank: 1,
    manual: "Проверить проект организации пожаротушения",
    evidence: ["Раздел ПБ"],
  }
}

clause "cl_free" {
  rule "r_free" {
    clause: "9.1",
    span: "п. 9.1",
    modality: may,
    assert: spatial.egress_path_length(global_graph, target: Door with EscapeRoute, max_len = 25 m) <= 25 m,
  }
}

rule "r_top" {
  clause: "10.1",
  span: "п. 10.1",
  modality: must_not,
  assert: sum(d in Door scope per_storey where d.clear_width > 0 m : d.clear_width unit m) < 0.8 m,
}
"#;
    let ast1 = parse_dsl(src).expect("разбор полного пакета");
    assert_pkg_roundtrip(&ast1);
}

/// 38. Проверяет канонизацию пробелов, отсутствующих хвостовых запятых и синонимов.
#[test]
fn whitespace_and_trailing_commas_canonicalized_idempotently() {
    let messy = "document\t\"d1\"\n{\tcode:\"СН 1\",title:\"Заголовок\"}\nscope{jurisdiction:RU,mandatory:voluntary,subject:Wall}\ntable \"t1\"{span:\"т.1\",axes:[a:ontology(Wall)],output:int,entries:[(ontology(Wall))=>not_regulated,(ontology(Door))=>prohibited]}\nrule \"r1\"{clause:\"1\",span:\"п.1\",modality:must,assert:50‰==50 permille,substantiations:[modeling_report,expert_opinion]}";
    let ast1 = parse_dsl(messy).expect("разбор неформатированного входа");
    let canonical1 = format_dsl(&ast1);
    let ast2 = parse_dsl(&canonical1).expect("разбор канонического выхода");
    assert_eq!(ast1, ast2);
    let canonical2 = format_dsl(&ast2);
    assert_eq!(canonical1, canonical2);
}

/// Стратегия генерации валидного `ExactRational` с целыми, дробями, отрицательными и `> i64::MAX`.
fn arb_exact_rational() -> impl Strategy<Value = ExactRational> {
    prop_oneof![
        4 => (-10_000i64..=10_000).prop_map(ExactRational::from_i64),
        4 => (-10_000i64..=10_000, 1i64..=500)
            .prop_map(|(n, d)| frac(i128::from(n), i128::from(d))),
        1 => prop_oneof![
            Just(ExactRational::from_i128(i128::from(i64::MAX) + 1)),
            Just(ExactRational::from_i128(i128::from(i64::MIN) - 1)),
            Just(frac(i128::from(i64::MAX) * 3 + 1, 7)),
        ],
    ]
}

/// Стратегия генерации валидного строкового литерала с ASCII, кириллицей и спецсимволами экранирования.
fn arb_dsl_string() -> impl Strategy<Value = String> {
    let alphabet: Vec<char> = vec![
        'a', 'Z', '0', ' ', '-', '_', '"', '\\', '\n', '\t', '\r', 'А', 'я', 'Ё', '№', '°',
    ];
    prop::collection::vec(prop::sample::select(alphabet), 0..=24)
        .prop_map(|chars| chars.into_iter().collect())
}

/// Стратегия генерации валидного кода перечисления `@ENUM` (латиница, цифры, кириллица, `-`, `.`).
fn arb_enum_code() -> impl Strategy<Value = String> {
    let seg_chars: Vec<char> = vec!['A', 'Z', '0', '9', '_', '-', 'С', 'К', 'Ф', 'Н', 'Г'];
    let seg = prop::collection::vec(prop::sample::select(seg_chars), 1..=4)
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop::collection::vec(seg, 1..=3).prop_map(|parts| parts.join("."))
}

/// Стратегия генерации валидной календарной даты `NormDate`.
fn arb_norm_date() -> impl Strategy<Value = NormDate> {
    (1970u16..=2099, 1u8..=12, 1u8..=28).prop_map(|(y, m, d)| date(y, m, d))
}

/// Стратегия генерации непустого `FireResistanceRating`.
fn arb_fire_rating() -> impl Strategy<Value = FireResistanceRating> {
    let mins = prop::sample::select(vec![15u16, 30, 45, 60, 90, 120, 150, 180, 240]);
    (
        prop::option::of(mins.clone()),
        prop::option::of(mins.clone()),
        prop::option::of(mins.clone()),
        prop::option::of(mins.clone()),
        prop::option::of(mins),
        15u16..=240,
    )
        .prop_map(|(r, e, i, w, s, fallback)| {
            let mut fr = FireResistanceRating { r, e, i, w, s };
            if fr.is_empty() {
                fr.r = Some(fallback);
            }
            fr
        })
}

/// Стратегия генерации произвольного валидного `DslLit` всех 9 вариантов.
fn arb_dsl_lit() -> impl Strategy<Value = DslLit> {
    let units_vec: Vec<UnitOfMeasure> = ALL_53_UNITS.iter().map(|&(u, _)| u).collect();
    let slope_units = vec![
        UnitOfMeasure::Ratio,
        UnitOfMeasure::Percent,
        UnitOfMeasure::Permille,
    ];
    let classes = vec!["Wall", "Door", "Space", "ExtWall", "Slab"];
    prop_oneof![
        2 => any::<i64>().prop_map(DslLit::Int),
        2 => arb_exact_rational().prop_map(DslLit::Rational),
        2 => (arb_exact_rational(), prop::sample::select(units_vec)).prop_map(|(value, unit)| {
            DslLit::Quantity {
                value,
                quantity: unit.quantity(),
                unit,
            }
        }),
        1 => (arb_exact_rational(), prop::sample::select(slope_units)).prop_map(|(value, unit)| {
            DslLit::Quantity {
                value,
                quantity: PhysicalQuantity::Slope,
                unit,
            }
        }),
        1 => any::<bool>().prop_map(DslLit::Bool),
        1 => arb_dsl_string().prop_map(DslLit::String),
        1 => arb_enum_code().prop_map(DslLit::Enum),
        1 => arb_norm_date().prop_map(DslLit::Date),
        1 => arb_fire_rating().prop_map(DslLit::FireRating),
        1 => prop::sample::select(classes).prop_map(|c| DslLit::Class(c.to_owned())),
    ]
}

/// Стратегия генерации валидной онтологической области `DslOntologyScope`.
fn arb_ont_scope() -> impl Strategy<Value = DslOntologyScope> {
    let cls = vec!["Wall", "Door", "Space", "Slab", "Window"];
    let roles = vec!["External", "Internal", "FireBarrier", "WetZone"];
    (
        prop::collection::vec(prop::sample::select(cls.clone()), 1..=2),
        prop::collection::vec(prop::sample::select(cls), 0..=1),
        prop::collection::vec(prop::sample::select(roles.clone()), 0..=1),
        prop::collection::vec(prop::sample::select(roles), 0..=1),
    )
        .prop_map(|(ic, ec, rr, er)| DslOntologyScope {
            include_classes: ic.into_iter().map(str::to_owned).collect(),
            exclude_classes: ec.into_iter().map(str::to_owned).collect(),
            required_roles: rr.into_iter().map(str::to_owned).collect(),
            excluded_roles: er.into_iter().map(str::to_owned).collect(),
        })
}

/// Стратегия генерации произвольных деревьев `DslExpr` глубиной до 4–5 со всеми 18 вариантами.
fn arb_dsl_expr() -> impl Strategy<Value = DslExpr> {
    let props = vec![
        "clear_width",
        "area",
        "thickness",
        "is_heated",
        "fire_class",
    ];
    let vars = vec!["el", "d", "sp", "item"];
    let rels = vec!["located_in_space", "has_doors"];
    let roles = vec!["External", "FireBarrier", "EscapeRoute"];
    let classes = vec!["Wall", "ExtWall", "Door"];
    let proj_fields: Vec<ProjectContextField> =
        ALL_10_PROJECT_FIELDS.iter().map(|&(f, _)| f).collect();
    let site_fields: Vec<SiteContextField> = ALL_5_SITE_FIELDS.iter().map(|&(f, _)| f).collect();

    let leaf = prop_oneof![
        3 => arb_dsl_lit().prop_map(DslExpr::Literal),
        2 => prop::sample::select(props.clone()).prop_map(|p| DslExpr::SelfProp(p.to_owned())),
        1 => Just(DslExpr::SelfClass),
        1 => (prop::sample::select(vars.clone()), prop::sample::select(props.clone()))
            .prop_map(|(v, p)| DslExpr::VarProp {
                var: v.to_owned(),
                prop: p.to_owned(),
            }),
        1 => (prop::sample::select(rels.clone()), prop::sample::select(props.clone()))
            .prop_map(|(r, p)| DslExpr::RelatedProp {
                relation: r.to_owned(),
                prop: p.to_owned(),
            }),
        1 => prop::sample::select(proj_fields).prop_map(DslExpr::ProjectField),
        1 => prop::sample::select(site_fields).prop_map(DslExpr::SiteField),
        1 => prop::sample::select(roles).prop_map(|r| DslExpr::HasRole(r.to_owned())),
        1 => prop::sample::select(classes).prop_map(|c| DslExpr::IsClass(c.to_owned())),
    ];

    let all_bins = vec![
        BinaryOp::Add,
        BinaryOp::Sub,
        BinaryOp::Mul,
        BinaryOp::Div,
        BinaryOp::Eq,
        BinaryOp::Neq,
        BinaryOp::Lt,
        BinaryOp::Le,
        BinaryOp::Gt,
        BinaryOp::Ge,
        BinaryOp::MeetsFireRating,
        BinaryOp::And,
        BinaryOp::Or,
        BinaryOp::Implies,
    ];
    let all_unaries = vec![UnaryOp::Not, UnaryOp::Neg, UnaryOp::Abs];
    let all_rounds = vec![
        RoundMode::Floor,
        RoundMode::Ceil,
        RoundMode::HalfUp,
        RoundMode::HalfEven,
    ];
    let all_agg_ops = vec![
        AggregateOp::All,
        AggregateOp::Any,
        AggregateOp::Count,
        AggregateOp::Sum,
        AggregateOp::Min,
        AggregateOp::Max,
    ];
    let all_agg_scopes = vec![
        AggregationScope::PerSpace,
        AggregationScope::PerStorey,
        AggregationScope::PerFireCompartment,
        AggregationScope::PerSection,
        AggregationScope::PerFederation,
    ];
    let all_preds: Vec<SpatialPredicateKind> =
        ALL_10_SPATIAL_PREDS.iter().map(|&(p, _)| p).collect();
    let sample_units = vec![
        UnitOfMeasure::Meter,
        UnitOfMeasure::Millimeter,
        UnitOfMeasure::SquareMeter,
        UnitOfMeasure::Percent,
    ];

    leaf.prop_recursive(4, 48, 3, move |inner| {
        let spatial_loc = prop_oneof![
            (0u32..=5000).prop_map(|halo_mm| SpatialLocality::LocalTile { halo_mm }),
            Just(SpatialLocality::SameStorey),
            Just(SpatialLocality::AdjacentStorey),
            Just(SpatialLocality::GlobalGraph),
        ];
        prop_oneof![
            3 => (prop::sample::select(all_unaries.clone()), inner.clone())
                .prop_map(|(op, e)| DslExpr::Unary { op, expr: Box::new(e) }),
            4 => (prop::sample::select(all_bins.clone()), inner.clone(), inner.clone())
                .prop_map(|(op, l, r)| DslExpr::Binary {
                    op,
                    left: Box::new(l),
                    right: Box::new(r),
                }),
            1 => (
                inner.clone(),
                (1i64..=100, 1i64..=20).prop_map(|(n, d)| frac(i128::from(n), i128::from(d))),
                prop::option::of(prop::sample::select(sample_units.clone())),
                prop::sample::select(all_rounds.clone()),
            )
                .prop_map(|(e, step, unit, mode)| DslExpr::Round {
                    expr: Box::new(e),
                    step,
                    unit,
                    mode,
                }),
            2 => (inner.clone(), inner.clone(), inner.clone()).prop_map(|(c, t, e)| DslExpr::If {
                cond: Box::new(c),
                then_branch: Box::new(t),
                else_branch: Box::new(e),
            }),
            2 => (
                inner.clone(),
                inner.clone(),
                inner.clone(),
                any::<bool>(),
                any::<bool>(),
            )
                .prop_map(|(e, min, max, inclusive_min, inclusive_max)| {
                    make_in_range(e, min, max, inclusive_min, inclusive_max)
                }),
            1 => (inner.clone(), prop::collection::vec(arb_dsl_lit(), 1..=3))
                .prop_map(|(e, values)| DslExpr::InSet {
                    expr: Box::new(e),
                    values,
                }),
            1 => (
                prop::sample::select(vec!["t_a", "t_b", "t_fire"]),
                prop::collection::vec(inner.clone(), 0..=2),
            )
                .prop_map(|(tid, args)| DslExpr::TableLookup {
                    table_id: tid.to_owned(),
                    args,
                }),
            1 => (
                prop::sample::select(all_agg_ops.clone()),
                prop::sample::select(vars.clone()),
                arb_ont_scope(),
                prop::option::of(prop::sample::select(rels.clone())),
                prop::sample::select(all_agg_scopes.clone()),
                prop::option::of(prop::sample::select(props.clone())),
                prop::option::of(inner.clone()),
                prop::option::of(inner.clone()),
                prop::option::of(prop::sample::select(sample_units.clone())),
            )
                .prop_map(
                    |(op, var, target_scope, via_rel, agg_scope, grp, flt, bd, result_unit)| {
                        DslExpr::Aggregate {
                            op,
                            var: var.to_owned(),
                            target_scope,
                            via_relation: via_rel.map(str::to_owned),
                            agg_scope,
                            group_by: grp.map(str::to_owned),
                            filter: flt.map(Box::new),
                            body: bd.map(Box::new),
                            result_unit,
                        }
                    },
                ),
            1 => (
                prop::sample::select(all_preds.clone()),
                spatial_loc,
                prop::option::of(arb_ont_scope()),
                prop::option::of(inner.clone()),
                prop::option::of(inner),
            )
                .prop_map(|(predicate, locality, target_scope, p1, p2)| {
                    let mut params = Vec::new();
                    if let Some(v1) = p1 {
                        params.push(("min_dist".to_owned(), v1));
                    }
                    if let Some(v2) = p2 {
                        params.push(("max_len".to_owned(), v2));
                    }
                    DslExpr::SpatialCall {
                        predicate,
                        locality,
                        target_scope,
                        params,
                    }
                }),
        ]
    })
}

/// Строит тестовый генератор `InRange` (включая границы `@ENUM` непосредственно перед `..`).
fn make_in_range(
    e: DslExpr,
    min: DslExpr,
    max: DslExpr,
    inclusive_min: bool,
    inclusive_max: bool,
) -> DslExpr {
    DslExpr::InRange {
        expr: Box::new(e),
        min: Box::new(min),
        max: Box::new(max),
        inclusive_min,
        inclusive_max,
    }
}

#[test]
#[allow(clippy::expect_used)]
fn in_range_with_enum_bounds_does_not_consume_dots() {
    let src = r#"
document "enum-range" { code: "ER", title: "Тест диапазона с ENUM", references: [] }
scope { jurisdiction: BY, mandatory: mandatory, subject: Space }
rule "r1" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  assert: self.code in [@A..@B] && self.fclass in (@Ф1.3..@Ф4.3],
}
"#;
    let ast = parse_dsl(src).expect("парсинг InRange с @ENUM перед `..` обязан пройти");
    let formatted = format_dsl(&ast);
    let reparsed = parse_dsl(&formatted).expect("round-trip InRange с @ENUM обязан пройти");
    assert_eq!(reparsed, ast);
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 256,
        ..ProptestConfig::default()
    })]

    /// 39. Proptest: любой валидный `DslLit` (вкл. произвольные `ExactRational`) проходит точный round-trip.
    #[test]
    fn proptest_arbitrary_dsl_lit_and_exact_rational_roundtrip(lit in arb_dsl_lit()) {
        let pkg = pkg_with_expr(DslExpr::Literal(lit));
        let formatted1 = format_dsl(&pkg);
        let reparsed = parse_dsl(&formatted1);
        prop_assert_eq!(reparsed.as_ref(), Ok(&pkg));
        let formatted2 = format_dsl(&pkg);
        prop_assert_eq!(formatted1, formatted2);
    }

    /// 40. Proptest: произвольное дерево `DslExpr` глубиной до 4–5 (все 18 вариантов) проходит round-trip и идемпотентно.
    #[test]
    fn proptest_arbitrary_dsl_expr_tree_depth_5_roundtrip(expr in arb_dsl_expr()) {
        let pkg = pkg_with_expr(expr);
        let formatted1 = format_dsl(&pkg);
        let parsed = parse_dsl(&formatted1);
        prop_assert!(parsed.is_ok(), "ошибка разбора: {:?}\nDSL:\n{}", parsed.err(), formatted1);
        if let Ok(ast2) = parsed {
            prop_assert_eq!(&pkg, &ast2);
            let formatted2 = format_dsl(&ast2);
            prop_assert_eq!(formatted1, formatted2);
        }
    }
}

// ============================================================================
// Группа 8: Fail-Closed и DoS
// ============================================================================

/// 41. Отклоняет вход размером больше `MAX_SOURCE_BYTES` ошибкой `SourceTooLarge`.
#[test]
fn dos_source_too_large_rejected() {
    let oversized = " ".repeat(MAX_SOURCE_BYTES + 1);
    let err = parse_dsl(&oversized).expect_err("размер сверх MAX_SOURCE_BYTES");
    assert_eq!(
        err,
        SyntaxError::SourceTooLarge {
            actual: MAX_SOURCE_BYTES + 1,
            max: MAX_SOURCE_BYTES,
        }
    );
}

/// 42. Проверяет `ExprDepthExceeded` на глубоких скобках, левоассоциативной цепочке и в `lower_package`.
#[test]
fn dos_expr_depth_exceeded_deep_parens_and_left_assoc_chain() {
    let n = MAX_EXPR_DEPTH + 10;
    let deep_parens = format!("{}1{}", "(".repeat(n), ")".repeat(n));
    assert_eq!(
        parse_single_expr(&deep_parens),
        Err(SyntaxError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    );

    // Длинная левоассоциативная цепочка `1 + 1 + ... + 1` (создаёт глубокое дерево в AST).
    let chain = vec!["1"; MAX_EXPR_DEPTH + 10].join(" + ");
    assert_eq!(
        parse_single_expr(&chain),
        Err(SyntaxError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    );

    // Искусственно собранный глубокий AST обязан отклоняться и на уровне `lower_package`.
    let env = DslTestEnv::new();
    let mut deep_ast = DslExpr::Literal(DslLit::Int(1));
    for _ in 0..(MAX_EXPR_DEPTH + 5) {
        deep_ast = DslExpr::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(deep_ast),
        };
    }
    let err = lower_package(&pkg_with_expr(deep_ast), &env.graph, &env.closure)
        .expect_err("глубокий AST в lower_package");
    assert_eq!(
        err,
        SyntaxError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH
        }
    );
}

/// Строит сбалансированное бинарное дерево сложений глубины `depth` (`2^(depth+1) - 1` узлов).
fn balanced_add_src(depth: usize) -> String {
    if depth == 0 {
        return "1".to_owned();
    }
    let sub = balanced_add_src(depth - 1);
    format!("({sub} + {sub})")
}

/// Строит сбалансированное бинарное дерево `DslExpr::Binary(Add, ...)` глубины `depth`.
fn balanced_add_ast(depth: usize) -> DslExpr {
    if depth == 0 {
        return DslExpr::Literal(DslLit::Int(1));
    }
    let sub = balanced_add_ast(depth - 1);
    DslExpr::Binary {
        op: BinaryOp::Add,
        left: Box::new(sub.clone()),
        right: Box::new(sub),
    }
}

/// 43. Проверяет `ExprNodesExceeded` (> `MAX_EXPR_NODES`) на неглубоком сбалансированном дереве.
#[test]
fn dos_expr_nodes_exceeded_balanced_tree() {
    // Глубина 12 → в парсере глубина ~25 <= 64, число узлов = 8191 > 4096.
    let wide_src = balanced_add_src(12);
    assert_eq!(
        parse_single_expr(&wide_src),
        Err(SyntaxError::ExprNodesExceeded {
            max: MAX_EXPR_NODES
        })
    );

    // Проверка бюджета узлов также напрямую в `lower_package`.
    let env = DslTestEnv::new();
    let wide_pkg = pkg_with_expr(balanced_add_ast(12));
    assert_eq!(
        lower_package(&wide_pkg, &env.graph, &env.closure),
        Err(SyntaxError::ExprNodesExceeded {
            max: MAX_EXPR_NODES
        })
    );
}

/// 44. Проверяет итеративный `Drop` на глубоком `DslExpr` (50 000 уровней на стеке 512 КБ без stack overflow).
#[test]
fn iterative_drop_on_deep_dsl_expr_no_stack_overflow() {
    let handle = std::thread::Builder::new()
        .name("deep-dsl-expr-drop".to_owned())
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut expr = DslExpr::Literal(DslLit::Int(0));
            for i in 0..50_000usize {
                expr = match i % 3 {
                    0 => DslExpr::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(expr),
                    },
                    1 => DslExpr::Binary {
                        op: BinaryOp::Add,
                        left: Box::new(expr),
                        right: Box::new(DslExpr::SelfClass),
                    },
                    _ => DslExpr::If {
                        cond: Box::new(DslExpr::Literal(DslLit::Bool(true))),
                        then_branch: Box::new(expr),
                        else_branch: Box::new(DslExpr::Literal(DslLit::Int(1))),
                    },
                };
            }
            drop(expr);
        })
        .expect("создание тестового потока");
    handle
        .join()
        .expect("итеративный Drop обязан освободить 50k уровней без stack overflow");
}

/// 45. Проверяет лексер: незакрытый `/*`, незакрытая строка, сырой `\n`/`\r` в строке и неверный escape.
#[test]
fn lexer_fail_closed_unclosed_comment_string_newline_and_bad_escape() {
    let bad_inputs = [
        wrap_expr("1 /* незакрытый комментарий"),
        wrap_expr("\"незакрытая строка"),
        wrap_expr("\"строка с\nпереносом\""),
        wrap_expr("\"строка с\rвозвратом\""),
        wrap_expr(r#""неверный \x escape""#),
        wrap_expr(r#""оборванный слэш \"#),
    ];
    for src in bad_inputs {
        let err = parse_dsl(&src).expect_err("ошибка лексера");
        assert!(
            matches!(err, SyntaxError::Parse { line, col, .. } if line >= 1 && col >= 1),
            "ожидался SyntaxError::Parse с позицией, получено {err:?}"
        );
    }
}

/// 46. Проверяет запрет деления на ноль `1/0` в рациональном литерале и переполнение битности `BigRational`.
#[test]
fn numeric_fail_closed_div_by_zero_and_rational_bit_overflow() {
    let huge_digits = "9".repeat(5_000);
    let huge_den = format!("1/1{}", "0".repeat(5_000));
    for bad in ["1/0", "0/0", "-5/0", &huge_digits, &huge_den] {
        assert!(
            matches!(parse_single_expr(bad), Err(SyntaxError::Parse { .. })),
            "невалидный числовой литерал обязан отклоняться"
        );
    }
}

/// 47. Проверяет отклонение переполнения `i64`, `u32` и `u16`.
#[test]
fn integer_overflow_i64_u32_u16_rejected() {
    // Переполнение `i64` в домене `IntRange` и ключе `int_range`.
    let i64_dom = wrap_pkg(
        r#"table "t_ovf" {
  span: "т. 1",
  axes: [k: range int [0..999999999999999999999999]],
  interpolation: exact,
  output: int,
  entries: [],
}"#,
    );
    let i64_key = wrap_pkg(
        r#"table "t_ovf2" {
  span: "т. 1",
  axes: [k: range int [0..10]],
  interpolation: exact,
  output: int,
  entries: [(int_range [-999999999999999999999999..0]) => 1],
}"#,
    );
    // Переполнение `u32` в `local_tile(halo_mm)` и `linear_1d(axis)`.
    let u32_spatial = wrap_expr("spatial.clear_distance(local_tile(4294967296 mm))");
    let u32_interp = wrap_pkg(
        r#"table "t_ovf3" {
  span: "т. 1",
  axes: [x: interpolate rational [0..10]],
  interpolation: linear_1d(4294967296),
  output: int,
  entries: [],
}"#,
    );
    // Переполнение `u16` в `authority_rank` и `fire_rating`.
    let u16_rank = wrap_pkg(
        r#"rule "r_ovf" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  authority_rank: 65536,
  assert: true,
}"#,
    );
    let u16_fire = wrap_expr("fire_rating(REI70000)");

    for bad in [
        i64_dom,
        i64_key,
        u32_spatial,
        u32_interp,
        u16_rank,
        u16_fire,
    ] {
        assert!(
            matches!(parse_dsl(&bad), Err(SyntaxError::Parse { .. })),
            "переполнение целого обязано отклоняться"
        );
    }
}

/// 48. Проверяет Fail-Closed резолвинг неизвестных класса, роли, свойства и связи в `lower_package`.
#[test]
fn lower_fail_closed_unknown_class_role_property_relation() {
    let env = DslTestEnv::new();

    let unknown_cls = parse_dsl(&wrap_expr("self.is_class(GhostClass)")).expect("parse");
    assert_eq!(
        lower_package(&unknown_cls, &env.graph, &env.closure),
        Err(SyntaxError::UnknownClass("GhostClass".to_owned()))
    );

    let unknown_role = parse_dsl(&wrap_expr("self.has_role(GhostRole)")).expect("parse");
    assert_eq!(
        lower_package(&unknown_role, &env.graph, &env.closure),
        Err(SyntaxError::UnknownRole("GhostRole".to_owned()))
    );

    let unknown_prop = parse_dsl(&wrap_expr("self.ghost_prop >= 1 m")).expect("parse");
    assert_eq!(
        lower_package(&unknown_prop, &env.graph, &env.closure),
        Err(SyntaxError::UnknownProperty("ghost_prop".to_owned()))
    );

    let unknown_rel =
        parse_dsl(&wrap_expr("self.ghost_rel->ceiling_height >= 2 m")).expect("parse");
    assert_eq!(
        lower_package(&unknown_rel, &env.graph, &env.closure),
        Err(SyntaxError::UnknownRelation("ghost_rel".to_owned()))
    );

    let unknown_via = parse_dsl(&wrap_expr(
        "count(d in Door via ghost_via scope per_space) >= 1",
    ))
    .expect("parse");
    assert_eq!(
        lower_package(&unknown_via, &env.graph, &env.closure),
        Err(SyntaxError::UnknownRelation("ghost_via".to_owned()))
    );
}

/// 49. Проверяет Fail-Closed отклонение мягко удалённых (`soft_delete`) класса и роли.
#[test]
fn lower_fail_closed_soft_deleted_class_and_role() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");

    let legacy_cls = graph
        .add_class(
            "LegacyWall",
            "Устаревшая стена",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .expect("add LegacyWall");
    graph
        .soft_delete_class(legacy_cls)
        .expect("soft_delete LegacyWall");

    graph.add_role_unchecked(RoleDefinition {
        id: RoleId(9001),
        code: "LegacyRole".to_owned(),
        label_ru: "Удалённая роль".to_owned(),
        parents: vec![],
        applicable_to: OntologyScope::for_class(wall),
        disjoint_with: vec![],
        external_uris: vec![],
        mutability: ClassMutability::Extensible,
        lifecycle: ClassLifecycle::Deleted,
    });
    let closure = graph.build_closure().expect("closure");

    let use_del_cls = parse_dsl(&wrap_expr("self.is_class(LegacyWall)")).expect("parse");
    assert_eq!(
        lower_package(&use_del_cls, &graph, &closure),
        Err(SyntaxError::UnknownClass("LegacyWall".to_owned()))
    );

    let use_del_lit_cls = parse_dsl(&wrap_expr("self.class == class(LegacyWall)")).expect("parse");
    assert_eq!(
        lower_package(&use_del_lit_cls, &graph, &closure),
        Err(SyntaxError::UnknownClass("LegacyWall".to_owned()))
    );

    let use_del_role = parse_dsl(&wrap_expr("self.has_role(LegacyRole)")).expect("parse");
    assert_eq!(
        lower_package(&use_del_role, &graph, &closure),
        Err(SyntaxError::UnknownRole("LegacyRole".to_owned()))
    );
}

/// 50. Отклоняет дублирующиеся поля во всех блоках и дублирующиеся параметры `spatial`.
#[test]
fn parser_fail_closed_duplicate_fields_and_spatial_params() {
    let dup_doc = r#"document "d" { code: "1", code: "2", title: "Т" }
scope { jurisdiction: BY, mandatory: mandatory, subject: Wall }"#;
    let dup_scope = r#"document "d" { code: "1", title: "Т" }
scope { jurisdiction: BY, jurisdiction: RU, mandatory: mandatory, subject: Wall }"#;
    let dup_derived = wrap_pkg(r#"derived d1 on Wall { span: "1", expr: 1, expr: 2 }"#);
    let dup_table = wrap_pkg(
        r#"table "t1" { span: "1", span: "2", axes: [b: exact bool], output: int, entries: [] }"#,
    );
    let dup_mod = wrap_pkg(
        r#"table "t1" {
  span: "1",
  axes: [b: exact bool],
  output: int,
  entries: [],
  modifiers: ["m1" { note: "n", when: true, op: scale(2), op: add(1) }],
}"#,
    );
    let dup_rule_body = wrap_pkg(
        r#"rule "r1" { clause: "1", span: "1", modality: must, assert: true, manual: "текст" }"#,
    );
    let dup_spatial_target =
        wrap_expr("spatial.clear_distance(same_storey, target: Door, target: Wall)");
    let dup_spatial_param =
        wrap_expr("spatial.clear_distance(same_storey, min_dist = 1 m, min_dist = 2 m)");

    for bad in [
        dup_doc.to_owned(),
        dup_scope.to_owned(),
        dup_derived,
        dup_table,
        dup_mod,
        dup_rule_body,
        dup_spatial_target,
        dup_spatial_param,
    ] {
        assert!(
            matches!(parse_dsl(&bad), Err(SyntaxError::Parse { .. })),
            "дублирующееся поле обязано отклоняться"
        );
    }
}

/// 51. Отклоняет хвост файла, `manual` с `alternatives`/`substantiations` и `assert`/`check_table` с `evidence`.
#[test]
fn parser_fail_closed_trailing_tokens_and_invalid_body_combinations() {
    let trailing = format!("{}\nextra_garbage_token", wrap_expr("true"));
    let manual_alts = wrap_pkg(
        r#"rule "r1" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  manual: "Проверить акт",
  alternatives: [true],
}"#,
    );
    let manual_subst = wrap_pkg(
        r#"rule "r1" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  manual: "Проверить акт",
  substantiations: [test_protocol],
}"#,
    );
    let assert_ev = wrap_pkg(
        r#"rule "r1" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  assert: true,
  evidence: ["Акт"],
}"#,
    );
    let table_ev = wrap_pkg(
        r#"rule "r1" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  check_table: 1 == "t1"(true),
  evidence: ["Акт"],
}"#,
    );

    for bad in [trailing, manual_alts, manual_subst, assert_ev, table_ev] {
        assert!(
            matches!(parse_dsl(&bad), Err(SyntaxError::Parse { .. })),
            "некорректная комбинация или хвост файла обязаны отклоняться"
        );
    }
}

/// 52. Отклоняет `in {}`, `clamp()` без границ, открытый `range` в ячейке и пустой `fire_rating()`.
#[test]
fn parser_fail_closed_empty_in_set_and_empty_clamp() {
    let empty_in = wrap_expr("self.fire_class in {}");
    let empty_clamp = wrap_pkg(
        r#"table "t1" {
  span: "т. 1",
  axes: [b: exact bool],
  output: int,
  entries: [],
  modifiers: ["m1" { note: "н", when: true, op: clamp() }],
}"#,
    );
    let open_cell_range = wrap_pkg(
        r#"table "t1" {
  span: "т. 1",
  axes: [b: exact bool],
  output: range(length, m),
  entries: [(true) => range (1..5)],
}"#,
    );
    let empty_fire = wrap_expr("fire_rating()");

    for bad in [empty_in, empty_clamp, open_cell_range, empty_fire] {
        assert!(
            matches!(parse_dsl(&bad), Err(SyntaxError::Parse { .. })),
            "пустые/некорректные конструкции обязаны отклоняться"
        );
    }
}

/// 53. Отклоняет пропущенные обязательные поля и превышение `MAX_IDENTIFIER_LEN` / `MAX_TEXT_FIELD_LEN`.
#[test]
fn parser_fail_closed_missing_required_fields_and_bad_identifiers() {
    let no_title = r#"document "d" { code: "1" }
scope { jurisdiction: BY, mandatory: mandatory, subject: Wall }"#;
    let no_jur = r#"document "d" { code: "1", title: "Т" }
scope { mandatory: mandatory, subject: Wall }"#;
    let no_body = wrap_pkg(r#"rule "r1" { clause: "1", span: "1", modality: must }"#);
    let no_output = wrap_pkg(r#"table "t1" { span: "1", axes: [b: exact bool], entries: [] }"#);
    let long_ident = wrap_expr(&format!("self.{}", "a".repeat(MAX_IDENTIFIER_LEN + 1)));
    let long_str = wrap_expr(&format!("\"{}\"", "x".repeat(MAX_TEXT_FIELD_LEN + 1)));

    for bad in [
        no_title.to_owned(),
        no_jur.to_owned(),
        no_body,
        no_output,
        long_ident,
        long_str,
    ] {
        assert!(
            matches!(parse_dsl(&bad), Err(SyntaxError::Parse { .. })),
            "неполный блок или слишком длинный токен обязан отклоняться"
        );
    }
}

/// 54. Проверяет проброс `SyntaxError::Scope`, `SyntaxError::Ir` и `SyntaxError::TypeCheck` из `compile_dsl`.
#[test]
fn compile_dsl_propagates_scope_ir_and_typecheck_errors() {
    let env = DslTestEnv::new();

    // 1) Конфликт юрисдикций BY -> RU → `SyntaxError::Scope(ScopeError::IncompatibleJurisdiction)`.
    let scope_conflict = wrap_pkg(
        r#"rule "r_jur" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  scope { jurisdiction: RU },
  assert: self.clear_width >= 1 m,
}"#,
    );
    assert!(matches!(
        compile_dsl(&scope_conflict, &env.graph, &env.closure),
        Err(SyntaxError::Scope(ScopeError::IncompatibleJurisdiction {
            parent: Jurisdiction::By,
            child: Jurisdiction::Ru,
        }))
    ));

    // 2) Цикл `DerivedProperties` → `SyntaxError::Scope(ScopeError::DerivedCycle)`.
    let cycle_src = wrap_pkg(
        r#"derived derived_l1 on Wall { span: "1", expr: self.derived_l2 }
derived derived_l2 on Wall { span: "2", expr: self.derived_l1 }"#,
    );
    assert!(matches!(
        compile_dsl(&cycle_src, &env.graph, &env.closure),
        Err(SyntaxError::Scope(ScopeError::DerivedCycle(_)))
    ));

    // 3) Неположительный шаг округления `round(..., 0, floor)` → `SyntaxError::Ir(NonPositiveRoundStep)`.
    let bad_round = wrap_expr("round(self.clear_width, 0, floor) >= 1 m");
    assert!(matches!(
        compile_dsl(&bad_round, &env.graph, &env.closure),
        Err(SyntaxError::Ir(IrValidationError::NonPositiveRoundStep))
    ));

    // 4) Несовместимые размерности СИ (`Length >= Area`) → `SyntaxError::TypeCheck`.
    let bad_types = wrap_expr("self.clear_width >= 5 m2");
    assert!(matches!(
        compile_dsl(&bad_types, &env.graph, &env.closure),
        Err(SyntaxError::TypeCheck(errs)) if !errs.is_empty()
    ));
}

// ============================================================================
// Группа 9: Контролируемый русский язык CNL
// ============================================================================

/// 55. Проверяет русские `label_ru` из `OntologyGraph` и безопасный fallback `#ID` на пустом графе.
#[test]
fn cnl_uses_ontology_label_ru_and_fallback_hash_id() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"rule "r_cnl" {
  clause: "5.1",
  span: "п. 5.1",
  modality: must,
  scope { subject: ExtWall with External },
  assert: self.located_in_space->ceiling_height >= 2.5 m && self.has_role(FireBarrier),
}"#,
    );
    let (pkg, _) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");

    let cnl_rich = to_cnl_ru(&pkg, &env.graph);
    assert!(cnl_rich.contains("Наружная стена"));
    assert!(cnl_rich.contains("Наружный элемент"));
    assert!(cnl_rich.contains("Расположен в помещении"));
    assert!(cnl_rich.contains("Противопожарная преграда"));
    assert!(cnl_rich.contains("м"));

    // На пустом графе вместо паники обязаны появиться fallback-идентификаторы `#<id>`.
    let empty_graph = OntologyGraph::empty();
    let cnl_fallback = to_cnl_ru(&pkg, &empty_graph);
    assert!(cnl_fallback.contains(&format!("#{}", env.ext_wall.0)));
    assert!(cnl_fallback.contains(&format!("#{}", env.rel_located_in.0)));
}

/// 56. Проверяет все 4 модальности, все 4 `ClauseVerifiability`, `TableCheck` и `ManualCheck` в CNL.
#[test]
fn cnl_all_4_modalities_and_verifiability_and_manual_check() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"table "t_w" {
  span: "табл. 1",
  axes: [k: exact enum { @С0 }],
  interpolation: exact,
  output: quantity(length, m),
  entries: [(@С0) => 1.2 m],
}

rule "r_must" {
  clause: "1.1",
  span: "п. 1.1",
  verifiability: executable_native,
  modality: must,
  authority_rank: 10,
  when: self.is_heated == true,
  exclude_when: self.has_role(WetZone),
  overrides: ["r_old"],
  assert: self.clear_width >= 1.2 m,
  alternatives: [self.thickness >= 0.3 m],
}

rule "r_must_not" {
  clause: "1.2",
  span: "п. 1.2",
  verifiability: requires_calc_artifact,
  modality: must_not,
  check_table: self.clear_width > "t_w"(self.fire_class),
}

rule "r_may" {
  clause: "1.3",
  span: "п. 1.3",
  verifiability: definition_or_scope,
  modality: may,
  manual: "Допускается по заданию на проектирование",
  evidence: ["Задание на проектирование"],
}

rule "r_rec" {
  clause: "1.4",
  span: "п. 1.4",
  verifiability: document_only,
  modality: recommended,
  manual: "Рекомендуется предусмотреть тамбур",
}"#,
    );
    let (pkg, _) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");

    let r0 = rule_to_cnl_ru(&pkg.rules[0], &env.graph);
    assert!(r0.contains("[ОБЯЗАТЕЛЬНО]"));
    assert!(r0.contains("автоматическая проверка"));
    assert!(r0.contains("Когда:"));
    assert!(r0.contains("Кроме случаев, когда:"));
    assert!(r0.contains("Перекрывает правила: r_old"));
    assert!(r0.contains("Альтернативы выполнения:"));

    let r1 = rule_to_cnl_ru(&pkg.rules[1], &env.graph);
    assert!(r1.contains("[ЗАПРЕЩАЕТСЯ]"));
    assert!(r1.contains("требуется расчётный артефакт"));
    assert!(r1.contains("Табличная проверка (ЗАПРЕЩАЕТСЯ):"));

    let r2 = rule_to_cnl_ru(&pkg.rules[2], &env.graph);
    assert!(r2.contains("[ДОПУСКАЕТСЯ]"));
    assert!(r2.contains("определение / область применения"));
    assert!(r2.contains("Ручная проверка экспертом:"));
    assert!(r2.contains("Требуемые подтверждения: Задание на проектирование"));

    let r3 = rule_to_cnl_ru(&pkg.rules[3], &env.graph);
    assert!(r3.contains("[РЕКОМЕНДУЕТСЯ]"));
    assert!(r3.contains("проверка по документации"));
}

/// 57. Проверяет все 6 `CellValue`, все 4 `InterpolationMode`, все 4 `ModifierOp` и все 3 `ModifierPolicy` в CNL.
#[test]
fn cnl_all_6_cell_values_and_table_interpolation_and_modifiers() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"table "t_all_cells" {
  span: "табл. 9.1",
  axes: [k: exact enum { @A, @C, @D, @E, @F }],
  interpolation: exact,
  output: quantity(length, m),
  policy: cumulative,
  entries: [
    (@A) => 1.5 m,
    (@C) => NN,
    (@D) => PROHIBITED,
    (@E) => formula(self.clear_width + 0.5 m),
    (@F) => cross_ref("9.2"),
  ],
  modifiers: [
    "m1" { note: "Прим. 1", when: true, op: scale(1.1) },
    "m2" { note: "Прим. 2", when: true, op: add(0.2) },
    "m3" { note: "Прим. 3", when: true, op: override(NN) },
    "m4" { note: "Прим. 4", when: true, op: clamp(min: 0.8, max: 3) },
  ],
}

table "t_range_cell" {
  span: "табл. 9.1б",
  axes: [k: exact enum { @B }],
  interpolation: exact,
  output: range(length, m),
  entries: [
    (@B) => range [1..2],
  ],
}

table "t_i1" {
  span: "табл. 9.2",
  axes: [x: interpolate rational [0..10] unit m],
  interpolation: linear_1d(0),
  output: quantity(length, m),
  policy: first_match,
  entries: [(0 m) => 1 m, (10 m) => 2 m],
}

table "t_i2" {
  span: "табл. 9.3",
  axes: [
    x: interpolate rational [0..10] unit m,
    y: interpolate rational [0..10] unit m,
  ],
  interpolation: simplicial_2d(0, 1, anti),
  output: quantity(length, m),
  policy: best_of(max),
  entries: [
    (0 m, 0 m) => 1 m,
    (10 m, 0 m) => 2 m,
    (0 m, 10 m) => 3 m,
    (10 m, 10 m) => 4 m,
  ],
}

table "t_i3" {
  span: "табл. 9.4",
  axes: [
    x: interpolate rational [0..10] unit m,
    y: interpolate rational [0..10] unit m,
  ],
  interpolation: bilinear_2d(0, 1),
  output: quantity(length, m),
  policy: best_of(min),
  entries: [
    (0 m, 0 m) => 1 m,
    (10 m, 0 m) => 2 m,
    (0 m, 10 m) => 3 m,
    (10 m, 10 m) => 4 m,
  ],
}"#,
    );
    let ast = parse_dsl(&src).expect("parse");
    let pkg = lower_package(&ast, &env.graph, &env.closure).expect("lower_package");
    let cnl = to_cnl_ru(&pkg, &env.graph);

    // Все 6 CellValue.
    assert!(cnl.contains("3/2 м"));
    assert!(cnl.contains("диапазон [1..2] м"));
    assert!(cnl.contains("не нормируется (Н.Н.)"));
    assert!(cnl.contains("запрещается (–)"));
    assert!(cnl.contains("формула:"));
    assert!(cnl.contains("см. пункт 9.2"));

    // Все 4 ModifierOp.
    assert!(cnl.contains("умножить на 11/10"));
    assert!(cnl.contains("прибавить 1/5 м"));
    assert!(cnl.contains("заменить на не нормируется (Н.Н.)"));
    assert!(cnl.contains("ограничить снизу 4/5 сверху 3 м"));

    // Все 4 InterpolationMode и 3 ModifierPolicy (вкл. max/min).
    assert!(cnl.contains("точное совпадение"));
    assert!(cnl.contains("линейная 1D (ось 0)"));
    assert!(cnl.contains("симплексная 2D (оси 0, 1, побочная диагональ)"));
    assert!(cnl.contains("билинейная 2D (оси 0, 1)"));
    assert!(cnl.contains("последовательное накопление"));
    assert!(cnl.contains("первое совпадение"));
    assert!(cnl.contains("наибольшее значение"));
    assert!(cnl.contains("наименьшее значение"));
}

/// 58. Проверяет отображение всех 5 `SubstantiationKind` в CNL.
#[test]
fn cnl_all_5_substantiation_kinds() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"rule "r_subs" {
  clause: "10.1",
  span: "п. 10.1",
  modality: must,
  assert: self.clear_width >= 1 m,
  substantiations: [
    fire_risk_calculation,
    special_technical_conditions,
    test_protocol,
    modeling_report,
    expert_opinion,
  ],
}"#,
    );
    let (pkg, _) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    let cnl = rule_to_cnl_ru(&pkg.rules[0], &env.graph);
    for expected_ru in [
        "расчёт пожарного риска",
        "специальные технические условия (СТУ)",
        "протокол испытаний",
        "отчёт о расчётном моделировании",
        "экспертное заключение",
    ] {
        assert!(
            cnl.contains(expected_ru),
            "в CNL отсутствует обоснование `{expected_ru}`:\n{cnl}"
        );
    }
}

/// 59. Проверяет `expr_to_cnl_ru` на всех 18 вариантах `Expr` и всех видах литералов.
#[test]
fn cnl_all_18_expr_variants_and_all_literals() {
    let env = DslTestEnv::new();
    let std_props = env.graph.standard_props().expect("StandardProps");
    let door = env.graph.root_class_id(UpperRootKind::Door).expect("Door");
    let role_fb = env
        .graph
        .root_role_id(UpperRoleKind::FireBarrier)
        .expect("FireBarrier");

    let all_18: Vec<(Expr, &str)> = vec![
        (
            Expr::Literal(LiteralValue::FireRating(FireResistanceRating {
                r: Some(90),
                e: Some(60),
                i: Some(60),
                w: None,
                s: None,
            })),
            "R 90, EI 60",
        ),
        (Expr::SelfProp(std_props.clear_width), "Ширина"),
        (Expr::SelfClass, "класс объекта"),
        (
            Expr::VarProp {
                var: "d".to_owned(),
                prop: std_props.area,
            },
            "d.",
        ),
        (
            Expr::RelatedProp {
                relation: env.rel_located_in,
                prop: std_props.ceiling_height,
            },
            "через «Расположен в помещении»",
        ),
        (
            Expr::ProjectField(ProjectContextField::ClimateRegion),
            "климатический район",
        ),
        (
            Expr::SiteField(SiteContextField::HasFireLanes),
            "наличие пожарных проездов",
        ),
        (
            Expr::HasRole(role_fb),
            "имеет роль «Противопожарная преграда»",
        ),
        (
            Expr::IsClass(env.ext_wall),
            "является классом «Наружная стена»",
        ),
        (
            Expr::Unary {
                op: UnaryOp::Abs,
                expr: Box::new(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(Expr::Literal(LiteralValue::Int(5))),
                }),
            },
            "|−(5)|",
        ),
        (
            Expr::Binary {
                op: BinaryOp::MeetsFireRating,
                left: Box::new(Expr::SelfProp(env.prop_fire_rating)),
                right: Box::new(Expr::Literal(LiteralValue::FireRating(
                    FireResistanceRating {
                        r: Some(120),
                        e: Some(120),
                        i: Some(120),
                        w: None,
                        s: None,
                    },
                ))),
            },
            "удовлетворяет пределу огнестойкости REI 120",
        ),
        (
            Expr::Round {
                expr: Box::new(Expr::SelfProp(std_props.clear_width)),
                step: frac(1, 10),
                unit: Some(UnitOfMeasure::Meter),
                mode: RoundMode::HalfEven,
            },
            "округлить(",
        ),
        (
            Expr::If {
                cond: Box::new(Expr::Literal(LiteralValue::Bool(true))),
                then_branch: Box::new(Expr::Literal(LiteralValue::String("да".to_owned()))),
                else_branch: Box::new(Expr::Literal(LiteralValue::Date(date(2025, 1, 1)))),
            },
            "ЕСЛИ истина ТО «да» ИНАЧЕ 2025-01-01",
        ),
        (
            Expr::InRange {
                expr: Box::new(Expr::SelfProp(std_props.clear_width)),
                min: Box::new(Expr::Literal(LiteralValue::Int(1))),
                max: Box::new(Expr::Literal(LiteralValue::Int(3))),
                inclusive_min: true,
                inclusive_max: false,
            },
            "в диапазоне [1..3)",
        ),
        (
            Expr::InSet {
                expr: Box::new(Expr::SelfProp(env.prop_fire_class)),
                values: vec![
                    LiteralValue::Enum("С0".to_owned()),
                    LiteralValue::Class(door),
                ],
            },
            "входит в {«С0», Дверь}",
        ),
        (
            Expr::TableLookup {
                table_id: "t_fire".to_owned(),
                args: vec![Expr::Literal(LiteralValue::Quantity {
                    value: ExactRational::from_i64(50),
                    quantity: PhysicalQuantity::Dimensionless,
                    unit: UnitOfMeasure::Percent,
                })],
            },
            "таблица «t_fire»(50%)",
        ),
        (
            Expr::Aggregate {
                op: AggregateOp::Sum,
                var: "d".to_owned(),
                target_scope: OntologyScope::for_class(door),
                via_relation: Some(env.rel_has_doors),
                agg_scope: AggregationScope::PerStorey,
                group_by: Some(std_props.floor_index),
                filter: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
                body: Some(Box::new(Expr::VarProp {
                    var: "d".to_owned(),
                    prop: std_props.area,
                })),
                result_unit: Some(UnitOfMeasure::SquareMeter),
            },
            "сумма (d из Дверь через «Содержит двери», в пределах этажа",
        ),
        (
            Expr::SpatialCall {
                predicate: SpatialPredicateKind::ClearDistance,
                locality: SpatialLocality::LocalTile { halo_mm: 500 },
                target_scope: Some(OntologyScope::for_class(door)),
                params: vec![(
                    "min".to_owned(),
                    Expr::Literal(LiteralValue::Quantity {
                        value: ExactRational::from_i64(2),
                        quantity: PhysicalQuantity::Length,
                        unit: UnitOfMeasure::Meter,
                    }),
                )],
            },
            "расстояние в свету (в радиусе 500 мм, цель: Дверь, min = 2 м)",
        ),
    ];
    assert_eq!(all_18.len(), 18);
    for (expr, expected_substr) in all_18 {
        let out = expr_to_cnl_ru(&expr, &env.graph);
        assert!(
            out.contains(expected_substr),
            "ожидалась подстрока `{expected_substr}` в `{out}`"
        );
    }
}

/// 60. Проверяет строгую детерминированность `to_cnl_ru`, LF-переносы и наличие всех 4 секций отчёта.
#[test]
fn cnl_is_deterministic_and_clean_utf8() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"derived derived_l1 on Wall {
  span: "п. 2.1",
  expr: self.clear_width * self.ceiling_height,
}

table "t_det" {
  span: "табл. 1",
  axes: [b: exact bool],
  interpolation: exact,
  output: quantity(length, m),
  entries: [(true) => 1.5 m, (false) => NN],
}

rule "r_det" {
  clause: "3.1",
  span: "п. 3.1",
  modality: must,
  check_table: self.clear_width <= "t_det"(self.is_heated),
}"#,
    );
    let (pkg, _) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    let first = to_cnl_ru(&pkg, &env.graph);
    assert!(!first.contains('\r'));
    assert!(first.contains("Документ:"));
    assert!(first.contains("Ссылочные документы: СП 2.13130.2020"));
    assert!(first.contains("Производные свойства:"));
    assert!(first.contains("Нормативные таблицы:"));
    assert!(first.contains("Нормативные правила:"));
    for _ in 0..5 {
        assert_eq!(to_cnl_ru(&pkg, &env.graph), first);
    }
}

// ============================================================================
// Группа 10: Регрессии Волны 2 (DoS высоты AST, CrossRef, Fail-Closed, CNL)
// ============================================================================

/// 61. Отклоняет обход лимита глубины вложенными скобками с левыми цепочками и унарными цепочками.
#[test]
fn dos_real_ast_height_blocks_nested_parens_left_chain_and_unary_plus_chain() {
    // 1) Атака `((...(1+1)+1+1)...)`: 30 пар скобок с `+ 1 + 1 + 1` на каждом уровне -> высота > 64.
    let mut nested = "1 + 1".to_owned();
    for _ in 0..30 {
        nested = format!("({nested}) + 1 + 1 + 1");
    }
    assert_eq!(
        parse_single_expr(&nested),
        Err(SyntaxError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    );

    // 2) Атака `---...self.x + 1 + ...`: 40 унарных `-` + 30 сложений -> высота 71 > 64.
    let unary_plus = format!("{}self.x{}", "-".repeat(40), " + 1".repeat(30));
    assert_eq!(
        parse_single_expr(&unary_plus),
        Err(SyntaxError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    );

    // 3) Сбалансированное `a + (b + (c + ...))` предельной высоты 64 (63 скобки) обязано проходить round-trip.
    let mut right_chain = DslExpr::SelfProp("x".to_owned());
    for _ in 0..(MAX_EXPR_DEPTH - 1) {
        right_chain = DslExpr::Binary {
            op: BinaryOp::Add,
            left: Box::new(DslExpr::SelfProp("x".to_owned())),
            right: Box::new(right_chain),
        };
    }
    assert_expr_roundtrip(&right_chain);
}

/// 62. Проверяет round-trip цепочек высоты 64 (`=>`, `!`, `+`) без лишних скобок.
#[test]
fn formatter_associativity_roundtrips_depth_64_implies_and_not_chains() {
    // Цепочка из 50 правоассоциативных `=>` (высота 51 <= 64): форматируется без единой скобки.
    let mut imp = DslExpr::SelfProp("x".to_owned());
    for _ in 0..50 {
        imp = DslExpr::Binary {
            op: BinaryOp::Implies,
            left: Box::new(DslExpr::SelfProp("a".to_owned())),
            right: Box::new(imp),
        };
    }
    let imp_fmt = format_dsl(&pkg_with_expr(imp.clone()));
    assert!(
        !imp_fmt.contains("(self.a =>"),
        "лишние скобки в `=>`: {imp_fmt}"
    );
    assert_expr_roundtrip(&imp);

    // Цепочка из 50 унарных `!` (высота 51 <= 64): форматируется как `!!!...self.x` без скобок.
    let mut nots = DslExpr::SelfProp("x".to_owned());
    for _ in 0..50 {
        nots = DslExpr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(nots),
        };
    }
    let not_fmt = format_dsl(&pkg_with_expr(nots.clone()));
    assert!(!not_fmt.contains("!(!"), "лишние скобки в `!`: {not_fmt}");
    assert_expr_roundtrip(&nots);

    // Проверка сложного `target_expr` в `check_table` (арифметика без скобок и `if` в скобках).
    let complex_ct = wrap_pkg(
        r#"rule "r_ct_arith" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  check_table: self.clear_width + self.thickness <= "t1"(self.is_heated),
}

rule "r_ct_if" {
  clause: "1.2",
  span: "п. 1.2",
  modality: must,
  check_table: (if self.is_heated then self.clear_width else self.thickness) <= "t1"(self.is_heated),
}"#,
    );
    let ast = parse_dsl(&complex_ct).expect("сложный check_table");
    assert_pkg_roundtrip(&ast);
}

/// 63. Проверяет синхронный расчёт `DecidabilityProfile` через `ProfileCache` при `CrossRef -> SpatialOracle`.
#[test]
fn compile_dsl_propagates_cross_ref_profile_into_rule_ir() {
    let env = DslTestEnv::new();
    let src = wrap_pkg(
        r#"table "t_xref" {
  span: "табл. 1",
  axes: [k: exact enum { @С0, @С1 }],
  interpolation: exact,
  output: quantity(length, m),
  entries: [
    (@С0) => 1.5 m,
    (@С1) => cross_ref("7.9"),
  ],
}

rule "r_caller" {
  clause: "5.1",
  span: "п. 5.1",
  modality: must,
  check_table: self.clear_width <= "t_xref"(self.fire_class),
}

rule "r_target_spatial" {
  clause: "7.9",
  span: "п. 7.9",
  modality: must,
  assert: spatial.clear_distance(same_storey, target: Door) >= 1.2 m,
}"#,
    );
    let (pkg, report) = compile_dsl(&src, &env.graph, &env.closure).expect("compile_dsl");
    for rule in &pkg.rules {
        assert_eq!(
            Some(&rule.profile),
            report.rule_profiles.get(&rule.id),
            "профиль правила `{}` обязан совпадать с отчётом typecheck_package",
            rule.id
        );
    }
    assert_eq!(pkg.rules[0].profile, DecidabilityProfile::SpatialOracle);
}

/// 64. Проверяет Fail-Closed для оси `ontology`, управляющих символов в строке, дублей `fire_rating`, зарезервированных `var`, лимита `clauses` и CNL `effective_until`.
#[test]
fn wave2_fail_closed_axis_controls_fire_rating_reserved_var_clauses_and_cnl() {
    // 1) `ontology int` и `ontology bool` на оси обязаны отклоняться.
    for bad_ax in [
        "a: ontology int [1..5]",
        "a: ontology bool",
        "a: ontology enum { @A }",
    ] {
        let src = wrap_pkg(&format!(
            r#"table "t1" {{ span: "т.1", axes: [{bad_ax}], output: int, entries: [] }}"#
        ));
        assert!(
            matches!(parse_dsl(&src), Err(SyntaxError::Parse { .. })),
            "ось `{bad_ax}` обязана отклоняться"
        );
    }

    // 2) Сырые управляющие символы (`\x1b`, `\0`, `\t`) в строковом литерале запрещены.
    for bad_s in ["\"ansi\x1b[31m\"", "\"nul\0byte\"", "\"raw\ttab\""] {
        assert!(
            matches!(parse_single_expr(bad_s), Err(SyntaxError::Parse { .. })),
            "сырой управляющий символ обязан отклоняться"
        );
    }

    // 3) Дубликаты критериев предела огнестойкости (`RR60`, `R60, R120`, `REI60, E30`) запрещены.
    for bad_fr in [
        "fire_rating(RR60)",
        "fire_rating(R60, R120)",
        "fire_rating(REI60, E30)",
    ] {
        assert!(
            matches!(parse_single_expr(bad_fr), Err(SyntaxError::Parse { .. })),
            "дубликат критерия `{bad_fr}` обязан отклоняться"
        );
    }

    // 4) Зарезервированные имена переменных агрегата отклоняются и парсером, и `lower_package`.
    let env = DslTestEnv::new();
    for reserved in ["self", "project", "site", "spatial", "true", "false", "if"] {
        let src = format!("count({reserved} in Door scope per_storey) >= 1");
        assert!(
            matches!(parse_single_expr(&src), Err(SyntaxError::Parse { .. })),
            "зарезервированная переменная `{reserved}` обязана отклоняться парсером"
        );
        let manual_ast = pkg_with_expr(DslExpr::VarProp {
            var: reserved.to_owned(),
            prop: "clear_width".to_owned(),
        });
        assert!(
            matches!(
                lower_package(&manual_ast, &env.graph, &env.closure),
                Err(SyntaxError::Ir(IrValidationError::InvalidExpr(_)))
            ),
            "зарезервированная переменная `{reserved}` обязана отклоняться в lower_package"
        );
    }

    // 5) Сквозной лимит `clauses` (`MAX_RULES_PER_PKG`) по всем `chapter`.
    let mut many_clauses = String::new();
    for ch in 0..101 {
        let _ = write!(many_clauses, "chapter \"c{ch}\" {{ ");
        for cl in 0..100 {
            let _ = write!(many_clauses, "clause \"p{cl}\" {{}} ");
        }
        many_clauses.push_str("}\n");
    }
    assert!(
        matches!(
            parse_dsl(&wrap_pkg(&many_clauses)),
            Err(SyntaxError::Parse { .. })
        ),
        "превышение сквозного лимита clauses (10100 > 10000) обязано отклоняться"
    );

    // 6) CNL: `effective_until` без `effective_from` выводит `, действует по <дата>`.
    let only_until = r#"document "d_until" {
  code: "СН 1.01",
  title: "Только effective_until",
  references: [],
}
scope {
  jurisdiction: BY,
  mandatory: mandatory,
  effective_until: 2028-12-31,
  subject: Wall,
}
rule "r1" {
  clause: "1.1",
  span: "п. 1.1",
  modality: must,
  assert: self.clear_width >= 1 m,
}"#;
    let (pkg_u, _) = compile_dsl(only_until, &env.graph, &env.closure).expect("compile");
    let cnl_u = to_cnl_ru(&pkg_u, &env.graph);
    assert!(
        cnl_u.contains(", действует по 2028-12-31"),
        "ожидалось `, действует по 2028-12-31`, получено:\n{cnl_u}"
    );
}
