//! Тесты структурной валидации `Core IR`, `DoS`-лимитов, `RegulatoryScope`, `RuleSelector`
//! и алгебры `K_3 + Err` (включая `proptest`).

use normacore_core::{
    ClassId, DeonticModality, ExactRational, Jurisdiction, LifecycleScope, NormDate, OntologyGraph,
    OntologyScope, PhysicalQuantity, PropId, PropertyType, RoundMode, UnitOfMeasure,
};
use normacore_dsl::{
    AlternativeCompliance, AxisKey, AxisMatchMode, BinaryOp, BonusDirection,
    CORE_IR_SCHEMA_VERSION, CellValue, ClauseVerifiability, DecidabilityProfile,
    DerivedPropertyDef, DocumentMeta, DocumentScope, EvalError, EvalVal, Expr, InterpolationMode,
    IrValidationError, LiteralValue, MAX_DERIVED_LAYERS, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_TABLE_AXES, MandatoryLevel, ModifierOp, ModifierPolicy,
    ProjectContextField, RegulatoryScope, RuleBody, RuleIr, RulePackageIr, RuleSelector,
    RuntimeValue, SelectorCmpOp, SelectorPredicate, SimplicialDiagonal, SiteContextField,
    SmartTable, SpatialPredicateKind, TableAxis, TableDomain, TableEntry, TableModifier, UnaryOp,
    eval_and, eval_implies, eval_not, eval_or,
};
use proptest::prelude::*;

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

/// Создаёт минимальную валидную таблицу `SmartTable` для негативных тестов валидации.
fn sample_table() -> SmartTable {
    SmartTable {
        id: "t1".to_owned(),
        source_span: "Табл. 1".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 10 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(100)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    }
}

#[test]
fn expr_deserialization_rejects_excessive_depth_and_nodes() {
    // Глубина 65 (> MAX_EXPR_DEPTH = 64) отклоняется линейно при десериализации.
    let mut deep = Expr::Literal(LiteralValue::Bool(true));
    for _ in 0..MAX_EXPR_DEPTH {
        deep = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(deep),
        };
    }
    assert!(matches!(
        deep.validate(),
        Err(IrValidationError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    ));
    let raw_json = serde_json::to_string(&deep).expect("сериализация");
    assert!(serde_json::from_str::<Expr>(&raw_json).is_err());

    // Дерево глубины 12, но с > 4096 узлами отклоняется по MAX_EXPR_NODES.
    let mut wide = Expr::Literal(LiteralValue::Int(1));
    for _ in 0..12 {
        wide = Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(wide.clone()),
            right: Box::new(wide),
        };
    }
    assert!(matches!(
        wide.validate(),
        Err(IrValidationError::ExprNodesExceeded {
            max: MAX_EXPR_NODES
        })
    ));
    let wide_json = serde_json::to_string(&wide).expect("сериализация");
    assert!(serde_json::from_str::<Expr>(&wide_json).is_err());
}

#[test]
fn expr_validates_round_step_in_set_and_literal_units() {
    let bad_round = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Int(5))),
        step: ExactRational::zero(),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    assert!(matches!(
        bad_round.validate(),
        Err(IrValidationError::NonPositiveRoundStep)
    ));
    let bad_round_json = serde_json::to_string(&bad_round).expect("json");
    assert!(serde_json::from_str::<Expr>(&bad_round_json).is_err());

    let bad_lit = Expr::Literal(LiteralValue::Quantity {
        value: ExactRational::from_i64(1),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Second,
    });
    assert!(matches!(
        bad_lit.validate(),
        Err(IrValidationError::IncompatibleLiteralUnit { .. })
    ));

    let too_many_set = Expr::InSet {
        expr: Box::new(Expr::SelfProp(PropId(1))),
        values: vec![LiteralValue::Int(0); MAX_IN_SET_ITEMS + 1],
    };
    assert!(matches!(
        too_many_set.validate(),
        Err(IrValidationError::CollectionLimitExceeded { kind: "in_set", .. })
    ));
}

#[test]
fn smart_table_validation_catches_all_structural_errors() {
    assert!(sample_table().validate().is_ok());

    let mut no_axes = sample_table();
    no_axes.axes.clear();
    assert!(matches!(
        no_axes.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut too_many_axes = sample_table();
    too_many_axes.axes = vec![too_many_axes.axes[0].clone(); MAX_TABLE_AXES + 1];
    assert!(matches!(
        too_many_axes.validate(),
        Err(IrValidationError::CollectionLimitExceeded {
            kind: "table_axes",
            ..
        })
    ));

    let mut bad_interp = sample_table();
    bad_interp.interpolation = InterpolationMode::Interpolate2DSimplicial {
        axis_x: 0,
        axis_y: 0,
        diagonal: SimplicialDiagonal::Main,
    };
    assert!(matches!(
        bad_interp.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut bad_scale = sample_table();
    bad_scale.modifiers.push(TableModifier {
        id: "m1".to_owned(),
        source_note: "прим. 1".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Scale(ExactRational::from_i64(-2)),
    });
    assert!(matches!(
        bad_scale.validate(),
        Err(IrValidationError::NonPositiveModifierScale)
    ));

    let mut empty_clamp = sample_table();
    empty_clamp.modifiers.push(TableModifier {
        id: "m2".to_owned(),
        source_note: "прим. 2".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Clamp {
            min: None,
            max: None,
        },
    });
    assert!(matches!(
        empty_clamp.validate(),
        Err(IrValidationError::EmptyClampBounds)
    ));

    let mut inv_clamp = sample_table();
    inv_clamp.modifiers.push(TableModifier {
        id: "m3".to_owned(),
        source_note: "прим. 3".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Clamp {
            min: Some(ExactRational::from_i64(10)),
            max: Some(ExactRational::from_i64(5)),
        },
    });
    assert!(matches!(
        inv_clamp.validate(),
        Err(IrValidationError::InvalidRangeBounds)
    ));

    // Ошибочный `SmartTable` отклоняется при десериализации `serde_json`.
    let bad_json = serde_json::to_string(&bad_scale).expect("json");
    assert!(serde_json::from_str::<SmartTable>(&bad_json).is_err());
}

#[test]
fn package_validation_checks_version_duplicates_and_roundtrips() {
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
fn regulatory_scope_and_selector_pushdown_safety() {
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

    let graph = OntologyGraph::with_upper_ontology();
    let area_id = graph.standard_props().expect("стандартные свойства").area;
    let mut sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(ClassId(1)),
        regulatory_scope: eaeu,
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
        owner_scope: OntologyScope::for_class(ClassId(1)),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(0)),
        source_span: "test".to_owned(),
    }];
    assert!(
        !sel.is_pushdown_safe(&graph, &derived),
        "производное свойство нельзя пушдаунить до его расчёта"
    );
    sel.context_predicates = vec![SelectorPredicate::PropBool {
        prop: PropId(999_999),
        expected: true,
    }];
    assert!(!sel.is_pushdown_safe(&graph, &[]));
}

#[test]
fn decidability_lattice_and_frozen_field_types() {
    use DecidabilityProfile as Dp;
    assert_eq!(
        Dp::DecidableLinear.join(Dp::DecidableTable),
        Dp::DecidableTable
    );
    assert_eq!(
        Dp::DecidableTable.join(Dp::AggregateBounded),
        Dp::AggregateBounded
    );
    assert_eq!(
        Dp::AggregateBounded.join(Dp::NonlinearBestEffort),
        Dp::NonlinearBestEffort
    );
    assert_eq!(
        Dp::NonlinearBestEffort.join(Dp::SpatialOracle),
        Dp::SpatialOracle
    );
    assert_eq!(
        ProjectContextField::LatitudeDeg.value_type(),
        PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Angle,
            canonical_unit: UnitOfMeasure::Degree,
        }
    );
    assert_eq!(
        SiteContextField::MinNeighborDistanceM.value_type(),
        PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        }
    );
    assert_eq!(
        SpatialPredicateKind::EgressExitDispersal.return_type(),
        PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        }
    );
    assert_eq!(
        SpatialPredicateKind::DoorSwingClearance.return_type(),
        PropertyType::ScalarBool
    );
    // Проверка `RuntimeValue::convert_to_unit` для точного перехода `mm <-> m`.
    let q = RuntimeValue::quantity(ExactRational::from_i64(1200), UnitOfMeasure::Millimeter);
    assert_eq!(
        q.convert_to_unit(UnitOfMeasure::Meter),
        Ok(ExactRational::new(6, 5).expect("1.2 м"))
    );
    let _ = BonusDirection::Maximize;
}

/// Генератор всех состояний `EvalVal<bool>` для `proptest` законов `K_3 + Err`.
fn arb_eval_bool() -> impl Strategy<Value = EvalVal<bool>> {
    prop_oneof![
        Just(EvalVal::Ok(false)),
        Just(EvalVal::Ok(true)),
        Just(EvalVal::Missing),
        Just(EvalVal::Err(EvalError::DivisionByZero)),
        Just(EvalVal::Err(EvalError::IntOverflow)),
    ]
}

proptest! {
    #[test]
    fn prop_k3_err_algebra_laws(a in arb_eval_bool(), b in arb_eval_bool()) {
        // Двойное отрицание сохраняет все 3 уровня (включая конкретный Err).
        prop_assert_eq!(eval_not(eval_not(a.clone())), a.clone());

        // Закон де Моргана: !(a && b) == (!a || !b) и !(a || b) == (!a && !b).
        prop_assert_eq!(
            eval_not(eval_and(a.clone(), b.clone())),
            eval_or(eval_not(a.clone()), eval_not(b.clone()))
        );
        prop_assert_eq!(
            eval_not(eval_or(a.clone(), b.clone())),
            eval_and(eval_not(a.clone()), eval_not(b.clone()))
        );

        // Импликация эквивалентна !a || b.
        prop_assert_eq!(
            eval_implies(a.clone(), b.clone()),
            eval_or(eval_not(a.clone()), b.clone())
        );

        // Строгое доминирование Err и детерминированный приоритет левого Err.
        if let EvalVal::Err(ref e) = a {
            prop_assert_eq!(eval_and(a.clone(), b.clone()), EvalVal::Err(e.clone()));
            prop_assert_eq!(eval_or(a.clone(), b.clone()), EvalVal::Err(e.clone()));
        } else if let EvalVal::Err(ref e) = b {
            prop_assert_eq!(eval_and(a.clone(), b.clone()), EvalVal::Err(e.clone()));
            prop_assert_eq!(eval_or(a.clone(), b.clone()), EvalVal::Err(e.clone()));
        } else {
            // Без Err — чистая коммутативная алгебра Kleene K_3.
            prop_assert_eq!(eval_and(a.clone(), b.clone()), eval_and(b.clone(), a.clone()));
            prop_assert_eq!(eval_or(a.clone(), b.clone()), eval_or(b.clone(), a.clone()));
        }
    }
}

#[test]
fn validation_catches_selector_dos_layer0_orphan_interp_temp_scale_and_roles() {
    let mut pkg = sample_package();

    // 1. `RuleSelector` с несовместимой единицей СИ в `PropEq` отклоняется при десериализации.
    pkg.rules[0]
        .selector
        .context_predicates
        .push(SelectorPredicate::PropEq {
            prop: PropId(1),
            value: LiteralValue::Quantity {
                value: ExactRational::from_i64(5),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Second,
            },
        });
    assert!(matches!(
        pkg.validate_ir(),
        Err(IrValidationError::IncompatibleLiteralUnit { .. })
    ));
    let bad_sel_json = serde_json::to_string(&pkg).expect("json");
    assert!(serde_json::from_str::<RulePackageIr>(&bad_sel_json).is_err());

    // 2. `PropIn` > `MAX_IN_SET_ITEMS` отклоняется.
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

    // 3. `DerivedPropertyDef.layer == 0` отклоняется (слои строго `1..=MAX_DERIVED_LAYERS`).
    let mut pkg_l0 = sample_package();
    pkg_l0.derived_properties.push(DerivedPropertyDef {
        prop_id: PropId(10),
        owner_scope: OntologyScope::for_class(ClassId(1)),
        layer: 0,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "test".to_owned(),
    });
    assert!(matches!(
        pkg_l0.validate_ir(),
        Err(IrValidationError::InvalidDerivedLayer { layer: 0, .. })
    ));

    // 4. `RuleBody::TableCheck.args` > `MAX_TABLE_AXES` отклоняется.
    let mut pkg_tc = sample_package();
    pkg_tc.rules[0].body = normacore_dsl::RuleBody::TableCheck {
        table_id: "t1".to_owned(),
        args: vec![Expr::Literal(LiteralValue::Int(1)); MAX_TABLE_AXES + 1],
        target_expr: Expr::Literal(LiteralValue::Int(1)),
        cmp: normacore_dsl::TableCmpOp::Le,
        alternatives: AlternativeCompliance::default(),
    };
    assert!(matches!(
        pkg_tc.validate_ir(),
        Err(IrValidationError::CollectionLimitExceeded {
            kind: "table_check_args",
            ..
        })
    ));

    // 5. Осиротевшая ось `Interpolate`, `Ontology` с ролями, `Temperature + Scale` и несовместимый `Cell::Range.unit`.
    let mut orphan = sample_table();
    orphan.axes[0].match_mode = AxisMatchMode::Interpolate;
    assert!(matches!(
        orphan.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut ont_roles = sample_table();
    let mut bad_scope = OntologyScope::for_class(ClassId(1));
    bad_scope.required_roles.push(normacore_core::RoleId(1));
    ont_roles.axes[0].domain = TableDomain::Ontology(bad_scope);
    assert!(matches!(
        ont_roles.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut temp_scale = sample_table();
    temp_scale.output_type = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Temperature,
        canonical_unit: UnitOfMeasure::Kelvin,
    };
    temp_scale.output_unit = Some(UnitOfMeasure::Celsius);
    temp_scale.modifiers.push(TableModifier {
        id: "bad_temp_scale".to_owned(),
        source_note: "прим.".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Scale(ExactRational::from_i64(2)),
    });
    assert!(matches!(
        temp_scale.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut bad_range_cell = sample_table();
    bad_range_cell.output_type = PropertyType::Range {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Meter,
    };
    bad_range_cell.entries[0].cell = CellValue::Range {
        min: ExactRational::from_i64(1),
        max: ExactRational::from_i64(2),
        unit: Some(UnitOfMeasure::Second),
    };
    assert!(matches!(
        bad_range_cell.validate(),
        Err(IrValidationError::IncompatibleLiteralUnit { .. })
    ));

    // 6. `from_json_slice_bounded` отклоняет буфер > `MAX_SOURCE_BYTES`.
    let oversized = vec![b' '; normacore_dsl::MAX_SOURCE_BYTES + 1];
    assert!(matches!(
        RulePackageIr::from_json_slice_bounded(&oversized),
        Err(IrValidationError::SourceTooLarge { .. })
    ));

    // 7. Итеративный `Drop` глубокого `Expr` (10 000 уровней) освобождается без stack overflow!
    let mut deep_drop = Expr::Literal(LiteralValue::Bool(true));
    for _ in 0..10_000 {
        deep_drop = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(deep_drop),
        };
    }
    drop(deep_drop);
}

#[test]
fn pushdown_safety_rejects_mismatched_units_and_non_ordered_types() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph
        .root_class_id(normacore_core::UpperRootKind::Wall)
        .expect("Wall");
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
    let area_id = graph.standard_props().expect("std").area;

    let reg = sample_package().document_scope.regulatory;
    // Несовместимая единица `area >= 5 s` -> НЕ безопасно для pushdown (в VM даст Err)!
    let bad_unit_sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(wall),
        regulatory_scope: reg.clone(),
        context_predicates: vec![SelectorPredicate::PropCmp {
            prop: area_id,
            op: SelectorCmpOp::Ge,
            value: LiteralValue::Quantity {
                value: ExactRational::from_i64(5),
                quantity: PhysicalQuantity::Time,
                unit: UnitOfMeasure::Second,
            },
        }],
    };
    assert!(!bad_unit_sel.is_pushdown_safe(&graph, &[]));

    // Порядковое сравнение по `FireRating` -> НЕ безопасно для pushdown!
    let bad_ord_sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(wall),
        regulatory_scope: reg,
        context_predicates: vec![SelectorPredicate::PropCmp {
            prop: fire_prop,
            op: SelectorCmpOp::Ge,
            value: LiteralValue::Int(60),
        }],
    };
    assert!(!bad_ord_sel.is_pushdown_safe(&graph, &[]));
}
