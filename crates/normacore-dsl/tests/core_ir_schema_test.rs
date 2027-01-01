//! Контрактные тесты генерации `JSON Schema` (`contracts/core-ir.schema.json`) для `RulePackageIr`.

use std::fs;
use std::path::PathBuf;

use normacore_core::{
    ClassId, DeonticModality, ExactRational, FireResistanceRating, Jurisdiction, LifecycleScope,
    NormDate, OntologyScope, PhysicalQuantity, PropId, PropertyType, RoundMode, SubstantiationKind,
    UnitOfMeasure,
};
use normacore_dsl::{
    AggregateOp, AggregationScope, AlternativeCompliance, AxisKey, AxisMatchMode, BinaryOp,
    CORE_IR_SCHEMA_VERSION, CellValue, ClauseVerifiability, DecidabilityProfile,
    DerivedPropertyDef, DocumentMeta, DocumentScope, Expr, InterpolationMode, LiteralValue,
    MandatoryLevel, ModifierOp, ModifierPolicy, RegulatoryScope, RuleBody, RuleIr, RulePackageIr,
    RuleSelector, SelectorCmpOp, SelectorPredicate, SmartTable, SpatialLocality,
    SpatialPredicateKind, TableAxis, TableCmpOp, TableDomain, TableEntry, TableModifier,
    core_ir_json_schema, core_ir_json_schema_pretty,
};
use serde_json::Value;

/// Возвращает путь к коммитимому файлу контракта `contracts/core-ir.schema.json`.
fn contract_schema_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("contracts")
        .join("core-ir.schema.json")
}

#[test]
#[allow(clippy::expect_used)]
fn contracts_core_ir_schema_matches_generated_output_byte_for_byte() {
    let generated = core_ir_json_schema_pretty().expect("JSON Schema обязана сериализоваться");
    let on_disk = fs::read_to_string(contract_schema_path())
        .expect("файл contracts/core-ir.schema.json обязан существовать");
    assert!(
        !on_disk.contains('\r'),
        "contracts/core-ir.schema.json обязан использовать строго LF (без CRLF)"
    );
    assert_eq!(
        on_disk, generated,
        "contracts/core-ir.schema.json устарел: выполните `cargo run -p normacore-dsl --example generate_core_ir_schema`"
    );
}

#[test]
#[allow(clippy::expect_used)]
fn core_ir_schema_has_no_raw_dto_leaks_duplicates_or_floats() {
    let raw = core_ir_json_schema_pretty().expect("JSON Schema обязана сериализоваться");
    let val: Value = serde_json::from_str(&raw).expect("валидный JSON");

    // 1. Draft 2020-12 и корневые метаданные на русском языке (I14).
    assert_eq!(
        val.get("$schema").and_then(Value::as_str),
        Some("https://json-schema.org/draft/2020-12/schema")
    );
    assert_eq!(
        val.get("title").and_then(Value::as_str),
        Some("RulePackageIr")
    );
    let root_desc = val
        .get("description")
        .and_then(Value::as_str)
        .expect("корневое description обязательно");
    assert!(
        root_desc
            .chars()
            .any(|c| ('а'..='я').contains(&c) || ('А'..='Я').contains(&c)),
        "корневое description обязано быть на русском языке"
    );

    // 2. Никаких утечек внутренних `Raw*` DTO и дубликатов вроде `Expr2`.
    for forbidden in [
        "RawExpr",
        "RawSmartTable",
        "RawRulePackageIr",
        "Raw",
        "DTO",
        "Непроверенный",
    ] {
        assert!(
            !raw.contains(forbidden),
            "внутренний маркер `{forbidden}` не должен попадать в contracts/core-ir.schema.json"
        );
    }

    // 3. Строгий запрет чисел с плавающей точкой в Core IR (I8).
    assert!(
        !raw.contains("\"type\": \"number\""),
        "в Core IR схеме запрещён JSON-тип `number` (float/f64)"
    );
    assert!(
        !raw.contains("\"format\": \"float\"") && !raw.contains("\"format\": \"double\""),
        "в Core IR схеме запрещены форматы float/double"
    );

    // 4. Все `$defs` имеют русскоязычное `description` и не имеют числовых суффиксов дублей.
    let defs = val
        .get("$defs")
        .and_then(Value::as_object)
        .expect("секция $defs обязана присутствовать");
    assert!(defs.len() >= 45, "ожидается полная карта типов Core IR");
    for (name, schema) in defs {
        assert!(
            !name.chars().last().is_some_and(|c| c.is_ascii_digit()),
            "обнаружен дубликат типа схемы с числовым суффиксом: `{name}`"
        );
        let desc = schema
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert!(
            desc.chars()
                .any(|c| ('а'..='я').contains(&c) || ('А'..='Я').contains(&c)),
            "тип `{name}` в $defs обязан иметь русскоязычное description (I14)"
        );
    }

    // 5. Все рекурсивные ссылки внутри `Expr` ведут строго на `#/$defs/Expr`.
    let expr_json = serde_json::to_string(&defs["Expr"]).expect("Expr сериализуется");
    assert!(expr_json.contains("\"#/$defs/Expr\""));
    assert!(!expr_json.contains("Expr2"));
}

#[test]
#[allow(clippy::expect_used)]
fn core_ir_schema_covers_all_required_root_and_def_types() {
    let raw = core_ir_json_schema_pretty().expect("JSON Schema обязана сериализоваться");
    let val: Value = serde_json::from_str(&raw).expect("валидный JSON");

    let required: Vec<&str> = val["required"]
        .as_array()
        .expect("root.required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for field in [
        "schema_version",
        "document",
        "document_scope",
        "derived_properties",
        "tables",
        "rules",
    ] {
        assert!(
            required.contains(&field),
            "корневое обязательное поле `{field}` отсутствует в схеме"
        );
    }

    let defs = val["$defs"].as_object().expect("$defs");
    for expected_def in [
        "AggregateOp",
        "AggregationScope",
        "AlternativeCompliance",
        "AxisKey",
        "AxisMatchMode",
        "BinaryOp",
        "CellValue",
        "ClauseVerifiability",
        "DecidabilityProfile",
        "DeonticModality",
        "DerivedPropertyDef",
        "DocumentMeta",
        "DocumentScope",
        "ExactRational",
        "Expr",
        "FireResistanceRating",
        "InterpolationMode",
        "Jurisdiction",
        "LifecycleScope",
        "LiteralValue",
        "MandatoryLevel",
        "ModifierOp",
        "ModifierPolicy",
        "NormDate",
        "OntologyScope",
        "PhysicalQuantity",
        "RegulatoryScope",
        "RoundMode",
        "RuleBody",
        "RuleIr",
        "RuleSelector",
        "SelectorPredicate",
        "SmartTable",
        "SpatialLocality",
        "SpatialPredicateKind",
        "SubstantiationKind",
        "TableAxis",
        "TableCmpOp",
        "TableDomain",
        "TableEntry",
        "TableModifier",
        "UnitOfMeasure",
    ] {
        assert!(
            defs.contains_key(expected_def),
            "в $defs отсутствует обязательный контрактный тип `{expected_def}`"
        );
    }
}

#[test]
#[allow(clippy::expect_used)]
fn core_ir_schema_generation_is_deterministic() {
    let a = core_ir_json_schema_pretty().expect("первая генерация");
    let b = core_ir_json_schema_pretty().expect("вторая генерация");
    assert_eq!(a, b);
    assert_eq!(
        serde_json::to_value(core_ir_json_schema()).expect("val a"),
        serde_json::to_value(core_ir_json_schema()).expect("val b")
    );
}

#[test]
#[allow(clippy::expect_used)]
fn serialized_full_rule_package_conforms_to_schema_structure_and_roundtrips() {
    let d2020 = NormDate::new(2020, 1, 1).expect("дата");
    let reg = RegulatoryScope {
        jurisdiction: Jurisdiction::By,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![LifecycleScope::NewBuild],
        effective_from: Some(d2020),
        effective_until: None,
    };
    let scope = OntologyScope::for_class(ClassId(10));
    let pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "sn-schema-test".into(),
            code: "СН 2.02.05-2020".into(),
            title_ru: "Пожарная безопасность зданий и сооружений".into(),
            references: vec!["СТБ 1961".into()],
        },
        document_scope: DocumentScope {
            regulatory: reg.clone(),
            facility_scope: Some(OntologyScope::for_class(ClassId(1))),
            subject_scope: Some(scope.clone()),
        },
        derived_properties: vec![DerivedPropertyDef {
            prop_id: PropId(500),
            owner_scope: scope.clone(),
            layer: 1,
            depends_on: vec![PropId(1)],
            expr: Expr::Round {
                expr: Box::new(Expr::SelfProp(PropId(1))),
                step: ExactRational::new(1, 2).expect("1/2"),
                unit: Some(UnitOfMeasure::Meter),
                mode: RoundMode::HalfUp,
            },
            source_span: "Табл. 1".into(),
        }],
        tables: vec![SmartTable {
            id: "t_fire_1".into(),
            source_span: "Табл. 1".into(),
            axes: vec![TableAxis {
                name: "degree".into(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into(), "II".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            }],
            interpolation: InterpolationMode::ExactMatch,
            output_type: PropertyType::FireRating,
            output_unit: None,
            entries: vec![
                TableEntry {
                    keys: vec![AxisKey::Exact(LiteralValue::Enum("I".into()))],
                    cell: CellValue::Value(LiteralValue::FireRating(FireResistanceRating {
                        r: Some(120),
                        e: Some(120),
                        i: Some(120),
                        w: None,
                        s: None,
                    })),
                },
                TableEntry {
                    keys: vec![AxisKey::Exact(LiteralValue::Enum("II".into()))],
                    cell: CellValue::NotRegulated,
                },
            ],
            modifier_policy: ModifierPolicy::Cumulative,
            modifiers: vec![TableModifier {
                id: "m1".into(),
                source_note: "прим. 1".into(),
                when: Expr::Literal(LiteralValue::Bool(false)),
                op: ModifierOp::OverrideCell(CellValue::CrossRef("5.1".into())),
            }],
        }],
        rules: vec![
            RuleIr {
                id: "r_table".into(),
                clause_id: "5.1".into(),
                source_span: "п. 5.1".into(),
                verifiability: ClauseVerifiability::ExecutableNative,
                modality: DeonticModality::Must,
                authority_rank: 100,
                selector: RuleSelector {
                    regulatory_scope: reg.clone(),
                    facility_scope: None,
                    subject_scope: scope.clone(),
                    context_predicates: vec![SelectorPredicate::PropCmp {
                        prop: PropId(1),
                        op: SelectorCmpOp::Ge,
                        value: LiteralValue::Quantity {
                            value: ExactRational::from_i64(3),
                            quantity: PhysicalQuantity::Length,
                            unit: UnitOfMeasure::Meter,
                        },
                    }],
                },
                context: Some(Expr::SpatialCall {
                    predicate: SpatialPredicateKind::Intersects,
                    locality: SpatialLocality::LocalTile { halo_mm: 500 },
                    target_scope: None,
                    params: vec![],
                }),
                exclude_when: None,
                body: RuleBody::TableCheck {
                    table_id: "t_fire_1".into(),
                    args: vec![Expr::SelfProp(PropId(2))],
                    target_expr: Expr::SelfProp(PropId(3)),
                    cmp: TableCmpOp::MeetsFireRating,
                    alternatives: AlternativeCompliance {
                        branches: vec![Expr::Aggregate {
                            op: AggregateOp::Any,
                            var: "x".into(),
                            target_scope: scope.clone(),
                            via_relation: None,
                            agg_scope: AggregationScope::PerFireCompartment,
                            group_by: None,
                            filter: None,
                            body: Some(Box::new(Expr::Binary {
                                op: BinaryOp::Eq,
                                left: Box::new(Expr::VarProp {
                                    var: "x".into(),
                                    prop: PropId(4),
                                }),
                                right: Box::new(Expr::Literal(LiteralValue::Bool(true))),
                            })),
                            result_unit: None,
                        }],
                        allowed_substantiations: vec![SubstantiationKind::FireRiskCalculation],
                    },
                },
                overrides: vec![],
                profile: DecidabilityProfile::DecidableTable,
            },
            RuleIr {
                id: "r_manual".into(),
                clause_id: "5.2".into(),
                source_span: "п. 5.2".into(),
                verifiability: ClauseVerifiability::DocumentOnly,
                modality: DeonticModality::Recommended,
                authority_rank: 50,
                selector: RuleSelector {
                    regulatory_scope: reg,
                    facility_scope: None,
                    subject_scope: scope,
                    context_predicates: vec![],
                },
                context: None,
                exclude_when: None,
                body: RuleBody::ManualCheck {
                    instruction_ru: "Проверить сертификат пожарной безопасности".into(),
                    required_evidence: vec!["fire_cert".into()],
                },
                overrides: vec![],
                profile: DecidabilityProfile::DecidableLinear,
            },
        ],
    };

    let bytes = serde_json::to_vec_pretty(&pkg).expect("сериализация RulePackageIr");
    let pkg_val: Value = serde_json::from_slice(&bytes).expect("JSON-значение пакета");
    let schema_val: Value =
        serde_json::from_str(&core_ir_json_schema_pretty().expect("схема")).expect("JSON схемы");

    // Все обязательные поля корневой схемы присутствуют в сериализованном `RulePackageIr`,
    // и лишних полей за пределами `schema.properties` нет.
    let schema_props = schema_val["properties"].as_object().expect("properties");
    let pkg_obj = pkg_val.as_object().expect("объект пакета");
    for req in schema_val["required"]
        .as_array()
        .expect("required")
        .iter()
        .filter_map(Value::as_str)
    {
        assert!(pkg_obj.contains_key(req), "отсутствует поле `{req}`");
    }
    for key in pkg_obj.keys() {
        assert!(
            schema_props.contains_key(key),
            "неописанное в схеме поле `{key}`"
        );
    }

    let restored =
        RulePackageIr::from_json_slice_bounded(&bytes).expect("round-trip десериализация");
    assert_eq!(restored, pkg);
}
