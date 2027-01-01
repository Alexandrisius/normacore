//! Тесты `RulePackageIr`, `RuleIr`, `DerivedPropertyDef`, `RegulatoryScope` и `RuleSelector`
//! (включая `TryFrom<Raw*>` и sound pushdown в `RoaringBitmap`).

use std::collections::HashSet;

use normacore_core::{
    ClassId, DeonticModality, ExactRational, Jurisdiction, JurisdictionProfile, LifecycleScope,
    NormDate, OntologyGraph, OntologyScope, PhysicalQuantity, PropId, PropertyDefinition,
    PropertyType, RoundMode, UnitOfMeasure, UpperRootKind,
};
use normacore_dsl::{
    AggregateOp, AggregationScope, AlternativeCompliance, AxisKey, AxisMatchMode, BinaryOp,
    CORE_IR_SCHEMA_VERSION, CellValue, ChapterScope, ClauseScope, ClauseVerifiability,
    DecidabilityProfile, DerivedPropertyDef, DocumentMeta, DocumentScope, Expr, InterpolationMode,
    IrValidationError, LiteralValue, MAX_ALTERNATIVE_BRANCHES, MAX_DERIVED_LAYERS,
    MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS, MAX_SCOPE_ITEMS, MAX_SOURCE_BYTES,
    MAX_TABLE_AXES, MAX_TEXT_FIELD_LEN, MandatoryLevel, MergedScope, ModifierPolicy,
    PartialRegulatoryScope, RegulatoryScope, RuleBody, RuleHeader, RuleIr, RulePackageIr,
    RuleScopeOverride, RuleSelector, ScopeError, SelectorCmpOp, SelectorPredicate, SmartTable,
    SpatialLocality, SpatialPredicateKind, TableAxis, TableCmpOp, TableDomain, TableEntry, UnaryOp,
    extract_selector_predicates, stratify_derived,
};

/// Создаёт валидный минимальный `RulePackageIr` для тестов мутаций и десериализации.
#[allow(clippy::expect_used)]
fn sample_package() -> RulePackageIr {
    let reg = RegulatoryScope {
        jurisdiction: Jurisdiction::By,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![LifecycleScope::NewBuild],
        effective_from: Some(NormDate::new(2020, 1, 1).expect("дата")),
        effective_until: Some(NormDate::new(2030, 12, 31).expect("дата")),
    };
    let selector = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(ClassId(1)),
        regulatory_scope: reg.clone(),
        context_predicates: vec![SelectorPredicate::PropBool {
            prop: PropId(1),
            expected: true,
        }],
    };
    RulePackageIr {
        schema_version: CORE_IR_SCHEMA_VERSION,
        document: DocumentMeta {
            doc_id: "sn-4-02-03".to_owned(),
            code: "СН 4.02.03-2019".to_owned(),
            title_ru: "Отопление, вентиляция и кондиционирование".to_owned(),
            references: vec!["ТКП 45-2.02-315".to_owned()],
        },
        document_scope: DocumentScope {
            regulatory: reg,
            facility_scope: None,
            subject_scope: Some(OntologyScope::for_class(ClassId(1))),
        },
        derived_properties: vec![],
        tables: vec![],
        rules: vec![RuleIr {
            id: "r1".to_owned(),
            clause_id: "6.4.4".to_owned(),
            source_span: "СН 4.02.03-2019 п. 6.4.4".to_owned(),
            authority_rank: 20,
            overrides: vec![],
            verifiability: ClauseVerifiability::ExecutableNative,
            modality: DeonticModality::Must,
            profile: DecidabilityProfile::DecidableLinear,
            selector,
            context: None,
            exclude_when: None,
            body: RuleBody::Assertion {
                target: Expr::Literal(LiteralValue::Bool(true)),
                alternatives: AlternativeCompliance::default(),
            },
        }],
    }
}

#[test]
fn package_validation_checks_version_duplicates_raw_types_and_roundtrips() {
    let pkg = sample_package();
    assert!(pkg.validate_ir().is_ok());
    let json = serde_json::to_string(&pkg).expect("сериализация");
    let decoded: RulePackageIr = serde_json::from_str(&json).expect("десериализация");
    assert_eq!(pkg, decoded);
    assert_eq!(pkg.rules[0].header().id, "r1");

    let mut bad_ver = pkg.clone();
    bad_ver.schema_version = 99;
    assert!(matches!(
        bad_ver.validate_ir(),
        Err(IrValidationError::UnsupportedSchemaVersion {
            found: 99,
            expected: CORE_IR_SCHEMA_VERSION
        })
    ));

    let mut dup_rule = pkg.clone();
    dup_rule.rules.push(dup_rule.rules[0].clone());
    assert!(matches!(
        dup_rule.validate_ir(),
        Err(IrValidationError::DuplicateId { kind: "rule", .. })
    ));

    // Поштучная десериализация `RuleIr`, `RuleSelector`, `DerivedPropertyDef` защищена `TryFrom<Raw*>`.
    let mut bad_rule = pkg.rules[0].clone();
    bad_rule.id = "x".repeat(MAX_IDENTIFIER_LEN + 1);
    let bad_rule_json = serde_json::to_string(&bad_rule).expect("json");
    assert!(serde_json::from_str::<RuleIr>(&bad_rule_json).is_err());

    let mut bad_sel = pkg.rules[0].selector.clone();
    bad_sel.context_predicates.push(SelectorPredicate::PropEq {
        prop: PropId(1),
        value: LiteralValue::Quantity {
            value: ExactRational::from_i64(5),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Second,
        },
    });
    let bad_sel_json = serde_json::to_string(&bad_sel).expect("json");
    assert!(serde_json::from_str::<RuleSelector>(&bad_sel_json).is_err());

    let bad_derived = DerivedPropertyDef {
        prop_id: PropId(99),
        owner_scope: OntologyScope::for_class(ClassId(1)),
        layer: 0,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "п. 1".to_owned(),
    };
    let bad_derived_json = serde_json::to_string(&bad_derived).expect("json");
    assert!(serde_json::from_str::<DerivedPropertyDef>(&bad_derived_json).is_err());

    let mut bad_layer = pkg;
    bad_layer.derived_properties.push(DerivedPropertyDef {
        prop_id: PropId(99),
        owner_scope: OntologyScope::for_class(ClassId(1)),
        layer: MAX_DERIVED_LAYERS + 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "п. 1".to_owned(),
    });
    assert!(matches!(
        bad_layer.validate_ir(),
        Err(IrValidationError::InvalidDerivedLayer { .. })
    ));
}

#[test]
fn package_selector_dos_and_bounded_json_sanitization() {
    let mut pkg_in = sample_package();
    pkg_in.rules[0]
        .selector
        .context_predicates
        .push(SelectorPredicate::PropIn {
            prop: PropId(1),
            values: vec![LiteralValue::Int(1); MAX_IN_SET_ITEMS + 1],
        });
    assert!(matches!(
        pkg_in.validate_ir(),
        Err(IrValidationError::CollectionLimitExceeded {
            kind: "selector_prop_in",
            ..
        })
    ));

    let mut pkg_tc = sample_package();
    pkg_tc.rules[0].body = RuleBody::TableCheck {
        table_id: "t1".to_owned(),
        args: vec![Expr::Literal(LiteralValue::Int(1)); MAX_TABLE_AXES + 1],
        target_expr: Expr::Literal(LiteralValue::Int(1)),
        cmp: TableCmpOp::Le,
        alternatives: AlternativeCompliance::default(),
    };
    assert!(matches!(
        pkg_tc.validate_ir(),
        Err(IrValidationError::CollectionLimitExceeded {
            kind: "table_check_args",
            ..
        })
    ));

    let oversized = vec![b' '; normacore_dsl::MAX_SOURCE_BYTES + 1];
    assert!(matches!(
        RulePackageIr::from_json_slice_bounded(&oversized),
        Err(IrValidationError::SourceTooLarge { .. })
    ));

    let bad_json = format!("{{\"bad\":\"{}\n\r\"}}", "a".repeat(2_000));
    match RulePackageIr::from_json_slice_bounded(bad_json.as_bytes()) {
        Err(IrValidationError::JsonParse(msg)) => {
            assert!(msg.len() <= MAX_IDENTIFIER_LEN);
            assert!(!msg.chars().any(char::is_control));
        }
        other => panic!("ожидался санитизированный JsonParse, получено {other:?}"),
    }
}

#[test]
fn regulatory_scope_and_selector_pushdown_safety_including_empty_prop_in() {
    let d2020 = NormDate::new(2020, 1, 1).expect("дата");
    let d2025 = NormDate::new(2025, 6, 15).expect("дата");
    let d2031 = NormDate::new(2031, 1, 1).expect("дата");

    let eaeu = RegulatoryScope {
        jurisdiction: Jurisdiction::Eaeu,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![],
        effective_from: Some(d2020),
        effective_until: Some(NormDate::new(2030, 12, 31).expect("дата")),
    };
    assert!(eaeu.matches_project(Jurisdiction::By, LifecycleScope::Reconstruction, d2025));
    assert!(eaeu.matches_project(Jurisdiction::Ru, LifecycleScope::NewBuild, d2025));
    assert!(!eaeu.matches_project(Jurisdiction::By, LifecycleScope::NewBuild, d2031));

    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
    let fire_prop = graph
        .add_property(
            "wall_fire_rating",
            "Огнестойкость стены",
            PropertyType::FireRating,
            None,
            normacore_core::JurisdictionProfile::Global,
            Some(wall),
        )
        .expect("prop");
    let area_id = graph.standard_props().expect("стандартные свойства").area;

    let mut sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(wall),
        regulatory_scope: eaeu.clone(),
        context_predicates: vec![SelectorPredicate::PropCmp {
            prop: area_id,
            op: SelectorCmpOp::Ge,
            value: LiteralValue::Quantity {
                value: ExactRational::from_i64(50),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            },
        }],
    };
    assert!(sel.is_pushdown_safe(&graph, &[]));
    let derived = vec![DerivedPropertyDef {
        prop_id: area_id,
        owner_scope: OntologyScope::for_class(wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(0)),
        source_span: "test".to_owned(),
    }];
    assert!(!sel.is_pushdown_safe(&graph, &derived));

    // Пустой `PropIn` на `FireRating` НЕ должен проходить vacuous truth!
    let empty_in_fire = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(wall),
        regulatory_scope: eaeu.clone(),
        context_predicates: vec![SelectorPredicate::PropIn {
            prop: fire_prop,
            values: vec![],
        }],
    };
    assert!(!empty_in_fire.is_pushdown_safe(&graph, &[]));

    // Несовместимая единица `area >= 5 s` и порядковое сравнение `FireRating` -> небезопасно.
    sel.context_predicates = vec![SelectorPredicate::PropCmp {
        prop: area_id,
        op: SelectorCmpOp::Ge,
        value: LiteralValue::Quantity {
            value: ExactRational::from_i64(5),
            quantity: PhysicalQuantity::Time,
            unit: UnitOfMeasure::Second,
        },
    }];
    assert!(!sel.is_pushdown_safe(&graph, &[]));

    let bad_ord_sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(wall),
        regulatory_scope: eaeu,
        context_predicates: vec![SelectorPredicate::PropCmp {
            prop: fire_prop,
            op: SelectorCmpOp::Ge,
            value: LiteralValue::Int(60),
        }],
    };
    assert!(!bad_ord_sel.is_pushdown_safe(&graph, &[]));
}

/// Строит рациональное число `2^32768`, гарантированно превышающее `MAX_MODIFIER_RATIONAL_BITS` (`16_384`).
fn huge_rational() -> ExactRational {
    let mut r = ExactRational::from_i64(2);
    for _ in 0..15 {
        r = r.checked_mul_exact(&r);
    }
    r
}

#[test]
fn fail_closed_deserialize_all_public_scope_and_rule_types() {
    let d_hi = NormDate::new(2026, 1, 1).expect("дата");
    let d_lo = NormDate::new(2020, 1, 1).expect("дата");

    let bad_reg = RegulatoryScope {
        jurisdiction: Jurisdiction::By,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![],
        effective_from: Some(d_hi),
        effective_until: Some(d_lo),
    };
    let bad_reg_json = serde_json::to_string(&bad_reg).expect("json");
    assert!(serde_json::from_str::<RegulatoryScope>(&bad_reg_json).is_err());

    let bad_part = PartialRegulatoryScope {
        effective_from: Some(d_hi),
        effective_until: Some(d_lo),
        ..PartialRegulatoryScope::default()
    };
    let bad_part_json = serde_json::to_string(&bad_part).expect("json");
    assert!(serde_json::from_str::<PartialRegulatoryScope>(&bad_part_json).is_err());

    let bad_meta = DocumentMeta {
        doc_id: "bad\nid".to_owned(),
        code: "СН 1".to_owned(),
        title_ru: "Документ".to_owned(),
        references: vec![],
    };
    let bad_meta_json = serde_json::to_string(&bad_meta).expect("json");
    assert!(serde_json::from_str::<DocumentMeta>(&bad_meta_json).is_err());

    let bad_doc = DocumentScope {
        regulatory: bad_reg.clone(),
        facility_scope: None,
        subject_scope: None,
    };
    let bad_doc_json = serde_json::to_string(&bad_doc).expect("json");
    assert!(serde_json::from_str::<DocumentScope>(&bad_doc_json).is_err());

    let oversized_scope = OntologyScope {
        include_classes: (0..=MAX_SCOPE_ITEMS)
            .map(|i| ClassId(u32::try_from(i + 1).expect("u32")))
            .collect(),
        ..OntologyScope::default()
    };
    let bad_chapter = ChapterScope {
        regulatory: PartialRegulatoryScope::default(),
        facility_scope: None,
        subject_scope: Some(oversized_scope.clone()),
    };
    let bad_chapter_json = serde_json::to_string(&bad_chapter).expect("json");
    assert!(serde_json::from_str::<ChapterScope>(&bad_chapter_json).is_err());

    let bad_clause = ClauseScope {
        regulatory: bad_part,
        facility_scope: None,
        subject_scope: None,
    };
    let bad_clause_json = serde_json::to_string(&bad_clause).expect("json");
    assert!(serde_json::from_str::<ClauseScope>(&bad_clause_json).is_err());

    let bad_override = RuleScopeOverride {
        regulatory: PartialRegulatoryScope::default(),
        facility_scope: Some(oversized_scope),
        subject_scope: None,
    };
    let bad_ov_json = serde_json::to_string(&bad_override).expect("json");
    assert!(serde_json::from_str::<RuleScopeOverride>(&bad_ov_json).is_err());

    let valid_reg = RegulatoryScope {
        jurisdiction: Jurisdiction::By,
        mandatory_level: MandatoryLevel::Mandatory,
        lifecycle_scope: vec![],
        effective_from: Some(d_lo),
        effective_until: Some(d_hi),
    };
    let bad_merged = MergedScope {
        regulatory: valid_reg,
        facility_scope: None,
        subject_scope: OntologyScope::default(),
    };
    let bad_merged_json = serde_json::to_string(&bad_merged).expect("json");
    assert!(serde_json::from_str::<MergedScope>(&bad_merged_json).is_err());

    let bad_pred_range = SelectorPredicate::PropRange {
        prop: PropId(1),
        min: LiteralValue::Int(10),
        max: LiteralValue::Int(5),
        inclusive_min: true,
        inclusive_max: true,
    };
    let bad_pr_json = serde_json::to_string(&bad_pred_range).expect("json");
    assert!(serde_json::from_str::<SelectorPredicate>(&bad_pr_json).is_err());

    let bad_pred_bits = SelectorPredicate::PropEq {
        prop: PropId(1),
        value: LiteralValue::Quantity {
            value: huge_rational(),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Meter,
        },
    };
    let bad_bits_json = serde_json::to_string(&bad_pred_bits).expect("json");
    assert!(serde_json::from_str::<SelectorPredicate>(&bad_bits_json).is_err());

    let bad_alt = AlternativeCompliance {
        branches: vec![Expr::Literal(LiteralValue::Bool(true)); MAX_ALTERNATIVE_BRANCHES + 1],
        allowed_substantiations: vec![],
    };
    let bad_alt_json = serde_json::to_string(&bad_alt).expect("json");
    assert!(serde_json::from_str::<AlternativeCompliance>(&bad_alt_json).is_err());

    let bad_body = RuleBody::ManualCheck {
        instruction_ru: "Проверить\r\nакт".to_owned(),
        required_evidence: vec![],
    };
    let bad_body_json = serde_json::to_string(&bad_body).expect("json");
    assert!(serde_json::from_str::<RuleBody>(&bad_body_json).is_err());

    let oversized_json = vec![b' '; MAX_SOURCE_BYTES + 1];
    assert!(matches!(
        RuleSelector::from_json_slice_bounded(&oversized_json),
        Err(IrValidationError::SourceTooLarge { .. })
    ));
    assert!(matches!(
        RuleIr::from_json_slice_bounded(&oversized_json),
        Err(IrValidationError::SourceTooLarge { .. })
    ));
}

#[test]
fn validate_ir_checks_ident_before_duplicate_id_and_mixed_prop_range() {
    let mut pkg = sample_package();
    pkg.rules[0].id = "bad\r\nrule".to_owned();
    pkg.rules.push(pkg.rules[0].clone());
    assert!(matches!(
        pkg.validate_ir(),
        Err(IrValidationError::InvalidIdentifier { kind: "rule.id" })
    ));

    let mut pkg_tbl = sample_package();
    let bad_tbl = SmartTable {
        id: "bad\ntable".to_owned(),
        source_span: "Т".to_owned(),
        axes: vec![TableAxis {
            name: "a".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: normacore_dsl::AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![normacore_dsl::AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(1)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    pkg_tbl.tables = vec![bad_tbl.clone(), bad_tbl];
    assert!(matches!(
        pkg_tbl.validate_ir(),
        Err(IrValidationError::InvalidIdentifier { kind: "table.id" })
    ));

    // Смешанные совместимые границы в `SelectorPredicate::PropRange`.
    let mixed_ok = SelectorPredicate::PropRange {
        prop: PropId(1),
        min: LiteralValue::Int(0),
        max: LiteralValue::Rational(ExactRational::new(5, 2).expect("5/2")),
        inclusive_min: true,
        inclusive_max: true,
    };
    assert!(mixed_ok.validate().is_ok());

    let pct_ok = SelectorPredicate::PropRange {
        prop: PropId(1),
        min: LiteralValue::Quantity {
            value: ExactRational::from_i64(50),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Percent,
        },
        max: LiteralValue::Int(1),
        inclusive_min: true,
        inclusive_max: true,
    };
    assert!(pct_ok.validate().is_ok());

    let pct_bad = SelectorPredicate::PropRange {
        prop: PropId(1),
        min: LiteralValue::Quantity {
            value: ExactRational::from_i64(150),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Percent,
        },
        max: LiteralValue::Int(1),
        inclusive_min: true,
        inclusive_max: true,
    };
    assert!(matches!(
        pct_bad.validate(),
        Err(IrValidationError::InvalidRangeBounds)
    ));

    let qty_mismatch = SelectorPredicate::PropRange {
        prop: PropId(1),
        min: LiteralValue::Quantity {
            value: ExactRational::from_i64(5),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Meter,
        },
        max: LiteralValue::Int(10),
        inclusive_min: true,
        inclusive_max: true,
    };
    assert!(matches!(
        qty_mismatch.validate(),
        Err(IrValidationError::InvalidScope(_))
    ));

    let bits_range = SelectorPredicate::PropRange {
        prop: PropId(1),
        min: LiteralValue::Int(0),
        max: LiteralValue::Quantity {
            value: huge_rational(),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Ratio,
        },
        inclusive_min: true,
        inclusive_max: true,
    };
    assert!(bits_range.validate().is_err());
}

#[test]
fn rule_ir_is_pushdown_safe_enforces_context_and_no_err_nodes() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
    let area = graph.standard_props().expect("std").area;
    let flag = graph
        .add_property(
            "is_load_bearing_flag",
            "Признак",
            PropertyType::ScalarBool,
            None,
            normacore_core::JurisdictionProfile::Global,
            Some(wall),
        )
        .expect("flag");

    let mut rule = sample_package().rules.remove(0);
    rule.selector.subject_scope = OntologyScope::for_class(wall);

    // `context: None` с непустыми предикатами -> небезопасно; без предикатов -> безопасно.
    rule.context = None;
    rule.selector.context_predicates = vec![SelectorPredicate::PropBool {
        prop: flag,
        expected: true,
    }];
    assert!(!rule.is_pushdown_safe(&graph, &[]));
    rule.selector.context_predicates.clear();
    assert!(rule.is_pushdown_safe(&graph, &[]));

    // Чистая конъюнкция с честно извлечёнными предикатами -> безопасно.
    let pure_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Ge,
            left: Box::new(Expr::SelfProp(area)),
            right: Box::new(Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(20),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            })),
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&pure_ctx);
    rule.context = Some(pure_ctx);
    assert!(rule.is_pushdown_safe(&graph, &[]));

    // Предикат, придуманный из JSON (отсутствует в `context`) -> небезопасно.
    rule.selector
        .context_predicates
        .push(SelectorPredicate::PropBool {
            prop: flag,
            expected: false,
        });
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    // `context` с `Div` -> может вернуть `Err` в `K_3 + Err`, pushdown запрещён.
    let div_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Gt,
            left: Box::new(Expr::Binary {
                op: BinaryOp::Div,
                left: Box::new(Expr::SelfProp(area)),
                right: Box::new(Expr::SelfProp(area)),
            }),
            right: Box::new(Expr::Literal(LiteralValue::Int(0))),
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&div_ctx);
    rule.context = Some(div_ctx);
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    // `context` с `SpatialCall` или `Unary::Neg` -> pushdown запрещён.
    let spatial_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::SpatialCall {
            predicate: SpatialPredicateKind::Intersects,
            locality: SpatialLocality::SameStorey,
            target_scope: None,
            params: vec![],
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&spatial_ctx);
    rule.context = Some(spatial_ctx);
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    let neg_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Lt,
            left: Box::new(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(Expr::SelfProp(area)),
            }),
            right: Box::new(Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(0),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            })),
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&neg_ctx);
    rule.context = Some(neg_ctx);
    assert!(!rule.is_pushdown_safe(&graph, &[]));
}

#[test]
fn rule_ir_pushdown_checks_exclude_when_derived_and_huge_literals() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
    let area = graph.standard_props().expect("std").area;
    let flag = graph
        .add_property(
            "pd_flag",
            "Флаг",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(wall),
        )
        .expect("flag");
    let extra = graph
        .add_property(
            "pd_extra",
            "Доп. флаг",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(wall),
        )
        .expect("extra");
    let der_in_graph = PropId(91_001);
    graph.add_property_unchecked(PropertyDefinition {
        id: der_in_graph,
        code: "pd_der_graph".to_owned(),
        label_ru: "Производный флаг".to_owned(),
        value_type: PropertyType::ScalarBool,
        measurement_method: None,
        jurisdiction_profile: JurisdictionProfile::Global,
        owner_class: Some(wall),
        is_derived: true,
        external_uris: vec![],
        deprecated: false,
    });
    let der_extra = vec![DerivedPropertyDef {
        prop_id: extra,
        owner_scope: OntologyScope::for_class(wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Bool(true)),
        source_span: "test".to_owned(),
    }];
    let der_set: HashSet<PropId> = [extra].into_iter().collect();
    let empty_set: HashSet<PropId> = HashSet::new();

    let mut rule = sample_package().rules.remove(0);
    rule.selector.subject_scope = OntologyScope::for_class(wall);
    let clean_ctx = Expr::SelfProp(flag);
    rule.selector.context_predicates = extract_selector_predicates(&clean_ctx);
    rule.context = Some(clean_ctx);
    assert!(rule.is_pushdown_safe(&graph, &[]));
    assert!(rule.is_pushdown_safe_with_set(&graph, &empty_set));

    // 1. Чистый `context`, но `exclude_when` содержит `Div`, `SpatialCall` или `SelfProp(derived)`.
    rule.exclude_when = Some(Expr::Binary {
        op: BinaryOp::Gt,
        left: Box::new(Expr::Binary {
            op: BinaryOp::Div,
            left: Box::new(Expr::SelfProp(area)),
            right: Box::new(Expr::SelfProp(area)),
        }),
        right: Box::new(Expr::Literal(LiteralValue::Int(0))),
    });
    assert!(!rule.is_pushdown_safe(&graph, &[]));
    assert!(!rule.is_pushdown_safe_with_set(&graph, &empty_set));

    rule.exclude_when = Some(Expr::SpatialCall {
        predicate: SpatialPredicateKind::Intersects,
        locality: SpatialLocality::SameStorey,
        target_scope: None,
        params: vec![],
    });
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    rule.exclude_when = Some(Expr::SelfProp(extra));
    assert!(rule.is_pushdown_safe(&graph, &[]));
    assert!(!rule.is_pushdown_safe(&graph, &der_extra));
    assert!(!rule.is_pushdown_safe_with_set(&graph, &der_set));

    rule.exclude_when = Some(Expr::SelfProp(der_in_graph));
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    // 2. `context` содержит `SelfProp(derived)` вне `context_predicates` (внутри `Or`).
    rule.exclude_when = None;
    let ctx_with_extra = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Or,
            left: Box::new(Expr::SelfProp(extra)),
            right: Box::new(Expr::SelfProp(flag)),
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&ctx_with_extra);
    rule.context = Some(ctx_with_extra);
    assert!(rule.is_pushdown_safe(&graph, &[]));
    assert!(!rule.is_pushdown_safe(&graph, &der_extra));
    assert!(!rule.is_pushdown_safe_with_set(&graph, &der_set));

    let ctx_with_graph_der = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Or,
            left: Box::new(Expr::SelfProp(der_in_graph)),
            right: Box::new(Expr::SelfProp(flag)),
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&ctx_with_graph_der);
    rule.context = Some(ctx_with_graph_der);
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    // 3. `context` содержит `Literal` или `InSet` с >16384-битным числом.
    let huge_lit_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Eq,
            left: Box::new(Expr::SelfProp(area)),
            right: Box::new(Expr::Literal(LiteralValue::Rational(huge_rational()))),
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&huge_lit_ctx);
    rule.context = Some(huge_lit_ctx);
    assert!(!rule.is_pushdown_safe(&graph, &[]));

    let huge_inset_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::InSet {
            expr: Box::new(Expr::SelfProp(area)),
            values: vec![LiteralValue::Rational(huge_rational())],
        }),
    };
    rule.selector.context_predicates = extract_selector_predicates(&huge_inset_ctx);
    rule.context = Some(huge_inset_ctx);
    assert!(!rule.is_pushdown_safe(&graph, &[]));
}

#[test]
fn literal_and_round_validate_reject_huge_rationals() {
    assert!(matches!(
        LiteralValue::Rational(huge_rational()).validate(),
        Err(IrValidationError::InvalidScope(_))
    ));
    let huge_qty = LiteralValue::Quantity {
        value: huge_rational(),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Meter,
    };
    assert!(matches!(
        huge_qty.validate(),
        Err(IrValidationError::InvalidScope(_))
    ));
    let huge_round = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Int(1))),
        step: huge_rational(),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    assert!(matches!(
        huge_round.validate(),
        Err(IrValidationError::InvalidScope(_))
    ));
}

/// Строит сбалансированное дерево конъюнкций `BinaryOp::And` (глубина `<= 8`, валидное `Expr`).
fn fold_and_balanced(xs: &[Expr]) -> Expr {
    if xs.len() == 1 {
        xs[0].clone()
    } else {
        let mid = xs.len() / 2;
        Expr::Binary {
            op: BinaryOp::And,
            left: Box::new(fold_and_balanced(&xs[..mid])),
            right: Box::new(fold_and_balanced(&xs[mid..])),
        }
    }
}

/// Строит точное `2^16383` (ровно `16_384` бита — на границе `MAX_MODIFIER_RATIONAL_BITS`).
#[allow(clippy::expect_used)]
fn exact_16384_bit_rational() -> ExactRational {
    let mut r = ExactRational::from_i64(2);
    for _ in 0..14 {
        r = r.checked_mul_exact(&r);
    }
    r.checked_div(&ExactRational::from_i64(2)).expect("/ 2")
}

#[test]
fn rule_ir_pushdown_rejects_budget_non_bool_exclude_type_mismatch_and_canon_bits() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
    let std_p = graph.standard_props().expect("std");
    let flag = graph
        .add_property(
            "pd_r_flag",
            "Флаг",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(wall),
        )
        .expect("flag");
    let mass = graph
        .add_property(
            "pd_r_mass",
            "Масса",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Mass,
                canonical_unit: UnitOfMeasure::Kilogram,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall),
        )
        .expect("mass");

    let mut base_rule = sample_package().rules.remove(0);
    base_rule.selector.subject_scope = OntologyScope::for_class(wall);

    // (а) Валидное правило с 65 `InSet` по 1 024 элемента (> `MAX_EVAL_STEPS = 65_536`).
    let vals: Vec<LiteralValue> = (0..i64::try_from(MAX_IN_SET_ITEMS).expect("i64"))
        .map(LiteralValue::Int)
        .collect();
    let mut leaves: Vec<Expr> = (0..65)
        .map(|_| Expr::InSet {
            expr: Box::new(Expr::SelfProp(std_p.floor_index)),
            values: vals.clone(),
        })
        .collect();
    leaves.insert(0, Expr::SelfProp(flag));
    let heavy_ctx = fold_and_balanced(&leaves);
    assert!(heavy_ctx.validate().is_ok());
    let mut heavy_rule = base_rule.clone();
    heavy_rule.selector.context_predicates = vec![SelectorPredicate::PropBool {
        prop: flag,
        expected: true,
    }];
    heavy_rule.context = Some(heavy_ctx);
    assert!(heavy_rule.validate().is_ok());
    assert!(!heavy_rule.is_pushdown_safe(&graph, &[]));

    // Контроль: 1 `InSet` по 1 024 элемента укладывается в бюджет и проходит `is_pushdown_safe`.
    let light_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::InSet {
            expr: Box::new(Expr::SelfProp(std_p.floor_index)),
            values: vals,
        }),
    };
    let mut light_rule = base_rule.clone();
    light_rule.selector.context_predicates = extract_selector_predicates(&light_ctx);
    light_rule.context = Some(light_ctx);
    assert!(light_rule.is_pushdown_safe(&graph, &[]));

    // (б) Небулев `exclude_when: Some(Literal(Int(42)))` -> `is_pushdown_safe == false`.
    let mut non_bool_exc = base_rule.clone();
    non_bool_exc.selector.context_predicates = vec![SelectorPredicate::PropBool {
        prop: flag,
        expected: true,
    }];
    non_bool_exc.context = Some(Expr::SelfProp(flag));
    non_bool_exc.exclude_when = Some(Expr::Literal(LiteralValue::Int(42)));
    assert!(non_bool_exc.validate().is_ok());
    assert!(!non_bool_exc.is_pushdown_safe(&graph, &[]));

    // (в) Типонесовместимый `context` (`Length < Mass`) -> `is_pushdown_safe == false`.
    let bad_ty_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Lt,
            left: Box::new(Expr::SelfProp(std_p.length)),
            right: Box::new(Expr::SelfProp(mass)),
        }),
    };
    let mut bad_ty_rule = base_rule.clone();
    bad_ty_rule.selector.context_predicates = extract_selector_predicates(&bad_ty_ctx);
    bad_ty_rule.context = Some(bad_ty_ctx);
    assert!(bad_ty_rule.validate().is_ok());
    assert!(!bad_ty_rule.is_pushdown_safe(&graph, &[]));

    // (г) `Quantity` с 16 384 битами в `Kilometer` (в `Meter` > 16 384 бит).
    let edge_val = exact_16384_bit_rational();
    let ok_meter = LiteralValue::Quantity {
        value: edge_val.clone(),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Meter,
    };
    assert!(ok_meter.validate().is_ok());
    let bad_km = LiteralValue::Quantity {
        value: edge_val,
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Kilometer,
    };
    assert!(matches!(
        bad_km.validate(),
        Err(IrValidationError::InvalidScope(_))
    ));
    let km_ctx = Expr::Binary {
        op: BinaryOp::And,
        left: Box::new(Expr::SelfProp(flag)),
        right: Box::new(Expr::Binary {
            op: BinaryOp::Lt,
            left: Box::new(Expr::SelfProp(std_p.length)),
            right: Box::new(Expr::Literal(bad_km)),
        }),
    };
    let mut km_rule = base_rule;
    km_rule.selector.context_predicates = vec![SelectorPredicate::PropBool {
        prop: flag,
        expected: true,
    }];
    km_rule.context = Some(km_ctx);
    assert!(!km_rule.is_pushdown_safe(&graph, &[]));
}

#[test]
fn fail_closed_deserialize_literal_value_and_rule_header_without_raw_schema() {
    // `LiteralValue`: несовместимые единицы, строка > 512 байт, строка с CRLF, пустой `Enum`.
    let bad_lits = [
        LiteralValue::Quantity {
            value: ExactRational::from_i64(5),
            quantity: PhysicalQuantity::Length,
            unit: UnitOfMeasure::Kilogram,
        },
        LiteralValue::String("x".repeat(MAX_TEXT_FIELD_LEN + 1)),
        LiteralValue::String("строка\r\nинъекция".to_owned()),
        LiteralValue::Enum(String::new()),
    ];
    for lit in bad_lits {
        let json = serde_json::to_string(&lit).expect("json");
        assert!(
            serde_json::from_str::<LiteralValue>(&json).is_err(),
            "ожидался отказ Fail-Closed Deserialize для {lit:?}"
        );
    }
    let ok_lit = LiteralValue::Quantity {
        value: ExactRational::from_i64(12),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Meter,
    };
    let ok_lit_json = serde_json::to_string(&ok_lit).expect("json");
    assert_eq!(
        serde_json::from_str::<LiteralValue>(&ok_lit_json).expect("decode"),
        ok_lit
    );

    // `RuleHeader`: пустой `id`, `source_span` с `\n`.
    let bad_headers = [
        RuleHeader {
            id: String::new(),
            source_span: "СН 1.0 п. 1".to_owned(),
            modality: DeonticModality::Must,
            profile: DecidabilityProfile::DecidableLinear,
        },
        RuleHeader {
            id: "r_ok".to_owned(),
            source_span: "СН 1.0\nп. 1".to_owned(),
            modality: DeonticModality::Must,
            profile: DecidabilityProfile::DecidableLinear,
        },
    ];
    for hdr in bad_headers {
        assert!(hdr.validate().is_err());
        let json = serde_json::to_string(&hdr).expect("json");
        assert!(serde_json::from_str::<RuleHeader>(&json).is_err());
    }
    let ok_hdr = RuleHeader {
        id: "r_ok".to_owned(),
        source_span: "СН 1.0 п. 1".to_owned(),
        modality: DeonticModality::Must,
        profile: DecidabilityProfile::DecidableTable,
    };
    let ok_hdr_json = serde_json::to_string(&ok_hdr).expect("json");
    assert_eq!(
        serde_json::from_str::<RuleHeader>(&ok_hdr_json).expect("decode"),
        ok_hdr
    );

    // В `JsonSchema` для `RulePackageIr`, `RuleHeader` и `LiteralValue` нет `Raw`.
    for schema in [
        serde_json::to_string(&schemars::schema_for!(RulePackageIr)).expect("pkg schema"),
        serde_json::to_string(&schemars::schema_for!(RuleHeader)).expect("hdr schema"),
        serde_json::to_string(&schemars::schema_for!(LiteralValue)).expect("lit schema"),
    ] {
        assert!(!schema.contains("Raw"));
    }
}

#[test]
fn decidability_profile_ord_and_prop_cmp_and_temperature_sum_aggregate() {
    use DecidabilityProfile as Dp;
    let ordered = [
        Dp::DecidableLinear,
        Dp::DecidableTable,
        Dp::AggregateBounded,
        Dp::NonlinearBestEffort,
        Dp::SpatialOracle,
    ];
    assert!(Dp::DecidableLinear < Dp::DecidableTable);
    for w in ordered.windows(2) {
        assert!(w[0] < w[1]);
    }
    for a in ordered {
        for b in ordered {
            assert_eq!(a.join(b), a.max(b));
        }
    }

    // `SelectorPredicate::PropCmp` отклоняет неупорядоченные литералы (`Bool`/`String`/`Enum`).
    for bad_val in [
        LiteralValue::Bool(true),
        LiteralValue::String("abc".to_owned()),
        LiteralValue::Enum("I".to_owned()),
    ] {
        let pred = SelectorPredicate::PropCmp {
            prop: PropId(1),
            op: SelectorCmpOp::Lt,
            value: bad_val,
        };
        assert!(matches!(
            pred.validate(),
            Err(IrValidationError::InvalidScope(_))
        ));
        let json = serde_json::to_string(&pred).expect("json");
        assert!(serde_json::from_str::<SelectorPredicate>(&json).is_err());
    }

    // `Expr::Aggregate { op: Sum, result_unit: Some(Celsius | Kelvin | Fahrenheit) }` отклоняется.
    for temp_u in [
        UnitOfMeasure::Celsius,
        UnitOfMeasure::Kelvin,
        UnitOfMeasure::Fahrenheit,
    ] {
        let agg = Expr::Aggregate {
            op: AggregateOp::Sum,
            var: "x".to_owned(),
            target_scope: OntologyScope::for_class(ClassId(1)),
            via_relation: None,
            agg_scope: AggregationScope::PerSpace,
            group_by: None,
            filter: None,
            body: Some(Box::new(Expr::Literal(LiteralValue::Int(1)))),
            result_unit: Some(temp_u),
        };
        assert!(matches!(
            agg.validate(),
            Err(IrValidationError::InvalidExpr(_))
        ));
        let json = serde_json::to_string(&agg).expect("json");
        assert!(serde_json::from_str::<Expr>(&json).is_err());
    }
    // Линейный `CelsiusDelta` (`TemperatureDelta`) допустим в `Sum`.
    let ok_delta = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "x".to_owned(),
        target_scope: OntologyScope::for_class(ClassId(1)),
        via_relation: None,
        agg_scope: AggregationScope::PerSpace,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Int(1)))),
        result_unit: Some(UnitOfMeasure::CelsiusDelta),
    };
    assert!(ok_delta.validate().is_ok());
    let delta_json = serde_json::to_string(&ok_delta).expect("json");
    assert_eq!(
        serde_json::from_str::<Expr>(&delta_json).expect("decode"),
        ok_delta
    );
}

#[test]
fn derived_cycle_display_truncation_and_stratify_tarjan_scc_chain_and_overflow() {
    // Усечение `ScopeError::DerivedCycle` до 16 `PropId` в `Display`.
    let long_cycle: Vec<PropId> = (1..=20).map(PropId).collect();
    let msg = ScopeError::DerivedCycle(long_cycle).to_string();
    assert!(msg.contains("PropId(16)"));
    assert!(!msg.contains("PropId(17)"));
    assert!(msg.contains("... (+4)"));
    let short_msg = ScopeError::DerivedCycle(vec![PropId(1), PropId(2)]).to_string();
    assert!(short_msg.contains("PropId(2)"));
    assert!(!short_msg.contains("..."));

    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).expect("Wall");
    let base_prop = graph.standard_props().expect("std").floor_index;
    let mk_der_prop = |g: &mut OntologyGraph, id: u32, code: &str| {
        let pid = PropId(id);
        g.add_property_unchecked(PropertyDefinition {
            id: pid,
            code: code.to_owned(),
            label_ru: code.to_owned(),
            value_type: PropertyType::ScalarInt,
            measurement_method: None,
            jurisdiction_profile: JurisdictionProfile::Global,
            owner_class: Some(wall),
            is_derived: true,
            external_uris: vec![],
            deprecated: false,
        });
        pid
    };
    let d_leaf = mk_der_prop(&mut graph, 92_001, "tarjan_leaf");
    let d_root = mk_der_prop(&mut graph, 92_002, "tarjan_root");
    let d_many = mk_der_prop(&mut graph, 92_003, "tarjan_many");

    let mk_tbl = |id: String, entries: Vec<TableEntry>| SmartTable {
        id,
        source_span: "Т".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::IntRange { min: 0, max: 1_000 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries,
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };

    // Цепочка из 100 таблиц `T_0 -> T_1 -> ... -> T_99`, где `T_99` читает `d_leaf`.
    let tables: Vec<SmartTable> = (0..100)
        .map(|i| {
            let expr = if i < 99 {
                Expr::TableLookup {
                    table_id: format!("T_{}", i + 1),
                    args: vec![Expr::Literal(LiteralValue::Int(0))],
                }
            } else {
                Expr::SelfProp(d_leaf)
            };
            mk_tbl(
                format!("T_{i}"),
                vec![TableEntry {
                    keys: vec![AxisKey::Exact(LiteralValue::Int(0))],
                    cell: CellValue::Formula(expr),
                }],
            )
        })
        .collect();

    let defs = vec![
        DerivedPropertyDef {
            prop_id: d_root,
            owner_scope: OntologyScope::for_class(wall),
            layer: 1,
            depends_on: vec![],
            expr: Expr::TableLookup {
                table_id: "T_0".to_owned(),
                args: vec![Expr::Literal(LiteralValue::Int(0))],
            },
            source_span: "цепочка".to_owned(),
        },
        DerivedPropertyDef {
            prop_id: d_leaf,
            owner_scope: OntologyScope::for_class(wall),
            layer: 1,
            depends_on: vec![],
            expr: Expr::SelfProp(base_prop),
            source_span: "лист".to_owned(),
        },
    ];
    let out = stratify_derived(&defs, &tables, &graph).expect("цепочка 100 таблиц");
    assert_eq!(out[0].prop_id, d_leaf);
    assert_eq!(out[0].layer, 1);
    assert_eq!(out[1].prop_id, d_root);
    assert_eq!(out[1].layer, 2);
    assert_eq!(out[1].depends_on, vec![d_leaf]);

    // Таблица с `MAX_META_LIST_ITEMS + 1` (= 257) уникальными `PropId` -> `TooManyDependencies`.
    let over_entries: Vec<TableEntry> = (0..=MAX_META_LIST_ITEMS)
        .map(|i| TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(
                i64::try_from(i).expect("i64"),
            ))],
            cell: CellValue::Formula(Expr::SelfProp(PropId(
                60_000 + u32::try_from(i).expect("u32"),
            ))),
        })
        .collect();
    let over_tbl = mk_tbl("T_over".to_owned(), over_entries);
    let over_def = DerivedPropertyDef {
        prop_id: d_many,
        owner_scope: OntologyScope::for_class(wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::TableLookup {
            table_id: "T_over".to_owned(),
            args: vec![Expr::Literal(LiteralValue::Int(0))],
        },
        source_span: "переполнение".to_owned(),
    };
    assert_eq!(
        stratify_derived(&[over_def], &[over_tbl], &graph),
        Err(ScopeError::TooManyDependencies {
            prop_id: d_many,
            actual: MAX_META_LIST_ITEMS + 1,
            max: MAX_META_LIST_ITEMS,
        })
    );

    // `result_unit: Some(...)` запрещён для агрегатов, отличных от `Sum`, и > `MAX_SELECTOR_PREDICATES` отвергается.
    let bad_min_unit = Expr::Aggregate {
        op: AggregateOp::Min,
        var: "e".to_owned(),
        target_scope: OntologyScope::for_class(wall),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::SelfProp(d_leaf))),
        result_unit: Some(UnitOfMeasure::Meter),
    };
    assert!(matches!(
        bad_min_unit.validate(),
        Err(IrValidationError::InvalidExpr(_))
    ));

    let too_many_sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(wall),
        regulatory_scope: RegulatoryScope {
            jurisdiction: Jurisdiction::By,
            mandatory_level: MandatoryLevel::Mandatory,
            lifecycle_scope: vec![],
            effective_from: None,
            effective_until: None,
        },
        context_predicates: vec![
            SelectorPredicate::PropBool {
                prop: d_leaf,
                expected: true,
            };
            normacore_dsl::MAX_SELECTOR_PREDICATES + 1
        ],
    };
    assert!(!too_many_sel.is_pushdown_safe(&graph, &[]));
}
