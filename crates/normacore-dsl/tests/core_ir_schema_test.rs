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
                    predicate: SpatialPredicateKind::FreeTurningCircle,
                    locality: SpatialLocality::LocalTile { halo_mm: 500 },
                    target_scope: None,
                    params: vec![(
                        "diameter".into(),
                        Expr::Literal(LiteralValue::Quantity {
                            value: ExactRational::new(3, 2).expect("3/2"),
                            quantity: PhysicalQuantity::Length,
                            unit: UnitOfMeasure::Meter,
                        }),
                    )],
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

    // Полная рекурсивная валидация сериализованного `RulePackageIr` по Draft 2020-12 схеме.
    let res = validate_json_against_schema(&schema_val, &schema_val, &pkg_val, "$", 0);
    assert!(
        res.is_ok(),
        "сериализованный RulePackageIr не соответствует contracts/core-ir.schema.json: {res:?}"
    );

    let restored =
        RulePackageIr::from_json_slice_bounded(&bytes).expect("round-trip десериализация");
    assert_eq!(restored, pkg);
}

/// Извлекает точное целое `i128` из JSON-числа без перехода в `f64` (I8).
fn json_int_i128(val: &Value) -> Option<i128> {
    val.as_i64()
        .map(i128::from)
        .or_else(|| val.as_u64().map(i128::from))
}

/// Проверяет соответствие JSON-значения имени типа JSON Schema Draft 2020-12.
fn matches_schema_type(val: &Value, ty: &str) -> bool {
    match ty {
        "object" => val.is_object(),
        "array" => val.is_array(),
        "string" => val.is_string(),
        "boolean" => val.is_boolean(),
        "null" => val.is_null(),
        "integer" => json_int_i128(val).is_some(),
        "number" => val.is_number(),
        _ => false,
    }
}

/// Проверяет соответствие строки `s` одному из поддерживаемых паттернов `Core IR` JSON Schema
/// (`ExactRational` и `NormDate` ISO-8601). Fail-Closed для неизвестных паттернов.
fn matches_schema_pattern(pat: &str, s: &str) -> Result<bool, String> {
    const RAT_PAT: &str =
        "^[+-]?(([0-9]+(\\.[0-9]*)?|\\.[0-9]+)([eE][+-]?[0-9]+)?|[0-9]+/[+-]?[1-9][0-9]*)$";
    const DATE_PAT: &str = "^[0-9]{4}-[0-9]{2}-[0-9]{2}$";
    if pat == DATE_PAT {
        let b = s.as_bytes();
        return Ok(b.len() == 10
            && b[0..4].iter().all(u8::is_ascii_digit)
            && b[4] == b'-'
            && b[5..7].iter().all(u8::is_ascii_digit)
            && b[7] == b'-'
            && b[8..10].iter().all(u8::is_ascii_digit));
    }
    if pat == RAT_PAT {
        let body = s.strip_prefix(['+', '-']).unwrap_or(s);
        if let Some((num, den)) = body.split_once('/') {
            let d = den.strip_prefix(['+', '-']).unwrap_or(den);
            let mut db = d.bytes();
            let first_ok = db.next().is_some_and(|c| (b'1'..=b'9').contains(&c));
            return Ok(!num.is_empty()
                && num.bytes().all(|c| c.is_ascii_digit())
                && first_ok
                && db.all(|c| c.is_ascii_digit()));
        }
        let (mant, exp) = match body.find(['e', 'E']) {
            Some(pos) => (&body[..pos], Some(&body[pos + 1..])),
            None => (body, None),
        };
        let mant_ok = if let Some((a, b)) = mant.split_once('.') {
            (!a.is_empty() || !b.is_empty())
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        } else {
            !mant.is_empty() && mant.bytes().all(|c| c.is_ascii_digit())
        };
        let exp_ok = exp.is_none_or(|e| {
            let ed = e.strip_prefix(['+', '-']).unwrap_or(e);
            !ed.is_empty() && ed.bytes().all(|c| c.is_ascii_digit())
        });
        return Ok(mant_ok && exp_ok);
    }
    Err(format!("неподдерживаемый pattern в схеме: `{pat}`"))
}

/// Компактный рекурсивный валидатор подмножества JSON Schema Draft 2020-12 (`$ref`, `type`,
/// `const`, `oneOf`, `anyOf`, `properties`, `required`, `additionalProperties`, `items`,
/// `prefixItems`, `minItems`, `maxItems`, `minimum`, `maximum`, `maxLength`, `pattern`).
fn validate_json_against_schema(
    root: &Value,
    schema: &Value,
    val: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    if depth > 128 {
        return Err(format!(
            "{path}: превышена глубина рекурсии валидатора схемы"
        ));
    }
    if let Some(allow) = schema.as_bool() {
        return if allow {
            Ok(())
        } else {
            Err(format!("{path}: значение запрещено булевой схемой false"))
        };
    }
    let Some(obj) = schema.as_object() else {
        return Err(format!(
            "{path}: некорректный узел схемы (не объект и не bool)"
        ));
    };
    if let Some(ref_str) = obj.get("$ref").and_then(Value::as_str) {
        let def_name = ref_str
            .strip_prefix("#/$defs/")
            .ok_or_else(|| format!("{path}: неподдерживаемая ссылка $ref `{ref_str}`"))?;
        let target = root
            .get("$defs")
            .and_then(|d| d.get(def_name))
            .ok_or_else(|| format!("{path}: ссылка $ref `{ref_str}` не найдена в $defs"))?;
        validate_json_against_schema(root, target, val, path, depth + 1)?;
    }
    if let Some(expected) = obj.get("const")
        && val != expected
    {
        return Err(format!(
            "{path}: ожидалась константа {expected}, получено {val}"
        ));
    }
    if let Some(ty_node) = obj.get("type") {
        let ok = match ty_node {
            Value::String(t) => matches_schema_type(val, t),
            Value::Array(ts) => ts
                .iter()
                .filter_map(Value::as_str)
                .any(|t| matches_schema_type(val, t)),
            _ => false,
        };
        if !ok {
            return Err(format!("{path}: неверный тип JSON (ожидалось {ty_node})"));
        }
    }
    if let Some(n) = json_int_i128(val) {
        if let Some(lo) = obj.get("minimum").and_then(json_int_i128)
            && n < lo
        {
            return Err(format!("{path}: значение {n} < minimum {lo}"));
        }
        if let Some(hi) = obj.get("maximum").and_then(json_int_i128)
            && n > hi
        {
            return Err(format!("{path}: значение {n} > maximum {hi}"));
        }
    }
    if let Some(s) = val.as_str() {
        if let Some(max_len) = obj.get("maxLength").and_then(Value::as_u64)
            && u64::try_from(s.chars().count()).is_ok_and(|n| n > max_len)
        {
            return Err(format!(
                "{path}: длина строки {} > maxLength {max_len}",
                s.chars().count()
            ));
        }
        if let Some(pat) = obj.get("pattern").and_then(Value::as_str)
            && !matches_schema_pattern(pat, s)?
        {
            return Err(format!(
                "{path}: строка `{s}` не соответствует pattern `{pat}`"
            ));
        }
    }
    if let Some(val_obj) = val.as_object() {
        if let Some(reqs) = obj.get("required").and_then(Value::as_array) {
            for req in reqs.iter().filter_map(Value::as_str) {
                if !val_obj.contains_key(req) {
                    return Err(format!("{path}: отсутствует обязательное поле `{req}`"));
                }
            }
        }
        let props = obj.get("properties").and_then(Value::as_object);
        if let Some(ps) = props {
            for (k, sub) in ps {
                if let Some(v) = val_obj.get(k) {
                    let child_path = format!("{path}.{k}");
                    validate_json_against_schema(root, sub, v, &child_path, depth + 1)?;
                }
            }
        }
        if let Some(add_prop) = obj.get("additionalProperties") {
            for (k, v) in val_obj {
                let known = props.is_some_and(|ps| ps.contains_key(k));
                if !known {
                    let child_path = format!("{path}.{k}");
                    validate_json_against_schema(root, add_prop, v, &child_path, depth + 1)?;
                }
            }
        }
    }
    if let Some(arr) = val.as_array() {
        let len_u64 = u64::try_from(arr.len()).unwrap_or(u64::MAX);
        if let Some(min_i) = obj.get("minItems").and_then(Value::as_u64)
            && len_u64 < min_i
        {
            return Err(format!(
                "{path}: элементов {} < minItems {min_i}",
                arr.len()
            ));
        }
        if let Some(max_i) = obj.get("maxItems").and_then(Value::as_u64)
            && len_u64 > max_i
        {
            return Err(format!(
                "{path}: элементов {} > maxItems {max_i}",
                arr.len()
            ));
        }
        let mut prefix_len = 0usize;
        if let Some(prefix) = obj.get("prefixItems").and_then(Value::as_array) {
            prefix_len = prefix.len();
            for (idx, sub) in prefix.iter().enumerate() {
                if let Some(item) = arr.get(idx) {
                    let child_path = format!("{path}[{idx}]");
                    validate_json_against_schema(root, sub, item, &child_path, depth + 1)?;
                }
            }
        }
        if let Some(items_schema) = obj.get("items") {
            for (idx, item) in arr.iter().enumerate().skip(prefix_len) {
                let child_path = format!("{path}[{idx}]");
                validate_json_against_schema(root, items_schema, item, &child_path, depth + 1)?;
            }
        }
    }
    if let Some(variants) = obj.get("oneOf").and_then(Value::as_array) {
        let mut matched = 0usize;
        for sub in variants {
            if validate_json_against_schema(root, sub, val, path, depth + 1).is_ok() {
                matched += 1;
            }
        }
        if matched != 1 {
            return Err(format!(
                "{path}: oneOf ожидает ровно 1 совпадение, получено {matched}"
            ));
        }
    }
    if let Some(variants) = obj.get("anyOf").and_then(Value::as_array) {
        let ok = variants
            .iter()
            .any(|sub| validate_json_against_schema(root, sub, val, path, depth + 1).is_ok());
        if !ok {
            return Err(format!("{path}: ни одна ветка anyOf не подошла"));
        }
    }
    Ok(())
}

#[test]
#[allow(clippy::expect_used)]
fn schema_validator_rejects_broken_rule_package_payloads() {
    let schema_val: Value =
        serde_json::from_str(&core_ir_json_schema_pretty().expect("схема")).expect("JSON схемы");
    let reg = RegulatoryScope {
        jurisdiction: Jurisdiction::Ru,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![LifecycleScope::NewBuild],
        effective_from: None,
        effective_until: None,
    };
    let scope = OntologyScope::for_class(ClassId(10));
    let base_pkg = RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "neg-test".into(),
            code: "СП 1.13130.2020".into(),
            title_ru: "Негативный тест схемы".into(),
            references: vec![],
        },
        document_scope: DocumentScope {
            regulatory: reg.clone(),
            facility_scope: None,
            subject_scope: Some(scope.clone()),
        },
        derived_properties: vec![DerivedPropertyDef {
            prop_id: PropId(10),
            owner_scope: scope.clone(),
            layer: 1,
            depends_on: vec![PropId(1)],
            expr: Expr::Round {
                expr: Box::new(Expr::SelfProp(PropId(1))),
                step: ExactRational::from_i64(1),
                unit: None,
                mode: RoundMode::HalfUp,
            },
            source_span: "п. 1".into(),
        }],
        tables: vec![],
        rules: vec![RuleIr {
            id: "r1".into(),
            clause_id: "1.1".into(),
            source_span: "п. 1.1".into(),
            verifiability: ClauseVerifiability::ExecutableNative,
            modality: DeonticModality::Must,
            authority_rank: 100,
            selector: RuleSelector {
                regulatory_scope: reg,
                facility_scope: None,
                subject_scope: scope,
                context_predicates: vec![],
            },
            context: None,
            exclude_when: None,
            body: RuleBody::Assertion {
                target: Expr::Literal(LiteralValue::Bool(true)),
                alternatives: AlternativeCompliance::default(),
            },
            overrides: vec![],
            profile: DecidabilityProfile::DecidableLinear,
        }],
    };
    let valid_val = serde_json::to_value(&base_pkg).expect("сериализация базового пакета");
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &valid_val, "$", 0).is_ok(),
        "базовый пакет обязан проходить валидацию"
    );

    // 1. Неверный тип поля (`schema_version` как строка вместо `integer`).
    let mut bad_type = valid_val.clone();
    bad_type["schema_version"] = Value::String("1".into());
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &bad_type, "$", 0).is_err(),
        "неверный тип schema_version обязан отклоняться"
    );

    // 2. Отсутствующее обязательное поле (`rules` удалено из корня; `clause_id` удалён из правила).
    let mut missing_root = valid_val.clone();
    missing_root
        .as_object_mut()
        .expect("root object")
        .remove("rules");
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &missing_root, "$", 0).is_err(),
        "отсутствие обязательного поля `rules` обязано отклоняться"
    );
    let mut missing_clause = valid_val.clone();
    missing_clause["rules"][0]
        .as_object_mut()
        .expect("rule object")
        .remove("clause_id");
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &missing_clause, "$", 0).is_err(),
        "отсутствие обязательного поля `clause_id` обязано отклоняться"
    );

    // 3. Лишнее поле в enum-обёртке `RuleBody` (`additionalProperties: false`).
    let mut extra_field = valid_val.clone();
    extra_field["rules"][0]["body"]
        .as_object_mut()
        .expect("body object")
        .insert("rogue_key".into(), Value::Bool(true));
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &extra_field, "$", 0).is_err(),
        "лишнее поле в RuleBody (additionalProperties: false) обязано отклоняться"
    );

    // 4. Нарушение `minimum` (`authority_rank: -1`), `oneOf`/`const` (`modality`) и `maxLength`.
    let mut bad_min = valid_val.clone();
    bad_min["rules"][0]["authority_rank"] = Value::from(-1);
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &bad_min, "$", 0).is_err(),
        "отрицательный authority_rank (minimum: 0) обязан отклоняться"
    );
    let mut bad_enum = valid_val.clone();
    bad_enum["rules"][0]["modality"] = Value::String("MAYBE".into());
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &bad_enum, "$", 0).is_err(),
        "неизвестная модальность обязана отклоняться по oneOf/const"
    );
    let mut bad_len = valid_val.clone();
    bad_len["derived_properties"][0]["expr"]["round"]["step"] = Value::String("1".repeat(2_049));
    assert!(
        validate_json_against_schema(&schema_val, &schema_val, &bad_len, "$", 0).is_err(),
        "строка ExactRational длиннее maxLength (2048) обязана отклоняться"
    );

    // 5. Нарушение `pattern` для `ExactRational` и `NormDate`.
    for bad_rat in ["1/0", "abc", "1.2.3", "1e", "/2", ""] {
        let mut p = valid_val.clone();
        p["derived_properties"][0]["expr"]["round"]["step"] = Value::String(bad_rat.into());
        assert!(
            validate_json_against_schema(&schema_val, &schema_val, &p, "$", 0).is_err(),
            "невалидный ExactRational `{bad_rat}` обязан отклоняться по pattern"
        );
    }
    for bad_date in ["2020/01/01", "2020-1-1", "20200101", "abcd-ef-gh"] {
        let mut p = valid_val.clone();
        p["document_scope"]["regulatory"]["effective_from"] = Value::String(bad_date.into());
        assert!(
            validate_json_against_schema(&schema_val, &schema_val, &p, "$", 0).is_err(),
            "невалидная дата `{bad_date}` обязана отклоняться по pattern"
        );
    }
}
