//! Тесты структурной валидации `Expr` и `SmartTable`, `DoS`-лимитов, идентификаторов,
//! санитизации `JSON` и алгебры `K_3 + Err` (включая `proptest`).

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PhysicalQuantity, PropId, PropertyType, RoleId,
    RoundMode, UnitOfMeasure,
};
use normacore_dsl::{
    AggregateOp, AggregationScope, AxisKey, AxisMatchMode, BinaryOp, BonusDirection, CellValue,
    DecidabilityProfile, EvalError, EvalVal, Expr, InterpolationMode, IrValidationError,
    LiteralValue, MAX_EXPR_DEPTH, MAX_EXPR_NODES, MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS,
    MAX_SOURCE_BYTES, MAX_TABLE_AXES, MAX_TEXT_FIELD_LEN, ModifierOp, ModifierPolicy,
    ProjectContextField, RuntimeValue, SimplicialDiagonal, SiteContextField, SmartTable,
    SpatialLocality, SpatialPredicateKind, TableAxis, TableDomain, TableEntry, TableModifier,
    UnaryOp, eval_and, eval_implies, eval_not, eval_or,
};
use proptest::prelude::*;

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
fn expr_deserialization_rejects_excessive_depth_nodes_and_bad_identifiers() {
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

    // Переполненный идентификатор и управляющие символы (CRLF) отклоняются.
    let long_var = Expr::VarProp {
        var: "v".repeat(MAX_IDENTIFIER_LEN + 1),
        prop: PropId(1),
    };
    assert!(matches!(
        long_var.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "var_prop.var"
        })
    ));
    let ctrl_tbl = Expr::TableLookup {
        table_id: "tab\ninj".to_owned(),
        args: vec![],
    };
    assert!(matches!(
        ctrl_tbl.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "table_lookup.table_id"
        })
    ));

    // Итеративный `Drop` глубокого `Expr` (10 000 уровней) освобождается без stack overflow!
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
fn smart_table_validates_output_types_axis_keys_cells_modifiers_and_bounded_json() {
    // 1. Осиротевшая ось `Interpolate`, `Ontology` с ролями, `Temperature + Scale` (по `output_type` и по `output_unit`).
    let mut orphan = sample_table();
    orphan.axes[0].match_mode = AxisMatchMode::Interpolate;
    assert!(matches!(
        orphan.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut ont_roles = sample_table();
    let mut bad_scope = OntologyScope::for_class(ClassId(1));
    bad_scope.required_roles.push(RoleId(1));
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

    // 2. Запрет `Array`/`Struct`/пустого `ScalarEnum`/лишнего `output_unit` на `ScalarBool`.
    let mut arr_out = sample_table();
    arr_out.output_type = PropertyType::Array {
        item_type: Box::new(PropertyType::ScalarInt),
    };
    assert!(matches!(
        arr_out.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut empty_enum = sample_table();
    empty_enum.output_type = PropertyType::ScalarEnum {
        allowed_values: vec![],
    };
    assert!(matches!(
        empty_enum.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut bool_with_unit = sample_table();
    bool_with_unit.output_type = PropertyType::ScalarBool;
    bool_with_unit.output_unit = Some(UnitOfMeasure::Meter);
    bool_with_unit.entries[0].cell = CellValue::Value(LiteralValue::Bool(true));
    assert!(matches!(
        bool_with_unit.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    // 3. Числовой модификатор `Scale` на нечисловой таблице `ScalarBool` -> `InvalidTable`.
    let mut bool_scale = sample_table();
    bool_scale.output_type = PropertyType::ScalarBool;
    bool_scale.entries[0].cell = CellValue::Value(LiteralValue::Bool(true));
    bool_scale.modifiers.push(TableModifier {
        id: "scale_bool".to_owned(),
        source_note: "прим.".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Scale(ExactRational::from_i64(2)),
    });
    assert!(matches!(
        bool_scale.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    // 4. Несовместимые `AxisKey` (диапазон на `Interpolate` и строка на `IntRange`) и ячейка `Range` с неверной единицей.
    let mut range_on_interp = sample_table();
    range_on_interp.axes[0].match_mode = AxisMatchMode::Interpolate;
    range_on_interp.interpolation = InterpolationMode::Interpolate1D { axis: 0 };
    range_on_interp.entries[0].keys[0] = AxisKey::IntRange { min: 1, max: 5 };
    assert!(matches!(
        range_on_interp.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut bad_key = sample_table();
    bad_key.entries[0].keys[0] = AxisKey::Exact(LiteralValue::Bool(true));
    assert!(matches!(
        bad_key.validate(),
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

    // 5. `CrossRef` с управляющим символом -> `InvalidIdentifier`.
    let mut bad_xref = sample_table();
    bad_xref.entries[0].cell = CellValue::CrossRef("5.1\n\r".to_owned());
    assert!(matches!(
        bad_xref.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "cell.cross_ref"
        })
    ));

    // 6. `SmartTable::from_json_slice_bounded` режет `> MAX_SOURCE_BYTES` и санитизирует `JsonParse`.
    let oversized = vec![b' '; MAX_SOURCE_BYTES + 1];
    assert!(matches!(
        SmartTable::from_json_slice_bounded(&oversized),
        Err(IrValidationError::SourceTooLarge { .. })
    ));
    let bad_json = format!("{{\"bad\":\"{}\n\r\"}}", "z".repeat(1_500));
    match SmartTable::from_json_slice_bounded(bad_json.as_bytes()) {
        Err(IrValidationError::JsonParse(msg)) => {
            assert!(msg.len() <= MAX_IDENTIFIER_LEN);
            assert!(!msg.chars().any(char::is_control));
        }
        other => panic!("ожидался санитизированный JsonParse, получено {other:?}"),
    }
}

#[test]
fn wave3_hardening_schemas_aggregate_duplicates_text_limits_and_table_contracts() {
    // 1. JSON Schema `Expr` и `SmartTable` генерируются чисто без утечек `Raw*`.
    let expr_schema = serde_json::to_string(&schemars::schema_for!(Expr)).expect("schema Expr");
    assert!(!expr_schema.contains("RawExpr"));
    let tbl_schema =
        serde_json::to_string(&schemars::schema_for!(SmartTable)).expect("schema SmartTable");
    assert!(!tbl_schema.contains("RawSmartTable"));

    // 2. `Expr::from_json_slice_bounded` режет `> MAX_SOURCE_BYTES` и санитизирует ошибки.
    assert!(matches!(
        Expr::from_json_slice_bounded(&vec![b' '; MAX_SOURCE_BYTES + 1]),
        Err(IrValidationError::SourceTooLarge { .. })
    ));
    let bad_expr_json = format!("{{\"bad\":\"{}\n\r\"}}", "q".repeat(1_200));
    match Expr::from_json_slice_bounded(bad_expr_json.as_bytes()) {
        Err(IrValidationError::JsonParse(msg)) => {
            assert!(msg.len() <= MAX_IDENTIFIER_LEN);
            assert!(!msg.chars().any(char::is_control));
        }
        other => panic!("ожидался санитизированный JsonParse, получено {other:?}"),
    }

    // 3. Негативные тесты `validate_aggregate_header` и дубликаты `SpatialCall.params`.
    let sum_no_body = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "item".to_owned(),
        target_scope: OntologyScope::for_class(ClassId(1)),
        via_relation: None,
        agg_scope: AggregationScope::PerSpace,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    assert!(matches!(
        sum_no_body.validate(),
        Err(IrValidationError::InvalidExpr(_))
    ));
    let count_with_group = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "item".to_owned(),
        target_scope: OntologyScope::for_class(ClassId(1)),
        via_relation: None,
        agg_scope: AggregationScope::PerSpace,
        group_by: Some(PropId(1)),
        filter: None,
        body: None,
        result_unit: None,
    };
    assert!(matches!(
        count_with_group.validate(),
        Err(IrValidationError::InvalidExpr(_))
    ));
    let dup_spatial = Expr::SpatialCall {
        predicate: SpatialPredicateKind::DoorSwingClearance,
        locality: SpatialLocality::LocalTile { halo_mm: 500 },
        target_scope: None,
        params: vec![
            ("w".to_owned(), Expr::Literal(LiteralValue::Int(1))),
            ("w".to_owned(), Expr::Literal(LiteralValue::Int(2))),
        ],
    };
    assert!(matches!(
        dup_spatial.validate(),
        Err(IrValidationError::DuplicateId {
            kind: "spatial_call.param",
            ..
        })
    ));

    // 4. `CellValue::validate()` отклоняет пустой/CRLF `CrossRef` синхронно с `SmartTable::validate()`.
    assert!(matches!(
        CellValue::CrossRef("5.1\n".to_owned()).validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "cell.cross_ref"
        })
    ));
    assert!(matches!(
        LiteralValue::String("x".repeat(MAX_TEXT_FIELD_LEN + 1)).validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "literal.string"
        })
    ));

    // 5. Дубликат имени оси, `source_span` с CRLF, `Interpolate` на `ScalarBool`, `Range` на `BoolDomain`,
    //    `Exact` с `AxisKey::IntRange`, дробный `Quantity` ключ на `IntRange`, `Formula`/`BestOf` на `Range`.
    let mut dup_axis = sample_table();
    dup_axis.axes.push(dup_axis.axes[0].clone());
    dup_axis.entries[0]
        .keys
        .push(AxisKey::Exact(LiteralValue::Int(1)));
    assert!(matches!(
        dup_axis.validate(),
        Err(IrValidationError::DuplicateId {
            kind: "table_axis",
            ..
        })
    ));

    let mut bad_span = sample_table();
    bad_span.source_span = "Табл.\n1".to_owned();
    assert!(matches!(
        bad_span.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "table.source_span"
        })
    ));

    let mut bool_interp = sample_table();
    bool_interp.output_type = PropertyType::ScalarBool;
    bool_interp.axes[0].match_mode = AxisMatchMode::Interpolate;
    bool_interp.interpolation = InterpolationMode::Interpolate1D { axis: 0 };
    bool_interp.entries[0].cell = CellValue::Value(LiteralValue::Bool(true));
    assert!(matches!(
        bool_interp.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut bool_range_mode = sample_table();
    bool_range_mode.axes[0].domain = TableDomain::BoolDomain;
    bool_range_mode.axes[0].match_mode = AxisMatchMode::Range;
    bool_range_mode.entries[0].keys[0] = AxisKey::Exact(LiteralValue::Bool(true));
    assert!(matches!(
        bool_range_mode.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut exact_with_range_key = sample_table();
    exact_with_range_key.entries[0].keys[0] = AxisKey::IntRange { min: 1, max: 5 };
    assert!(matches!(
        exact_with_range_key.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut frac_qty_int = sample_table();
    frac_qty_int.entries[0].keys[0] = AxisKey::Exact(LiteralValue::Quantity {
        value: ExactRational::from_i64(50),
        quantity: PhysicalQuantity::Dimensionless,
        unit: UnitOfMeasure::Percent,
    });
    assert!(matches!(
        frac_qty_int.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut range_formula = sample_table();
    range_formula.output_type = PropertyType::Range {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Meter,
    };
    range_formula.entries[0].cell = CellValue::Formula(Expr::Literal(LiteralValue::Int(1)));
    assert!(matches!(
        range_formula.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    let mut range_best_of = sample_table();
    range_best_of.output_type = PropertyType::Range {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Meter,
    };
    range_best_of.entries[0].cell = CellValue::Range {
        min: ExactRational::from_i64(1),
        max: ExactRational::from_i64(2),
        unit: Some(UnitOfMeasure::Meter),
    };
    range_best_of.modifier_policy = ModifierPolicy::BestOf(BonusDirection::Maximize);
    assert!(matches!(
        range_best_of.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));

    // 6. Линейная $O((E + V) \cdot L)$ валидация `ScalarEnum` на 1 024 × 5 000 записях с общим префиксом.
    let prefix = "p".repeat(240);
    let allowed: Vec<String> = (0..MAX_IN_SET_ITEMS)
        .map(|i| format!("{prefix}_{i:04}"))
        .collect();
    let last_code = allowed[MAX_IN_SET_ITEMS - 1].clone();
    let mut big_enum = sample_table();
    big_enum.axes[0].domain = TableDomain::IntRange { min: 0, max: 5_000 };
    big_enum.output_type = PropertyType::ScalarEnum {
        allowed_values: allowed,
    };
    big_enum.entries = (0i64..5_000)
        .map(|i| TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(i))],
            cell: CellValue::Value(LiteralValue::Enum(last_code.clone())),
        })
        .collect();
    assert!(big_enum.validate().is_ok());
    big_enum.entries[4_999].cell = CellValue::Value(LiteralValue::Enum("unknown_code".to_owned()));
    assert!(matches!(
        big_enum.validate(),
        Err(IrValidationError::InvalidTable { .. })
    ));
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
    // Проверка `RuntimeValue::convert_to_unit`: точный переход `mm <-> m` и Fail-Closed несогласованность.
    let q = RuntimeValue::quantity(ExactRational::from_i64(1200), UnitOfMeasure::Millimeter);
    assert_eq!(
        q.convert_to_unit(UnitOfMeasure::Meter),
        Ok(ExactRational::new(6, 5).expect("1.2 м"))
    );
    let broken = RuntimeValue::Quantity {
        value: ExactRational::from_i64(10),
        quantity: PhysicalQuantity::Length,
        unit: UnitOfMeasure::Celsius,
    };
    assert!(broken.convert_to_unit(UnitOfMeasure::Meter).is_err());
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
        prop_assert_eq!(eval_not(eval_not(a.clone())), a.clone());
        prop_assert_eq!(
            eval_not(eval_and(a.clone(), b.clone())),
            eval_or(eval_not(a.clone()), eval_not(b.clone()))
        );
        prop_assert_eq!(
            eval_not(eval_or(a.clone(), b.clone())),
            eval_and(eval_not(a.clone()), eval_not(b.clone()))
        );
        prop_assert_eq!(
            eval_implies(a.clone(), b.clone()),
            eval_or(eval_not(a.clone()), b.clone())
        );

        if let EvalVal::Err(ref e) = a {
            prop_assert_eq!(eval_and(a.clone(), b.clone()), EvalVal::Err(e.clone()));
            prop_assert_eq!(eval_or(a.clone(), b.clone()), EvalVal::Err(e.clone()));
        } else if let EvalVal::Err(ref e) = b {
            prop_assert_eq!(eval_and(a.clone(), b.clone()), EvalVal::Err(e.clone()));
            prop_assert_eq!(eval_or(a.clone(), b.clone()), EvalVal::Err(e.clone()));
        } else {
            prop_assert_eq!(eval_and(a.clone(), b.clone()), eval_and(b.clone(), a.clone()));
            prop_assert_eq!(eval_or(a.clone(), b.clone()), eval_or(b.clone(), a.clone()));
        }
    }
}
