//! Тесты контекста проекта/площадки (`context.rs`) и негативные security/invariant тесты
//! десериализации, DoS-лимитов, Fail-Closed и памяти (`ExactRational`, `ColumnScale`,
//! `ModelFederation`, `AffineConversion`, `NormDate`).

use glam::DVec3;
use normacore_core::{
    AffineConversion, ClimateParameterClass, ColumnScale, ExactRational, FederationDiscipline,
    FederationError, GeometryQuality, GlobalEntityKey, IfcSchemaVersion, Jurisdiction,
    LifecycleScope, MathError, ModelFederation, NeighborBuildingInfo, NormDate, PhysicalQuantity,
    ProjectContextData, RoundMode, ScaledI64, ShardId, ShardRegistration, SiteContextData,
    SubstantiationKind, SubstantiationRef, UnitError, UnitOfMeasure, convert_exact,
};
use schemars::schema_for;

/// Проверяет `ProjectContextData::has_substantiation` на пустом и заполненном списке.
#[test]
fn project_context_has_substantiation_and_serde_roundtrip() {
    let art = SubstantiationRef {
        artifact_id: String::from("FIRE-RISK-2025-01"),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: String::from("ФЗ-123 ст. 6"),
        issued_on: Some(NormDate::new(2025, 4, 15).unwrap()),
    };
    let ctx = ProjectContextData {
        jurisdiction: Jurisdiction::By,
        climate_region: String::from("Минск (СН 4.02.03 прил. Г)"),
        climate_param_class: ClimateParameterClass::ClassB,
        latitude_deg: ExactRational::from_decimal_str("53.9").unwrap(),
        wind_region: String::from("II"),
        snow_region: String::from("III"),
        seismic_intensity: 5,
        design_stage: String::from("А"),
        lifecycle_scope: LifecycleScope::NewBuild,
        regulatory_baseline_date: NormDate::new(2025, 1, 1).unwrap(),
        substantiations: vec![art],
    };

    assert!(ctx.has_substantiation("FIRE-RISK-2025-01"));
    assert!(!ctx.has_substantiation("NON-EXISTENT"));

    let json = serde_json::to_string(&ctx).unwrap();
    assert!(json.contains("\"BY\""));
    assert!(json.contains("\"CLASS_B\""));
    assert!(json.contains("\"NEW_BUILD\""));
    let restored: ProjectContextData = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, ctx);

    let empty_ctx = ProjectContextData {
        substantiations: Vec::new(),
        ..ctx
    };
    assert!(!empty_ctx.has_substantiation("FIRE-RISK-2025-01"));
}

/// Проверяет `SiteContextData::min_neighbor_distance` (пустой, один и несколько соседей).
#[test]
fn site_context_min_neighbor_distance_and_serde_roundtrip() {
    let empty_site = SiteContextData {
        site_id: String::from("SITE-0"),
        neighbors: Vec::new(),
        has_fire_lanes: true,
        has_shading_buildings: false,
    };
    assert_eq!(empty_site.min_neighbor_distance(), None);

    let n1 = NeighborBuildingInfo {
        building_id: String::from("B-1"),
        fire_resistance_degree: String::from("II"),
        fire_hazard_class: String::from("С0"),
        height_m: ExactRational::from_i64(28),
        distance_m: ExactRational::from_decimal_str("12.5").unwrap(),
    };
    let n2 = NeighborBuildingInfo {
        building_id: String::from("B-2"),
        fire_resistance_degree: String::from("III"),
        fire_hazard_class: String::from("С1"),
        height_m: ExactRational::from_i64(15),
        distance_m: ExactRational::from_decimal_str("8.25").unwrap(),
    };
    let site = SiteContextData {
        site_id: String::from("SITE-1"),
        neighbors: vec![n1, n2],
        has_fire_lanes: true,
        has_shading_buildings: true,
    };
    assert_eq!(
        site.min_neighbor_distance(),
        Some(&ExactRational::from_decimal_str("8.25").unwrap())
    );

    let json = serde_json::to_string(&site).unwrap();
    let restored: SiteContextData = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, site);
}

/// Проверяет `SCREAMING_SNAKE_CASE` сериализацию и генерацию `JsonSchema` для `context`.
#[test]
fn context_enums_serde_and_json_schema() {
    assert_eq!(
        serde_json::to_string(&Jurisdiction::Eaeu).unwrap(),
        "\"EAEU\""
    );
    assert_eq!(
        serde_json::to_string(&LifecycleScope::Reconstruction).unwrap(),
        "\"RECONSTRUCTION\""
    );
    assert_eq!(
        serde_json::to_string(&LifecycleScope::Overhaul).unwrap(),
        "\"OVERHAUL\""
    );
    assert_eq!(
        serde_json::to_string(&ClimateParameterClass::ClassA).unwrap(),
        "\"CLASS_A\""
    );

    let s1 = serde_json::to_value(schema_for!(ProjectContextData)).unwrap();
    let s2 = serde_json::to_value(schema_for!(SiteContextData)).unwrap();
    assert!(s1.get("properties").is_some());
    assert!(s2.get("properties").is_some());
}

/// Проверяет, что `ColumnScale` отклоняет значения вне `-18..=18` при `Deserialize` и отражает границы в `JsonSchema`.
#[test]
fn column_scale_deserialize_rejects_out_of_range_and_schema_has_bounds() {
    for valid in [-18, -3, 0, 6, 18] {
        let parsed: ColumnScale = serde_json::from_str(&valid.to_string()).unwrap();
        assert_eq!(parsed.exponent(), valid);
    }
    for bad in [-128i8, -39, -19, 19, 39, 127] {
        let err = serde_json::from_str::<ColumnScale>(&bad.to_string());
        assert!(err.is_err(), "ColumnScale({bad}) обязан отклоняться");
    }

    let schema = serde_json::to_value(schema_for!(ColumnScale)).unwrap();
    assert_eq!(schema["minimum"], -18);
    assert_eq!(schema["maximum"], 18);
}

/// Проверяет, что `ModelFederation` отклоняет повреждённые снапшоты при `Deserialize`.
#[test]
fn model_federation_deserialize_rejects_corrupted_snapshots() {
    let mut fed = ModelFederation::new("FED-1", DVec3::new(100.0, 200.0, 0.0)).unwrap();
    fed.register_shard(ShardRegistration {
        name: String::from("AR"),
        discipline: FederationDiscipline::Architecture,
        source_schema: IfcSchemaVersion::Ifc4,
        content_hash_xxh3: 1,
        entity_count: 10,
        local_origin_offset: DVec3::ZERO,
    })
    .unwrap();
    let mut base_val = serde_json::to_value(&fed).unwrap();

    // 1. Несогласованный `total_entities`.
    let mut bad_total = base_val.clone();
    bad_total["total_entities"] = serde_json::json!(999);
    assert!(serde_json::from_value::<ModelFederation>(bad_total).is_err());

    // 2. Переполнение `entity_offset + entity_count`.
    let mut bad_overflow = base_val.clone();
    bad_overflow["shards"][0]["entity_offset"] = serde_json::json!(u32::MAX);
    bad_overflow["shards"][0]["entity_count"] = serde_json::json!(10);
    assert!(serde_json::from_value::<ModelFederation>(bad_overflow).is_err());

    // 3. Неверный `ShardId` (не равен индексу).
    let mut bad_shard_id = base_val.clone();
    bad_shard_id["shards"][0]["id"] = serde_json::json!(5);
    assert!(serde_json::from_value::<ModelFederation>(bad_shard_id).is_err());

    // 4. Дублирующиеся имена шардов.
    let second_shard = base_val["shards"][0].clone();
    base_val["shards"]
        .as_array_mut()
        .unwrap()
        .push(second_shard);
    base_val["shards"][1]["id"] = serde_json::json!(1);
    base_val["shards"][1]["entity_offset"] = serde_json::json!(10);
    base_val["total_entities"] = serde_json::json!(20);
    assert!(serde_json::from_value::<ModelFederation>(base_val).is_err());

    // 5. Выход `local_offset` за границы шарда в `to_entity_id`.
    let err = fed.to_entity_id(GlobalEntityKey {
        shard_id: ShardId(0),
        local_offset: 10,
    });
    assert!(matches!(err, Err(FederationError::EntityKeyOutOfBounds(_))));
}

/// Проверяет компактный размер `ExactRational` (<= 32 байт) и защиту от `DoS` в `from_decimal_str`.
#[test]
fn exact_rational_size_and_dos_protection() {
    assert!(std::mem::size_of::<ExactRational>() <= 32);

    // Защита от строки > 2048 байт.
    let huge_str = "9".repeat(3_000);
    assert!(matches!(
        ExactRational::from_decimal_str(&huge_str),
        Err(MathError::InputTooLong { .. })
    ));

    // Защита от обхода `MAX_DECIMAL_EXPONENT` комбинацией длинной дроби и огромного `exp10`.
    let bypass_attempt = format!("0.{}e1500", "9".repeat(1_500));
    assert!(matches!(
        ExactRational::from_decimal_str(&bypass_attempt),
        Err(MathError::ExponentOutOfRange(1500) | MathError::InputTooLong { .. })
    ));

    // Защита от слишком длинного числителя в дроби (> 1000 цифр).
    let long_frac = format!("{}/{}", "9".repeat(1_001), "7".repeat(10));
    assert!(matches!(
        ExactRational::from_decimal_str(&long_frac),
        Err(MathError::InputTooLong { .. })
    ));

    // Усечение текста ошибки до короткого сниппета.
    let bad_long = "x".repeat(500);
    let err = ExactRational::from_decimal_str(&bad_long).unwrap_err();
    assert!(err.to_string().len() < 200);

    // Проверка `as_small_parts` и `round_to_exact_integer`.
    let r = ExactRational::new(7, 2).unwrap();
    assert_eq!(r.as_small_parts(), Some((7, 2)));
    assert_eq!(
        r.round_to_exact_integer(RoundMode::HalfUp),
        ExactRational::from_i64(4)
    );
}

/// Проверяет Fail-Closed `AffineConversion` и инвариант `Dimensionless.canonical_unit().quantity() == Dimensionless`.
#[test]
fn units_fail_closed_affine_and_dimensionless_invariant() {
    assert_eq!(
        AffineConversion::new(ExactRational::zero(), ExactRational::zero()),
        Err(UnitError::ZeroConversionFactor)
    );
    assert_eq!(
        AffineConversion::linear(0, 5),
        Err(UnitError::ZeroConversionFactor)
    );
    assert_eq!(
        AffineConversion::linear(1, 0),
        Err(UnitError::Math(MathError::DivisionByZero))
    );

    let conv = AffineConversion::linear(1, 1000).unwrap();
    assert_eq!(conv.factor(), &ExactRational::new(1, 1000).unwrap());
    assert_eq!(conv.offset(), &ExactRational::zero());
    assert_eq!(
        conv.from_canonical(&ExactRational::from_i64(2)).unwrap(),
        ExactRational::from_i64(2000)
    );

    // Инвариант `Dimensionless`: `Ratio`/`Percent`/`Permille` принадлежат `Dimensionless` и совместимы со `Slope`.
    assert_eq!(
        PhysicalQuantity::Dimensionless.canonical_unit().quantity(),
        PhysicalQuantity::Dimensionless
    );
    assert_eq!(
        UnitOfMeasure::Percent.quantity(),
        PhysicalQuantity::Dimensionless
    );
    assert!(UnitOfMeasure::Percent.is_compatible_with(PhysicalQuantity::Slope));
    assert!(UnitOfMeasure::Percent.is_compatible_with(PhysicalQuantity::Dimensionless));
    assert_eq!(
        convert_exact(
            &ExactRational::from_i64(75),
            UnitOfMeasure::Percent,
            UnitOfMeasure::Ratio
        )
        .unwrap(),
        ExactRational::new(3, 4).unwrap()
    );
}

/// Проверяет отказ `NormDate::parse_iso` на ведущий `+` и методы `GeometryQuality`.
#[test]
fn norm_date_rejects_plus_sign_and_geometry_quality_helpers() {
    assert!(NormDate::parse_iso("2024-+2-+9").is_err());
    assert!(NormDate::parse_iso("+202-02-09").is_err());
    assert!(serde_json::from_str::<NormDate>("\"2024-+2-+9\"").is_err());

    assert!(GeometryQuality::Exact.has_zero_chord_error());
    assert!(!GeometryQuality::Approximate.has_zero_chord_error());
    assert!(GeometryQuality::Failed.is_failed());
    assert!(!GeometryQuality::Approximate.is_failed());

    // Проверка стекового fast-path `ScaledI64` на граничных значениях и `scale > 0` / `Big -> Inline`.
    let s = ColumnScale::new(-3).unwrap();
    let v = ScaledI64::from_exact_lossless(&ExactRational::new(15, 2).unwrap(), s).unwrap();
    assert_eq!(v, ScaledI64(7_500));
    assert_eq!(v.to_exact(s), ExactRational::new(15, 2).unwrap());

    let pos_scale = ColumnScale::new(3).unwrap();
    let rounded_pos = ScaledI64::from_exact_rounded(
        &ExactRational::from_i64(2_500),
        pos_scale,
        RoundMode::HalfUp,
    )
    .unwrap();
    assert_eq!(rounded_pos, ScaledI64(3));

    let big_scale = ColumnScale::new(18).unwrap();
    let big_val = ExactRational::from_decimal_str("42000000000000000000000000").unwrap();
    assert_eq!(
        ScaledI64::from_exact_lossless(&big_val, big_scale).unwrap(),
        ScaledI64(42_000_000)
    );
    assert_eq!(
        ScaledI64::from_exact_rounded(&big_val, big_scale, RoundMode::HalfEven).unwrap(),
        ScaledI64(42_000_000)
    );

    // Защита от сырого несокращённого/нулевого `BigRational::new_raw` и пробельного padding > 2048.
    let raw_zero_den = num_rational::BigRational::new_raw(
        num_bigint::BigInt::from(1),
        num_bigint::BigInt::from(0),
    );
    assert_eq!(
        ExactRational::try_from_big(raw_zero_den),
        Err(MathError::DivisionByZero)
    );
    let raw_unreduced = num_rational::BigRational::new_raw(
        num_bigint::BigInt::from(6),
        num_bigint::BigInt::from(8),
    );
    assert_eq!(
        ExactRational::try_from_big(raw_unreduced).unwrap(),
        ExactRational::new(3, 4).unwrap()
    );
    let padded_huge = format!("{}1", " ".repeat(2_049));
    assert!(matches!(
        ExactRational::from_decimal_str(&padded_huge),
        Err(MathError::InputTooLong { .. })
    ));
}
