//! Исчерпывающие тесты движка `SmartTables v3`: домены, `Ontology`-оси, 1D/2D интерполяция,
//! пилотные таблицы СН 2.02.05 / СП 2.13130 / СП 1.13130, модификаторы и `proptest`.

use normacore_core::{
    ExactRational, FireResistanceRating, OntologyClosure, OntologyGraph, OntologyScope,
    PhysicalQuantity, PropertyType, UnitError, UnitOfMeasure, UpperRootKind,
};
use normacore_dsl::{
    AxisKey, AxisMatchMode, BonusDirection, CellValue, EvalBudget, EvalError, EvalVal, Expr,
    InterpolationMode, LiteralValue, MAX_EXPR_DEPTH, MAX_MODIFIER_RATIONAL_BITS, ModifierOp,
    ModifierPolicy, RuntimeValue, SimplicialDiagonal, SmartTable, TableAxis, TableDomain,
    TableEntry, TableEvalOutcome, TableModifier, evaluate_table, evaluate_table_with_budget,
};
use proptest::prelude::*;

/// Короткий конструктор `ExactRational` из целого числа.
fn rat(n: i64) -> ExactRational {
    ExactRational::from_i64(n)
}

/// Короткий конструктор дроби `num / den`.
#[allow(clippy::expect_used)]
fn frac(num: i128, den: i128) -> ExactRational {
    ExactRational::new(num, den).expect("ненулевой знаменатель")
}

/// Короткий конструктор `FireResistanceRating`.
const fn rei(r: Option<u16>, e: Option<u16>, i: Option<u16>) -> FireResistanceRating {
    FireResistanceRating {
        r,
        e,
        i,
        w: None,
        s: None,
    }
}

/// Заглушка-оценщик для таблиц без формул и условий модификаторов.
fn no_expr(_: &Expr, _: usize) -> EvalVal<RuntimeValue> {
    EvalVal::Err(EvalError::External("выражение не ожидалось".to_owned()))
}

/// Строит тестовую таблицу СН 2.02.05 Табл. 1 (степень огнестойкости × онтологический тип элемента).
#[allow(clippy::expect_used)]
fn build_sn_2_02_05_table1() -> (
    OntologyClosure,
    SmartTable,
    normacore_core::ClassId,
    normacore_core::ClassId,
    normacore_core::ClassId,
) {
    let mut graph = OntologyGraph::with_upper_ontology();
    let root = graph
        .root_class_id(UpperRootKind::EnvelopeElement)
        .expect("EnvelopeElement");
    let wall = graph
        .add_class(
            "bearing_wall",
            "Несущая стена",
            UpperRootKind::Wall,
            Some(root),
            false,
        )
        .expect("wall");
    let brick_wall = graph
        .add_class(
            "brick_bearing_wall",
            "Кирпичная несущая стена",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .expect("brick_wall");
    let partition = graph
        .add_class(
            "non_bearing_partition",
            "Ненесущая перегородка",
            UpperRootKind::Wall,
            Some(root),
            false,
        )
        .expect("partition");

    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");
    let table = SmartTable {
        id: "sn_2_02_05_tab1".to_owned(),
        source_span: "СН 2.02.05-2020 Табл. 1".to_owned(),
        axes: vec![
            TableAxis {
                name: "degree".to_owned(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into(), "V".into(), "VIII".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "element_type".to_owned(),
                domain: TableDomain::Ontology(OntologyScope::for_class(root)),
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
                    AxisKey::OntologyScope(OntologyScope::for_class(partition)),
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
                    AxisKey::OntologyScope(OntologyScope::for_class(partition)),
                ],
                cell: CellValue::CrossRef("5.4.2".to_owned()),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    (closure, table, wall, brick_wall, partition)
}

#[test]
fn sn_2_02_05_ontology_axis_fire_rating_nn_prohibited_crossref() {
    let (closure, table, _wall, brick_wall, partition) = build_sn_2_02_05_table1();
    let mut cb = no_expr;

    // Подкласс `brick_wall` матчится с `OntologyScope(wall)` и возвращает REI 120.
    let res = evaluate_table(
        &table,
        &[
            RuntimeValue::Enum("I".into()),
            RuntimeValue::Class(brick_wall),
        ],
        Some(&closure),
        &mut cb,
    );
    assert_eq!(
        res,
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::FireRating(rei(
            Some(120),
            Some(120),
            Some(120)
        ))))
    );

    // `"Н.Н."` -> `NotRegulated`, `"–"` -> `Prohibited`, ссылка -> `CrossRef`.
    assert_eq!(
        evaluate_table(
            &table,
            &[
                RuntimeValue::Enum("VIII".into()),
                RuntimeValue::Class(partition)
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::NotRegulated)
    );
    assert_eq!(
        evaluate_table(
            &table,
            &[
                RuntimeValue::Enum("V".into()),
                RuntimeValue::Class(brick_wall)
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Prohibited)
    );
    assert_eq!(
        evaluate_table(
            &table,
            &[
                RuntimeValue::Enum("I".into()),
                RuntimeValue::Class(partition)
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::CrossRef("5.4.2".to_owned()))
    );

    // Без `OntologyClosure` -> Fail-Closed `MissingOntologyClosure`.
    assert_eq!(
        evaluate_table(
            &table,
            &[
                RuntimeValue::Enum("I".into()),
                RuntimeValue::Class(brick_wall)
            ],
            None,
            &mut cb,
        ),
        EvalVal::Err(EvalError::MissingOntologyClosure("sn_2_02_05_tab1".into()))
    );

    // Значение вне EnumSet -> `OutOfDomain`, дыра внутри домена -> `TableGap`.
    assert_eq!(
        evaluate_table(
            &table,
            &[
                RuntimeValue::Enum("IX".into()),
                RuntimeValue::Class(brick_wall)
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::OutOfDomain)
    );
    assert_eq!(
        evaluate_table(
            &table,
            &[
                RuntimeValue::Enum("V".into()),
                RuntimeValue::Class(partition)
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Err(EvalError::TableGap("sn_2_02_05_tab1".into()))
    );
}

#[test]
fn sp_2_13130_table_6_8_cumulative_aupt_scale_and_clamp_and_policies() {
    let base_table = SmartTable {
        id: "sp_2_tab_6_8".to_owned(),
        source_span: "СП 2.13130.2020 Табл. 6.8".to_owned(),
        axes: vec![
            TableAxis {
                name: "degree".to_owned(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into(), "II".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "storeys".to_owned(),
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
            cell: CellValue::Value(LiteralValue::Rational(rat(2_500))),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![
            TableModifier {
                id: "aupt_x2".to_owned(),
                source_note: "прим. 1 (АУПТ)".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::Scale(rat(2)),
            },
            TableModifier {
                id: "bonus_add".to_owned(),
                source_note: "прим. 2".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::Add(rat(500)),
            },
            TableModifier {
                id: "cap_5200".to_owned(),
                source_note: "прим. 3".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::Clamp {
                    min: None,
                    max: Some(rat(5_200)),
                },
            },
        ],
    };

    let mut eval_lit = |e: &Expr, _: usize| match e {
        Expr::Literal(l) => EvalVal::Ok(RuntimeValue::from_literal(l)),
        _ => EvalVal::Missing,
    };

    // Cumulative: 2500 * 2 = 5000 -> +500 = 5500 -> clamp(5200) = 5200 м².
    let res_cum = evaluate_table(
        &base_table,
        &[RuntimeValue::Enum("I".into()), RuntimeValue::Int(5)],
        None,
        &mut eval_lit,
    );
    assert_eq!(
        res_cum,
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(5_200),
            UnitOfMeasure::SquareMeter
        )))
    );

    // FirstMatch: только первый (`aupt_x2`) -> 5000 м².
    let mut first_tbl = base_table.clone();
    first_tbl.modifier_policy = ModifierPolicy::FirstMatch;
    assert_eq!(
        evaluate_table(
            &first_tbl,
            &[RuntimeValue::Enum("I".into()), RuntimeValue::Int(5)],
            None,
            &mut eval_lit,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(5_000),
            UnitOfMeasure::SquareMeter
        )))
    );

    // BestOf(Maximize): независимо к 2500 -> {5000, 3000, 2500} -> max = 5000 м².
    let mut best_max = base_table.clone();
    best_max.modifier_policy = ModifierPolicy::BestOf(BonusDirection::Maximize);
    assert_eq!(
        evaluate_table(
            &best_max,
            &[RuntimeValue::Enum("I".into()), RuntimeValue::Int(5)],
            None,
            &mut eval_lit,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(5_000),
            UnitOfMeasure::SquareMeter
        )))
    );

    // BestOf(Minimize): независимо к 2500 -> {5000, 3000, 2500} -> min = 2500 м².
    let mut best_min = base_table;
    best_min.modifier_policy = ModifierPolicy::BestOf(BonusDirection::Minimize);
    assert_eq!(
        evaluate_table(
            &best_min,
            &[RuntimeValue::Enum("I".into()), RuntimeValue::Int(5)],
            None,
            &mut eval_lit,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(2_500),
            UnitOfMeasure::SquareMeter
        )))
    );
}

#[test]
fn interpolate_1d_exact_node_unit_conversion_and_formula() {
    let table = SmartTable {
        id: "interp_1d".to_owned(),
        source_span: "Тест 1D".to_owned(),
        axes: vec![TableAxis {
            name: "length_m".to_owned(),
            domain: TableDomain::RationalRange {
                min: rat(10),
                max: rat(30),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Interpolate,
            unit: Some(UnitOfMeasure::Meter),
        }],
        interpolation: InterpolationMode::Interpolate1D { axis: 0 },
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(10)))],
                cell: CellValue::Value(LiteralValue::Rational(rat(20))),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(20)))],
                cell: CellValue::Formula(Expr::Literal(LiteralValue::Quantity {
                    value: rat(40_000),
                    quantity: PhysicalQuantity::Length,
                    unit: UnitOfMeasure::Millimeter,
                })),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(30)))],
                cell: CellValue::Prohibited,
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };

    let mut eval_lit = |e: &Expr, _: usize| match e {
        Expr::Literal(l) => EvalVal::Ok(RuntimeValue::from_literal(l)),
        _ => EvalVal::Missing,
    };

    // Точный узел 30 м возвращает саму ячейку `Prohibited`!
    assert_eq!(
        evaluate_table(
            &table,
            &[RuntimeValue::quantity(
                rat(30_000),
                UnitOfMeasure::Millimeter
            )],
            None,
            &mut eval_lit,
        ),
        EvalVal::Ok(TableEvalOutcome::Prohibited)
    );

    // Внутренняя точка 12 500 мм = 12.5 м между (10 -> 20 м) и (20 -> 40 000 мм = 40 м) -> 25 м.
    assert_eq!(
        evaluate_table(
            &table,
            &[RuntimeValue::quantity(
                rat(12_500),
                UnitOfMeasure::Millimeter
            )],
            None,
            &mut eval_lit,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(25),
            UnitOfMeasure::Meter
        )))
    );

    // Между 20 и 30 (где узел 30 = `Prohibited`) -> Fail-Closed `NonNumericInterpolation`.
    assert_eq!(
        evaluate_table(
            &table,
            &[RuntimeValue::quantity(rat(25), UnitOfMeasure::Meter)],
            None,
            &mut eval_lit,
        ),
        EvalVal::Err(EvalError::NonNumericInterpolation("interp_1d".into()))
    );
}

/// Строит 2D-таблицу с сеткой `X in {0, 10}`, `Y in {0, 10}` и настраиваемыми 4 углами.
fn grid_2d_table(
    mode: InterpolationMode,
    z00: CellValue,
    z10: CellValue,
    z01: CellValue,
    z11: CellValue,
) -> SmartTable {
    let axis = |name: &str| TableAxis {
        name: name.to_owned(),
        domain: TableDomain::RationalRange {
            min: rat(0),
            max: rat(10),
            inclusive_min: true,
            inclusive_max: true,
        },
        match_mode: AxisMatchMode::Interpolate,
        unit: None,
    };
    SmartTable {
        id: "sp_1_tab_16_2d".to_owned(),
        source_span: "СП 1.13130.2020 Табл. 16".to_owned(),
        axes: vec![axis("density"), axis("volume")],
        interpolation: mode,
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(0))),
                    AxisKey::Exact(LiteralValue::Rational(rat(0))),
                ],
                cell: z00,
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(10))),
                    AxisKey::Exact(LiteralValue::Rational(rat(0))),
                ],
                cell: z10,
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(0))),
                    AxisKey::Exact(LiteralValue::Rational(rat(10))),
                ],
                cell: z01,
            },
            TableEntry {
                keys: vec![
                    AxisKey::Exact(LiteralValue::Rational(rat(10))),
                    AxisKey::Exact(LiteralValue::Rational(rat(10))),
                ],
                cell: z11,
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    }
}

#[test]
fn interpolate_2d_simplicial_main_anti_edges_diagonals_and_bilinear() {
    let num = |n: i64| CellValue::Value(LiteralValue::Rational(rat(n)));
    let mut cb = no_expr;

    // 1. Вырождение на грани `y == 0` при `z01 = Prohibited`, `z11 = Prohibited`:
    // интерполяция на грани `y == 0` не должна касаться верхнего слоя!
    let edge_tbl = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Main,
        },
        num(10),
        num(30),
        CellValue::Prohibited,
        CellValue::Prohibited,
    );
    assert_eq!(
        evaluate_table(
            &edge_tbl,
            &[
                RuntimeValue::Rational(rat(5)),
                RuntimeValue::Rational(rat(0))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(20),
            UnitOfMeasure::Meter
        )))
    );

    // 2. Main Simplicial в нижнем треугольнике `u > v` (`u = 0.7, v = 0.2`) НЕ касается `z01` (`Prohibited`)!
    // Формула: (1 - 0.7)*10 + (0.7 - 0.2)*20 + 0.2*60 = 3 + 10 + 12 = 25.
    let main_tbl = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Main,
        },
        num(10),
        num(20),
        CellValue::Prohibited,
        num(60),
    );
    assert_eq!(
        evaluate_table(
            &main_tbl,
            &[
                RuntimeValue::Rational(rat(7)),
                RuntimeValue::Rational(rat(2))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(25),
            UnitOfMeasure::Meter
        )))
    );

    // На главной диагонали `u == v = 0.5`: касается ТОЛЬКО `z00=10` и `z11=60` -> 35!
    assert_eq!(
        evaluate_table(
            &main_tbl,
            &[
                RuntimeValue::Rational(rat(5)),
                RuntimeValue::Rational(rat(5))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(35),
            UnitOfMeasure::Meter
        )))
    );

    // 3. Anti Simplicial при `u + v < 1` (`u = 0.3, v = 0.2`) НЕ касается `z11` (`Prohibited`)!
    // Формула: (1 - 0.5)*10 + 0.3*20 + 0.2*40 = 5 + 6 + 8 = 19.
    let anti_tbl = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Anti,
        },
        num(10),
        num(20),
        num(40),
        CellValue::Prohibited,
    );
    assert_eq!(
        evaluate_table(
            &anti_tbl,
            &[
                RuntimeValue::Rational(rat(3)),
                RuntimeValue::Rational(rat(2))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(19),
            UnitOfMeasure::Meter
        )))
    );

    // 4. Bilinear на `(u=0.5, v=0.5)` с углами `(10, 20, 30, 60)`:
    // 0.25*10 + 0.25*20 + 0.25*30 + 0.25*60 = 30.
    let bilin_tbl = grid_2d_table(
        InterpolationMode::Interpolate2DBilinear {
            axis_x: 0,
            axis_y: 1,
        },
        num(10),
        num(20),
        num(30),
        num(60),
    );
    assert_eq!(
        evaluate_table(
            &bilin_tbl,
            &[
                RuntimeValue::Rational(rat(5)),
                RuntimeValue::Rational(rat(5))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(30),
            UnitOfMeasure::Meter
        )))
    );
}

#[test]
fn modifier_errors_range_clamp_missing_err_priority_and_depth_limit() {
    let mut tbl = SmartTable {
        id: "mod_edge".to_owned(),
        source_span: "Тест модификаторов".to_owned(),
        axes: vec![TableAxis {
            name: "flag".to_owned(),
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
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Bool(true))],
                cell: CellValue::Range {
                    min: rat(10),
                    max: rat(20),
                    unit: Some(UnitOfMeasure::Meter),
                },
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Bool(false))],
                cell: CellValue::NotRegulated,
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![TableModifier {
            id: "clamp_empty".to_owned(),
            source_note: "п. 1".to_owned(),
            when: Expr::Literal(LiteralValue::Bool(true)),
            op: ModifierOp::Clamp {
                min: Some(rat(30)),
                max: None,
            },
        }],
    };
    let mut eval_true = |_: &Expr, _: usize| EvalVal::Ok(RuntimeValue::Bool(true));

    // Clamp(min=30) на диапазоне [10, 20] -> `EmptyClampedRange`.
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Bool(true)], None, &mut eval_true),
        EvalVal::Err(EvalError::EmptyClampedRange("mod_edge".into()))
    );
    // Числовой модификатор на `NotRegulated` -> `InvalidModifierForCell`.
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Bool(false)], None, &mut eval_true),
        EvalVal::Err(EvalError::InvalidModifierForCell {
            table_id: "mod_edge".into(),
            modifier_id: "clamp_empty".into(),
        })
    );

    // Приоритет `Err > Missing` среди `modifiers[].when`: первый Missing, второй Err -> Err!
    tbl.modifiers = vec![
        TableModifier {
            id: "m_miss".to_owned(),
            source_note: "1".to_owned(),
            when: Expr::Literal(LiteralValue::Int(1)),
            op: ModifierOp::Scale(rat(2)),
        },
        TableModifier {
            id: "m_err".to_owned(),
            source_note: "2".to_owned(),
            when: Expr::Literal(LiteralValue::Int(2)),
            op: ModifierOp::Scale(rat(3)),
        },
    ];
    let mut eval_miss_then_err = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Int(1)) => EvalVal::Missing,
        _ => EvalVal::Err(EvalError::DivisionByZero),
    };
    assert_eq!(
        evaluate_table(
            &tbl,
            &[RuntimeValue::Bool(true)],
            None,
            &mut eval_miss_then_err,
        ),
        EvalVal::Err(EvalError::DivisionByZero)
    );

    // Превышение MAX_EXPR_DEPTH на входе -> MaxDepthExceeded (через рекурсивный API).
    let mut eval_true_b =
        |_: &Expr, _: usize, _: &mut EvalBudget| EvalVal::Ok(RuntimeValue::Bool(true));
    let mut budget = EvalBudget::default();
    assert_eq!(
        evaluate_table_with_budget(
            &tbl,
            &[RuntimeValue::Bool(true)],
            None,
            &mut eval_true_b,
            MAX_EXPR_DEPTH + 1,
            &mut budget,
        ),
        EvalVal::Err(EvalError::MaxDepthExceeded {
            max: MAX_EXPR_DEPTH
        })
    );

    // BestOf с нечисловым OverrideCell(Prohibited) -> IncomparableBestOfModifier.
    tbl.output_type = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Meter,
    };
    tbl.modifier_policy = ModifierPolicy::BestOf(BonusDirection::Maximize);
    tbl.entries[0].cell = CellValue::Value(LiteralValue::Rational(rat(10)));
    tbl.modifiers = vec![TableModifier {
        id: "override_prohib".to_owned(),
        source_note: "3".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::OverrideCell(CellValue::Prohibited),
    }];
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Bool(true)], None, &mut eval_true),
        EvalVal::Err(EvalError::IncomparableBestOfModifier("mod_edge".into()))
    );
}

proptest! {
    #[test]
    fn prop_2d_interpolation_stays_within_convex_hull(
        z00 in 1i64..=100,
        z10 in 1i64..=100,
        z01 in 1i64..=100,
        z11 in 1i64..=100,
        ux in 0i64..=10,
        vy in 0i64..=10,
    ) {
        let num = |n: i64| CellValue::Value(LiteralValue::Rational(rat(n)));
        let min_z = rat(z00.min(z10).min(z01).min(z11));
        let max_z = rat(z00.max(z10).max(z01).max(z11));
        let x = frac(i128::from(ux), 1);
        let y = frac(i128::from(vy), 1);
        let mut cb = no_expr;

        for mode in [
            InterpolationMode::Interpolate2DSimplicial {
                axis_x: 0,
                axis_y: 1,
                diagonal: SimplicialDiagonal::Main,
            },
            InterpolationMode::Interpolate2DSimplicial {
                axis_x: 0,
                axis_y: 1,
                diagonal: SimplicialDiagonal::Anti,
            },
            InterpolationMode::Interpolate2DBilinear {
                axis_x: 0,
                axis_y: 1,
            },
        ] {
            let tbl = grid_2d_table(mode, num(z00), num(z10), num(z01), num(z11));
            let res = evaluate_table(
                &tbl,
                &[RuntimeValue::Rational(x.clone()), RuntimeValue::Rational(y.clone())],
                None,
                &mut cb,
            );
            match res {
                EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Quantity { value, .. })) => {
                    prop_assert!(value >= min_z && value <= max_z);
                }
                other => prop_assert!(false, "ожидалось Value(Quantity), получено {other:?}"),
            }
        }
    }
}

#[test]
fn table_overlap_adjacent_open_closed_ranges_and_int_domain_edges() {
    let mut cb = no_expr;

    // Смежные диапазоны (0..=10] и (10..=20]: на границе 10 ровно 1 попадание без overlap.
    let mut rng_tbl = SmartTable {
        id: "adj_ranges".to_owned(),
        source_span: "Тест границ".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::RationalRange {
                min: rat(0),
                max: rat(20),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Range,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::RationalRange {
                    min: rat(0),
                    max: rat(10),
                    inclusive_min: true,
                    inclusive_max: true,
                }],
                cell: CellValue::Value(LiteralValue::Int(1)),
            },
            TableEntry {
                keys: vec![AxisKey::RationalRange {
                    min: rat(10),
                    max: rat(20),
                    inclusive_min: false,
                    inclusive_max: true,
                }],
                cell: CellValue::Value(LiteralValue::Int(2)),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    assert_eq!(
        evaluate_table(&rng_tbl, &[RuntimeValue::Rational(rat(10))], None, &mut cb),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(1)))
    );
    assert_eq!(
        evaluate_table(
            &rng_tbl,
            &[RuntimeValue::Rational(frac(101, 10))],
            None,
            &mut cb
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(2)))
    );

    // Если обе границы включены на 10 -> Fail-Closed `TableOverlap`.
    rng_tbl.entries[1].keys[0] = AxisKey::RationalRange {
        min: rat(10),
        max: rat(20),
        inclusive_min: true,
        inclusive_max: true,
    };
    assert_eq!(
        evaluate_table(&rng_tbl, &[RuntimeValue::Rational(rat(10))], None, &mut cb),
        EvalVal::Err(EvalError::TableOverlap("adj_ranges".into()))
    );

    // IntRange ось: дробное число -> `TypeMismatch`, целое за `i64::MAX` -> `OutOfDomain`.
    let int_tbl = SmartTable {
        id: "int_dom".to_owned(),
        source_span: "Тест IntRange".to_owned(),
        axes: vec![TableAxis {
            name: "n".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 10 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(5))],
            cell: CellValue::Value(LiteralValue::Int(50)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    assert!(matches!(
        evaluate_table(
            &int_tbl,
            &[RuntimeValue::Rational(frac(5, 2))],
            None,
            &mut cb
        ),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
    let huge = ExactRational::from_i128(i128::from(i64::MAX) + 1);
    assert_eq!(
        evaluate_table(&int_tbl, &[RuntimeValue::Rational(huge)], None, &mut cb),
        EvalVal::Ok(TableEvalOutcome::OutOfDomain)
    );
}

#[test]
fn override_cell_formula_then_scale_and_wrong_arity() {
    let tbl = SmartTable {
        id: "override_chain".to_owned(),
        source_span: "Тест OverrideCell".to_owned(),
        axes: vec![TableAxis {
            name: "k".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Prohibited,
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![
            TableModifier {
                id: "m_override".to_owned(),
                source_note: "прим. 1".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(
                    LiteralValue::Quantity {
                        value: rat(15_000),
                        quantity: PhysicalQuantity::Length,
                        unit: UnitOfMeasure::Millimeter,
                    },
                ))),
            },
            TableModifier {
                id: "m_scale".to_owned(),
                source_note: "прим. 2".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::Scale(rat(2)),
            },
        ],
    };
    let mut eval_lit = |e: &Expr, _: usize| match e {
        Expr::Literal(l) => EvalVal::Ok(RuntimeValue::from_literal(l)),
        _ => EvalVal::Missing,
    };
    // Prohibited -> OverrideCell(15 000 mm = 15 m) -> Scale(2) = 30 m!
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Int(1)], None, &mut eval_lit),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(30),
            UnitOfMeasure::Meter
        )))
    );
    // Неверная арность -> WrongTableArity.
    assert_eq!(
        evaluate_table(&tbl, &[], None, &mut eval_lit),
        EvalVal::Err(EvalError::WrongTableArity {
            table_id: "override_chain".into(),
            expected: 1,
            actual: 0,
        })
    );
}

#[test]
fn asymmetric_2d_all_triangles_edges_and_linear_reproduction() {
    let num = |n: i64| CellValue::Value(LiteralValue::Rational(rat(n)));
    let mut cb = no_expr;

    // 1. Асимметричный `Bilinear` (u=0.2, v=0.7) на 4 различных углах (10, 40, 20, 90):
    // (0.8*0.3)*10 + (0.2*0.3)*40 + (0.8*0.7)*20 + (0.2*0.7)*90
    // = 2.4 + 2.4 + 11.2 + 12.6 = 28.6 = 143/5.
    let bilin = grid_2d_table(
        InterpolationMode::Interpolate2DBilinear {
            axis_x: 0,
            axis_y: 1,
        },
        num(10),
        num(40),
        num(20),
        num(90),
    );
    assert_eq!(
        evaluate_table(
            &bilin,
            &[
                RuntimeValue::Rational(rat(2)),
                RuntimeValue::Rational(rat(7))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            frac(143, 5),
            UnitOfMeasure::Meter
        )))
    );

    // 2. `Main` в верхнем треугольнике `u < v` (`u=0.2, v=0.7`) НЕ касается `z10` (`Prohibited`)!
    // (1-0.7)*10 + (0.7-0.2)*20 + 0.2*90 = 3 + 10 + 18 = 31.
    let main_upper = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Main,
        },
        num(10),
        CellValue::Prohibited,
        num(20),
        num(90),
    );
    assert_eq!(
        evaluate_table(
            &main_upper,
            &[
                RuntimeValue::Rational(rat(2)),
                RuntimeValue::Rational(rat(7))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(31),
            UnitOfMeasure::Meter
        )))
    );

    // 3. Вертикальная грань `x == 0, y == 4` НЕ касается правого столбца (`Prohibited`)!
    // 10 + 0.4 * (20 - 10) = 14.
    let vert_edge = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Main,
        },
        num(10),
        CellValue::Prohibited,
        num(20),
        CellValue::Prohibited,
    );
    assert_eq!(
        evaluate_table(
            &vert_edge,
            &[
                RuntimeValue::Rational(rat(0)),
                RuntimeValue::Rational(rat(4))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(14),
            UnitOfMeasure::Meter
        )))
    );

    // 4. `Anti` в верхнем треугольнике `u + v > 1` (`u=0.6, v=0.7`, `u+v=1.3`) НЕ касается `z00`!
    // (1-0.7)*40 + (1-0.6)*20 + (1.3-1)*90 = 12 + 8 + 27 = 47.
    let anti_upper = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Anti,
        },
        CellValue::Prohibited,
        num(40),
        num(20),
        num(90),
    );
    assert_eq!(
        evaluate_table(
            &anti_upper,
            &[
                RuntimeValue::Rational(rat(6)),
                RuntimeValue::Rational(rat(7))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(47),
            UnitOfMeasure::Meter
        )))
    );

    // 5. `Anti` точно на побочной диагонали `u + v == 1` (`u=0.3, v=0.7`): только `z10=40` и `z01=20`!
    // 0.3*40 + 0.7*20 = 12 + 14 = 26.
    let anti_diag = grid_2d_table(
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Anti,
        },
        CellValue::Prohibited,
        num(40),
        num(20),
        CellValue::Prohibited,
    );
    assert_eq!(
        evaluate_table(
            &anti_diag,
            &[
                RuntimeValue::Rational(rat(3)),
                RuntimeValue::Rational(rat(7))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(26),
            UnitOfMeasure::Meter
        )))
    );
}

#[test]
fn slice_overlap_in_1d_output_unit_none_and_percent_consistency() {
    let mut cb = no_expr;

    // 1. Перекрытие срезов в 1D (`width in [0, 50]` на x=10 и `width in [40, 100]` на x=20):
    // на запросе `(45, 15)` обязателен Fail-Closed `TableOverlap` (нельзя интерполировать между срезами!).
    let overlap_1d = SmartTable {
        id: "slice_overlap_1d".to_owned(),
        source_span: "Тест перекрытия срезов".to_owned(),
        axes: vec![
            TableAxis {
                name: "width".to_owned(),
                domain: TableDomain::RationalRange {
                    min: rat(0),
                    max: rat(100),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Range,
                unit: None,
            },
            TableAxis {
                name: "length".to_owned(),
                domain: TableDomain::RationalRange {
                    min: rat(10),
                    max: rat(20),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: None,
            },
        ],
        interpolation: InterpolationMode::Interpolate1D { axis: 1 },
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![
                    AxisKey::RationalRange {
                        min: rat(0),
                        max: rat(50),
                        inclusive_min: true,
                        inclusive_max: true,
                    },
                    AxisKey::Exact(LiteralValue::Rational(rat(10))),
                ],
                cell: CellValue::Value(LiteralValue::Int(100)),
            },
            TableEntry {
                keys: vec![
                    AxisKey::RationalRange {
                        min: rat(40),
                        max: rat(100),
                        inclusive_min: true,
                        inclusive_max: true,
                    },
                    AxisKey::Exact(LiteralValue::Rational(rat(20))),
                ],
                cell: CellValue::Value(LiteralValue::Int(200)),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    assert_eq!(
        evaluate_table(
            &overlap_1d,
            &[
                RuntimeValue::Rational(rat(45)),
                RuntimeValue::Rational(rat(15))
            ],
            None,
            &mut cb,
        ),
        EvalVal::Err(EvalError::TableOverlap("slice_overlap_1d".into()))
    );

    // 2. `output_unit: None` при `ScalarQuantity { Length, Meter }`: точный узел и интерполяция оба `Quantity(Meter)`!
    let no_unit_tbl = SmartTable {
        id: "no_output_unit".to_owned(),
        source_span: "Тест output_unit=None".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::RationalRange {
                min: rat(0),
                max: rat(10),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Interpolate,
            unit: None,
        }],
        interpolation: InterpolationMode::Interpolate1D { axis: 0 },
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(0)))],
                cell: CellValue::Value(LiteralValue::Rational(rat(10))),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(10)))],
                cell: CellValue::Value(LiteralValue::Rational(rat(20))),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    assert_eq!(
        evaluate_table(
            &no_unit_tbl,
            &[RuntimeValue::Rational(rat(0))],
            None,
            &mut cb
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(10),
            UnitOfMeasure::Meter
        )))
    );
    assert_eq!(
        evaluate_table(
            &no_unit_tbl,
            &[RuntimeValue::Rational(rat(5))],
            None,
            &mut cb
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
            rat(15),
            UnitOfMeasure::Meter
        )))
    );

    // 3. `Percent`: формула `Rational(1/2)` (= 50%) и табличный `Rational(100)` (= 100%) -> середина ровно 75%!
    let pct_tbl = SmartTable {
        id: "percent_interp".to_owned(),
        source_span: "Тест процентов".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::RationalRange {
                min: rat(0),
                max: rat(10),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Interpolate,
            unit: None,
        }],
        interpolation: InterpolationMode::Interpolate1D { axis: 0 },
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Dimensionless,
            canonical_unit: UnitOfMeasure::Ratio,
        },
        output_unit: Some(UnitOfMeasure::Percent),
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(0)))],
                cell: CellValue::Formula(Expr::Literal(LiteralValue::Rational(frac(1, 2)))),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(10)))],
                cell: CellValue::Value(LiteralValue::Rational(rat(100))),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let mut eval_lit = |e: &Expr, _: usize| match e {
        Expr::Literal(l) => EvalVal::Ok(RuntimeValue::from_literal(l)),
        _ => EvalVal::Missing,
    };
    assert_eq!(
        evaluate_table(
            &pct_tbl,
            &[RuntimeValue::Rational(rat(5))],
            None,
            &mut eval_lit
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Quantity {
            value: rat(75),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Percent,
        }))
    );
}

/// Рекурсивный драйвер DAG-теста, проверяющий сквозной `EvalBudget` на ветвящихся таблицах.
fn run_dag(
    tbl: &SmartTable,
    lvl: i64,
    depth: usize,
    budget: &mut normacore_dsl::EvalBudget,
) -> EvalVal<TableEvalOutcome> {
    let mut rec = |e: &Expr, d: usize, b: &mut normacore_dsl::EvalBudget| match e {
        Expr::Literal(LiteralValue::Bool(v)) => EvalVal::Ok(RuntimeValue::Bool(*v)),
        _ if lvl <= 0 => EvalVal::Ok(RuntimeValue::Int(1)),
        _ => match run_dag(tbl, lvl - 1, d, b) {
            EvalVal::Ok(TableEvalOutcome::Value(v)) => EvalVal::Ok(v),
            EvalVal::Err(err) => EvalVal::Err(err),
            _ => EvalVal::Missing,
        },
    };
    normacore_dsl::evaluate_table_with_budget(
        tbl,
        &[RuntimeValue::Int(lvl)],
        None,
        &mut rec,
        depth,
        budget,
    )
}

#[test]
fn lazy_first_match_cumulative_err_over_missing_temp_scale_and_dag_budget() {
    let base_tbl = SmartTable {
        id: "mod_semantics".to_owned(),
        source_span: "Тест семантики модификаторов".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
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
        modifier_policy: ModifierPolicy::FirstMatch,
        modifiers: vec![
            TableModifier {
                id: "m1".to_owned(),
                source_note: "1".to_owned(),
                when: Expr::Literal(LiteralValue::Int(1)),
                op: ModifierOp::Scale(rat(2)),
            },
            TableModifier {
                id: "m2".to_owned(),
                source_note: "2".to_owned(),
                when: Expr::Literal(LiteralValue::Int(2)),
                op: ModifierOp::Scale(rat(5)),
            },
        ],
    };

    // 1. FirstMatch ленивый: (m1=true, m2=Missing) -> 20 (НЕ трогает недостижимый m2!).
    let mut eval_t_m = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Int(1)) => EvalVal::Ok(RuntimeValue::Bool(true)),
        _ => EvalVal::Missing,
    };
    assert_eq!(
        evaluate_table(&base_tbl, &[RuntimeValue::Int(1)], None, &mut eval_t_m),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(20)))
    );

    // FirstMatch: (m1=false, m2=true) -> 50.
    let mut eval_f_t = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Int(1)) => EvalVal::Ok(RuntimeValue::Bool(false)),
        _ => EvalVal::Ok(RuntimeValue::Bool(true)),
    };
    assert_eq!(
        evaluate_table(&base_tbl, &[RuntimeValue::Int(1)], None, &mut eval_f_t),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(50)))
    );

    // 2. Cumulative: m1 (`when=true`, `OverrideCell(Missing)`) + m2 (`when=true`, `OverrideCell(Err)`) -> `Err`!
    let mut cum_err = base_tbl.clone();
    cum_err.modifier_policy = ModifierPolicy::Cumulative;
    cum_err.modifiers = vec![
        TableModifier {
            id: "ov_miss".to_owned(),
            source_note: "1".to_owned(),
            when: Expr::Literal(LiteralValue::Bool(true)),
            op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(LiteralValue::Int(1)))),
        },
        TableModifier {
            id: "ov_err".to_owned(),
            source_note: "2".to_owned(),
            when: Expr::Literal(LiteralValue::Bool(true)),
            op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(LiteralValue::Int(2)))),
        },
    ];
    let mut eval_ov = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Bool(b)) => EvalVal::Ok(RuntimeValue::Bool(*b)),
        Expr::Literal(LiteralValue::Int(1)) => EvalVal::Missing,
        _ => EvalVal::Err(EvalError::DivisionByZero),
    };
    assert_eq!(
        evaluate_table(&cum_err, &[RuntimeValue::Int(1)], None, &mut eval_ov),
        EvalVal::Err(EvalError::DivisionByZero)
    );

    // 3. Fail-Closed в рантайме: программная таблица с `Temperature` + `Scale` -> `InvalidTemperatureOp`,
    // а `Scale(0)` -> `NonPositiveScale`.
    let mut temp_rt = base_tbl.clone();
    temp_rt.output_type = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Temperature,
        canonical_unit: UnitOfMeasure::Kelvin,
    };
    temp_rt.output_unit = Some(UnitOfMeasure::Celsius);
    temp_rt.entries[0].cell = CellValue::Value(LiteralValue::Rational(rat(20)));
    temp_rt.modifiers = vec![TableModifier {
        id: "t_scale".to_owned(),
        source_note: "1".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Scale(rat(2)),
    }];
    let mut eval_true = |_: &Expr, _: usize| EvalVal::Ok(RuntimeValue::Bool(true));
    assert_eq!(
        evaluate_table(&temp_rt, &[RuntimeValue::Int(1)], None, &mut eval_true),
        EvalVal::Err(EvalError::InvalidTemperatureOp("table_modifier_scale"))
    );

    let mut zero_scale = base_tbl;
    zero_scale.modifiers = vec![TableModifier {
        id: "zero".to_owned(),
        source_note: "1".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Scale(ExactRational::zero()),
    }];
    assert_eq!(
        evaluate_table(&zero_scale, &[RuntimeValue::Int(1)], None, &mut eval_true),
        EvalVal::Err(EvalError::NonPositiveScale)
    );

    // 4. Защита от экспоненциального DAG CPU `DoS` через сквозной `EvalBudget`:
    // таблица ветвится на 2 рекурсивных вызова `eval_expr` на каждом уровне глубины (`2^20` без бюджета).
    let dag_tbl = SmartTable {
        id: "dag_dos".to_owned(),
        source_span: "DAG DoS".to_owned(),
        axes: vec![TableAxis {
            name: "lvl".to_owned(),
            domain: TableDomain::IntRange { min: 0, max: 30 },
            match_mode: AxisMatchMode::Range,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::IntRange { min: 0, max: 30 }],
            cell: CellValue::Formula(Expr::Literal(LiteralValue::Int(1))),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![
            TableModifier {
                id: "branch_a".to_owned(),
                source_note: "a".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(LiteralValue::Int(
                    1,
                )))),
            },
            TableModifier {
                id: "branch_b".to_owned(),
                source_note: "b".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(LiteralValue::Int(
                    1,
                )))),
            },
        ],
    };
    let mut small_budget = normacore_dsl::EvalBudget::new(40);
    assert_eq!(
        run_dag(&dag_tbl, 20, 0, &mut small_budget),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 40 })
    );
}

proptest! {
    #[test]
    fn prop_2d_exact_linear_function_reproduction(
        a in -20i64..=20,
        b in -20i64..=20,
        c in -50i64..=50,
        ux in 0i64..=10,
        vy in 0i64..=10,
    ) {
        // Для любой аффинной функции f(x, y) = a*x + b*y + c все три 2D-режима обязаны
        // воспроизводить её с нулевой погрешностью на любой точке (ux, vy) in [0, 10]^2!
        let f = |x: i64, y: i64| CellValue::Value(LiteralValue::Rational(rat(a * x + b * y + c)));
        let expected = rat(a * ux + b * vy + c);
        let mut cb = no_expr;
        for mode in [
            InterpolationMode::Interpolate2DSimplicial {
                axis_x: 0,
                axis_y: 1,
                diagonal: SimplicialDiagonal::Main,
            },
            InterpolationMode::Interpolate2DSimplicial {
                axis_x: 0,
                axis_y: 1,
                diagonal: SimplicialDiagonal::Anti,
            },
            InterpolationMode::Interpolate2DBilinear {
                axis_x: 0,
                axis_y: 1,
            },
        ] {
            let tbl = grid_2d_table(mode, f(0, 0), f(10, 0), f(0, 10), f(10, 10));
            let res = evaluate_table(
                &tbl,
                &[RuntimeValue::Rational(rat(ux)), RuntimeValue::Rational(rat(vy))],
                None,
                &mut cb,
            );
            prop_assert_eq!(
                res,
                EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::quantity(
                    expected.clone(),
                    UnitOfMeasure::Meter
                )))
            );
        }
    }
}

#[test]
fn proportional_eval_budget_on_large_table_exact_and_1d() {
    let entries: Vec<TableEntry> = (0i64..1_000)
        .map(|i| TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(i))],
            cell: CellValue::Value(LiteralValue::Int(i * 10)),
        })
        .collect();
    let mut tbl = SmartTable {
        id: "big_budget".to_owned(),
        source_span: "Бюджет".to_owned(),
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
    let mut no_cb = |_: &Expr, _: usize, _: &mut EvalBudget| EvalVal::Missing;

    // 1 000 записей при бюджете 10 шагов -> `EvalBudgetExceeded` в ExactMatch.
    let mut small = EvalBudget::new(10);
    assert_eq!(
        evaluate_table_with_budget(
            &tbl,
            &[RuntimeValue::Int(999)],
            None,
            &mut no_cb,
            0,
            &mut small,
        ),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 10 })
    );

    // И то же самое в `Interpolate1D` (пропорциональное списание до обхода сетки).
    tbl.axes[0].domain = TableDomain::RationalRange {
        min: rat(0),
        max: rat(1_000),
        inclusive_min: true,
        inclusive_max: true,
    };
    tbl.axes[0].match_mode = AxisMatchMode::Interpolate;
    tbl.interpolation = InterpolationMode::Interpolate1D { axis: 0 };
    let mut small_1d = EvalBudget::new(10);
    assert_eq!(
        evaluate_table_with_budget(
            &tbl,
            &[RuntimeValue::Rational(frac(1_001, 2))],
            None,
            &mut no_cb,
            0,
            &mut small_1d,
        ),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 10 })
    );
}

#[test]
fn cumulative_strict_ite_3val_override_after_missing_and_error_checks() {
    let mut tbl = SmartTable {
        id: "cum_ite".to_owned(),
        source_span: "Cumulative ITE".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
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
        modifiers: vec![
            TableModifier {
                id: "m_miss".to_owned(),
                source_note: "1".to_owned(),
                when: Expr::Literal(LiteralValue::Int(1)),
                op: ModifierOp::Scale(rat(2)),
            },
            TableModifier {
                id: "m_override".to_owned(),
                source_note: "2".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::OverrideCell(CellValue::Value(LiteralValue::Int(99))),
            },
        ],
    };
    let mut eval_cond = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Bool(b)) => EvalVal::Ok(RuntimeValue::Bool(*b)),
        _ => EvalVal::Missing,
    };

    // `ite_3val(true, 99, Missing) == 99`: полный `OverrideCell` восстанавливает значение!
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Int(1)], None, &mut eval_cond),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(99)))
    );

    // `OverrideCell(Prohibited)` после `Missing`, затем `Scale(2)` -> `InvalidModifierForCell`!
    tbl.modifiers[1].op = ModifierOp::OverrideCell(CellValue::Prohibited);
    tbl.modifiers.push(TableModifier {
        id: "m_bad_scale".to_owned(),
        source_note: "3".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::Scale(rat(2)),
    });
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Int(1)], None, &mut eval_cond),
        EvalVal::Err(EvalError::InvalidModifierForCell {
            table_id: "cum_ite".into(),
            modifier_id: "m_bad_scale".into(),
        })
    );

    // Числовой модификатор `Scale(0)` после `Missing` не проглатывает ошибку -> `NonPositiveScale`.
    tbl.modifiers.remove(1);
    tbl.modifiers[1].op = ModifierOp::Scale(ExactRational::zero());
    assert_eq!(
        evaluate_table(&tbl, &[RuntimeValue::Int(1)], None, &mut eval_cond),
        EvalVal::Err(EvalError::NonPositiveScale)
    );
}

#[test]
fn slope_quantity_incompatible_formula_output_and_rational_bit_limit() {
    // 1. `PhysicalQuantity::Slope` (`1/12` пандуса) на таблице без `output_unit` и в `BestOf`.
    let slope_tbl = SmartTable {
        id: "ramp_slope".to_owned(),
        source_span: "Уклон пандуса".to_owned(),
        axes: vec![TableAxis {
            name: "slope".to_owned(),
            domain: TableDomain::RationalRange {
                min: rat(0),
                max: rat(1),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Interpolate,
            unit: None,
        }],
        interpolation: InterpolationMode::Interpolate1D { axis: 0 },
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Slope,
            canonical_unit: UnitOfMeasure::Ratio,
        },
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(0)))],
                cell: CellValue::Value(LiteralValue::Quantity {
                    value: frac(1, 12),
                    quantity: PhysicalQuantity::Slope,
                    unit: UnitOfMeasure::Ratio,
                }),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(1)))],
                cell: CellValue::Value(LiteralValue::Quantity {
                    value: frac(1, 4),
                    quantity: PhysicalQuantity::Slope,
                    unit: UnitOfMeasure::Ratio,
                }),
            },
        ],
        modifier_policy: ModifierPolicy::BestOf(BonusDirection::Maximize),
        modifiers: vec![TableModifier {
            id: "alt_rat".to_owned(),
            source_note: "1".to_owned(),
            when: Expr::Literal(LiteralValue::Bool(true)),
            op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(
                LiteralValue::Rational(frac(1, 5)),
            ))),
        }],
    };
    let mut eval_lit = |e: &Expr, _: usize| match e {
        Expr::Literal(l) => EvalVal::Ok(RuntimeValue::from_literal(l)),
        _ => EvalVal::Missing,
    };
    assert_eq!(
        evaluate_table(
            &slope_tbl,
            &[RuntimeValue::Quantity {
                value: frac(1, 2),
                quantity: PhysicalQuantity::Slope,
                unit: UnitOfMeasure::Ratio,
            }],
            None,
            &mut eval_lit,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Quantity {
            value: frac(1, 5),
            quantity: PhysicalQuantity::Slope,
            unit: UnitOfMeasure::Ratio,
        }))
    );

    // 2. `Cell::Formula` возвращающая несовместимую размерность -> Fail-Closed `Unit(IncompatibleQuantities)`.
    let bad_formula_tbl = SmartTable {
        id: "bad_formula_si".to_owned(),
        source_span: "Формула СИ".to_owned(),
        axes: vec![TableAxis {
            name: "k".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
        output_unit: Some(UnitOfMeasure::Meter),
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Formula(Expr::Literal(LiteralValue::Int(1))),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let mut eval_wrong_si = |_: &Expr, _: usize| {
        EvalVal::Ok(RuntimeValue::Quantity {
            value: rat(5),
            quantity: PhysicalQuantity::Time,
            unit: UnitOfMeasure::Second,
        })
    };
    assert_eq!(
        evaluate_table(
            &bad_formula_tbl,
            &[RuntimeValue::Int(1)],
            None,
            &mut eval_wrong_si,
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Time,
            to: PhysicalQuantity::Length,
        }))
    );

    // 3. Ограничение роста битности `BigRational` в цепочке `Scale` -> `RationalBitLimitExceeded`.
    let big_scale = ExactRational::from_i128(1i128 << 120);
    let big_modifiers: Vec<TableModifier> = (0..150)
        .map(|i| TableModifier {
            id: format!("s_{i}"),
            source_note: "рост".to_owned(),
            when: Expr::Literal(LiteralValue::Bool(true)),
            op: ModifierOp::Scale(big_scale.clone()),
        })
        .collect();
    let blowup_tbl = SmartTable {
        id: "bit_blowup".to_owned(),
        source_span: "Битность".to_owned(),
        axes: vec![TableAxis {
            name: "k".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(3)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: big_modifiers,
    };
    let mut eval_true = |_: &Expr, _: usize| EvalVal::Ok(RuntimeValue::Bool(true));
    assert_eq!(
        evaluate_table(&blowup_tbl, &[RuntimeValue::Int(1)], None, &mut eval_true),
        EvalVal::Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    );
}

#[test]
fn anchor_axis_key_normalizes_ontology_scope_enum_string_and_class_equivalence() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let root = graph
        .root_class_id(UpperRootKind::EnvelopeElement)
        .expect("EnvelopeElement");
    let c1 = graph
        .add_class("wall_a", "Стена А", UpperRootKind::Wall, Some(root), false)
        .expect("c1");
    let c2 = graph
        .add_class("wall_b", "Стена Б", UpperRootKind::Wall, Some(root), false)
        .expect("c2");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");

    let mut scope_ab = OntologyScope::for_class(c1);
    scope_ab.include_classes.push(c2);
    let mut scope_ba = OntologyScope::for_class(c2);
    scope_ba.include_classes.push(c1);

    // 1D-таблица: на x=0 ключ `[c1, c2]` и `Enum("I")`, на x=10 ключ `[c2, c1]` и `String("I")`.
    // `AnchorAxisKey` обязан распознать их как один срез и интерполировать без ложного `TableOverlap`.
    let tbl = SmartTable {
        id: "anchor_norm".to_owned(),
        source_span: "Якорь среза".to_owned(),
        axes: vec![
            TableAxis {
                name: "elem".to_owned(),
                domain: TableDomain::Ontology(OntologyScope::for_class(root)),
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "grade".to_owned(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "x".to_owned(),
                domain: TableDomain::RationalRange {
                    min: rat(0),
                    max: rat(10),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: None,
            },
        ],
        interpolation: InterpolationMode::Interpolate1D { axis: 2 },
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![
            TableEntry {
                keys: vec![
                    AxisKey::OntologyScope(scope_ab),
                    AxisKey::Exact(LiteralValue::Enum("I".into())),
                    AxisKey::Exact(LiteralValue::Rational(rat(0))),
                ],
                cell: CellValue::Value(LiteralValue::Int(10)),
            },
            TableEntry {
                keys: vec![
                    AxisKey::OntologyScope(scope_ba),
                    AxisKey::Exact(LiteralValue::String("I".into())),
                    AxisKey::Exact(LiteralValue::Rational(rat(10))),
                ],
                cell: CellValue::Value(LiteralValue::Int(30)),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let mut cb = no_expr;
    assert_eq!(
        evaluate_table(
            &tbl,
            &[
                RuntimeValue::Class(c1),
                RuntimeValue::Enum("I".into()),
                RuntimeValue::Rational(rat(5)),
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(20)))
    );

    // Эквивалентность `Exact(Class(c1))` и `OntologyScope::for_class(c1)` в одном срезе.
    let mut tbl_cls = tbl;
    tbl_cls.entries[0].keys[0] = AxisKey::Exact(LiteralValue::Class(c1));
    tbl_cls.entries[1].keys[0] = AxisKey::OntologyScope(OntologyScope::for_class(c1));
    assert_eq!(
        evaluate_table(
            &tbl_cls,
            &[
                RuntimeValue::Class(c1),
                RuntimeValue::Enum("I".into()),
                RuntimeValue::Rational(rat(5)),
            ],
            Some(&closure),
            &mut cb,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(20)))
    );
}

#[test]
fn base_missing_runs_modifiers_for_override_and_err_across_all_policies() {
    let make_tbl = |policy: ModifierPolicy, mods: Vec<TableModifier>| SmartTable {
        id: "base_miss".to_owned(),
        source_span: "Missing base".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Formula(Expr::Literal(LiteralValue::Int(1))),
        }],
        modifier_policy: policy,
        modifiers: mods,
    };

    // Базовая ячейка даёт `Missing`, `m1` (`when=true`) делает `OverrideCell(42)` -> `Ok(42)` во всех 3 политиках!
    let ov_mod = TableModifier {
        id: "ov".to_owned(),
        source_note: "1".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::OverrideCell(CellValue::Value(LiteralValue::Int(42))),
    };
    let mut eval_base_miss = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Bool(b)) => EvalVal::Ok(RuntimeValue::Bool(*b)),
        _ => EvalVal::Missing,
    };
    for policy in [
        ModifierPolicy::Cumulative,
        ModifierPolicy::FirstMatch,
        ModifierPolicy::BestOf(BonusDirection::Maximize),
    ] {
        let tbl = make_tbl(policy, vec![ov_mod.clone()]);
        assert_eq!(
            evaluate_table(&tbl, &[RuntimeValue::Int(1)], None, &mut eval_base_miss),
            EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(42)))
        );
    }

    // Базовая ячейка `Missing`, а `m1.when` даёт `Err(DivisionByZero)` -> `Err` доминирует над `Missing`!
    let err_mod = TableModifier {
        id: "err_w".to_owned(),
        source_note: "1".to_owned(),
        when: Expr::Literal(LiteralValue::Int(99)),
        op: ModifierOp::Scale(rat(2)),
    };
    let mut eval_base_miss_mod_err = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Int(99)) => EvalVal::Err(EvalError::DivisionByZero),
        _ => EvalVal::Missing,
    };
    for policy in [
        ModifierPolicy::Cumulative,
        ModifierPolicy::FirstMatch,
        ModifierPolicy::BestOf(BonusDirection::Minimize),
    ] {
        let tbl = make_tbl(policy, vec![err_mod.clone()]);
        assert_eq!(
            evaluate_table(
                &tbl,
                &[RuntimeValue::Int(1)],
                None,
                &mut eval_base_miss_mod_err
            ),
            EvalVal::Err(EvalError::DivisionByZero)
        );
    }
}

#[test]
fn scalar_int_piece_rational_chain_best_of_transitivity_and_formula_sort_checks() {
    // 1. Валидная таблица `ScalarInt + output_unit = Some(Piece)` с цепочкой `Scale(1/2) -> Add(1)`.
    let piece_tbl = SmartTable {
        id: "piece_chain".to_owned(),
        source_span: "Штуки".to_owned(),
        axes: vec![TableAxis {
            name: "k".to_owned(),
            domain: TableDomain::IntRange { min: 1, max: 5 },
            match_mode: AxisMatchMode::Exact,
            unit: Some(UnitOfMeasure::Piece),
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: Some(UnitOfMeasure::Piece),
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(5)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![
            TableModifier {
                id: "half".to_owned(),
                source_note: "1".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::Scale(frac(1, 2)),
            },
            TableModifier {
                id: "plus1".to_owned(),
                source_note: "2".to_owned(),
                when: Expr::Literal(LiteralValue::Bool(true)),
                op: ModifierOp::Add(rat(1)),
            },
        ],
    };
    assert!(piece_tbl.validate().is_ok());
    let mut eval_true = |_: &Expr, _: usize| EvalVal::Ok(RuntimeValue::Bool(true));
    assert_eq!(
        evaluate_table(&piece_tbl, &[RuntimeValue::Int(1)], None, &mut eval_true),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Rational(frac(7, 2))))
    );

    // 2. Транзитивность и коммутативность `BestOf`: смешать `Count` (`Piece`) и `Dimensionless` (`Ratio`)
    //    через промежуточный `Rational` невозможно НИ В КАКОМ порядке модификаторов!
    let mk_mod = |id: &str, code: i64| TableModifier {
        id: id.to_owned(),
        source_note: "1".to_owned(),
        when: Expr::Literal(LiteralValue::Bool(true)),
        op: ModifierOp::OverrideCell(CellValue::Formula(Expr::Literal(LiteralValue::Int(code)))),
    };
    let mut eval_mix = |e: &Expr, _: usize| match e {
        Expr::Literal(LiteralValue::Bool(b)) => EvalVal::Ok(RuntimeValue::Bool(*b)),
        Expr::Literal(LiteralValue::Int(1)) => EvalVal::Ok(RuntimeValue::Quantity {
            value: rat(10),
            quantity: PhysicalQuantity::Count,
            unit: UnitOfMeasure::Piece,
        }),
        Expr::Literal(LiteralValue::Int(2)) => EvalVal::Ok(RuntimeValue::Rational(rat(20))),
        _ => EvalVal::Ok(RuntimeValue::Quantity {
            value: rat(30),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Ratio,
        }),
    };
    for order in [[1, 2, 3], [1, 3, 2], [2, 1, 3], [3, 2, 1]] {
        let mut t = piece_tbl.clone();
        t.output_unit = None;
        t.modifier_policy = ModifierPolicy::BestOf(BonusDirection::Maximize);
        t.modifiers = vec![
            mk_mod("a", order[0]),
            mk_mod("b", order[1]),
            mk_mod("c", order[2]),
        ];
        // Для `ScalarInt` `Dimensionless` отклоняется сразу в `validate_runtime_output` (Fail-Closed).
        assert!(matches!(
            evaluate_table(&t, &[RuntimeValue::Int(1)], None, &mut eval_mix),
            EvalVal::Err(EvalError::TypeMismatch { .. })
        ));
    }

    // 3. Единый сорт `Percent` на точном узле `x=0` и при интерполяции `x=5` для `Formula(Rational(1/2))`.
    let pct_tbl = SmartTable {
        id: "pct_sort".to_owned(),
        source_span: "Сорт %".to_owned(),
        axes: vec![TableAxis {
            name: "x".to_owned(),
            domain: TableDomain::RationalRange {
                min: rat(0),
                max: rat(10),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Interpolate,
            unit: None,
        }],
        interpolation: InterpolationMode::Interpolate1D { axis: 0 },
        output_type: PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Dimensionless,
            canonical_unit: UnitOfMeasure::Ratio,
        },
        output_unit: Some(UnitOfMeasure::Percent),
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(0)))],
                cell: CellValue::Formula(Expr::Literal(LiteralValue::Rational(frac(1, 2)))),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Rational(rat(10)))],
                cell: CellValue::Value(LiteralValue::Rational(rat(100))),
            },
        ],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let mut eval_lit = |e: &Expr, _: usize| match e {
        Expr::Literal(l) => EvalVal::Ok(RuntimeValue::from_literal(l)),
        _ => EvalVal::Missing,
    };
    assert_eq!(
        evaluate_table(
            &pct_tbl,
            &[RuntimeValue::Rational(rat(0))],
            None,
            &mut eval_lit
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Quantity {
            value: rat(50),
            quantity: PhysicalQuantity::Dimensionless,
            unit: UnitOfMeasure::Percent,
        }))
    );

    // 4. `Cell::Formula` возвращающая `Bool` для числовой таблицы -> Fail-Closed `TypeMismatch`.
    let mut eval_bool = |_: &Expr, _: usize| EvalVal::Ok(RuntimeValue::Bool(true));
    assert!(matches!(
        evaluate_table(
            &pct_tbl,
            &[RuntimeValue::Rational(rat(0))],
            None,
            &mut eval_bool
        ),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));

    // 5. Лимит битности `BigRational` в 1D-интерполяции -> `RationalBitLimitExceeded`.
    let huge_base = ExactRational::from_i128(1i128 << 120);
    let mut huge = huge_base.clone();
    for _ in 0..140 {
        huge = &huge * &huge_base;
    }
    let res_interp =
        normacore_dsl::tables::interp::interpolate_1d(&rat(5), &rat(0), &rat(10), &huge, &rat(0));
    assert_eq!(
        res_interp,
        Err(EvalError::RationalBitLimitExceeded {
            max_bits: MAX_MODIFIER_RATIONAL_BITS,
        })
    );

    // 6. `Count` (`Piece`) не смешивается с безразмерной `RationalRange`-осью (`unit = None`),
    //    а `Formula(Quantity(5, Count, Piece))` на `ScalarInt` канонизуется в `RuntimeValue::Int(5)`.
    assert!(matches!(
        evaluate_table(
            &pct_tbl,
            &[RuntimeValue::Quantity {
                value: rat(5),
                quantity: PhysicalQuantity::Count,
                unit: UnitOfMeasure::Piece,
            }],
            None,
            &mut eval_lit,
        ),
        EvalVal::Err(EvalError::TypeMismatch { .. })
    ));
    let mut scalar_int_formula = piece_tbl;
    scalar_int_formula.modifiers.clear();
    scalar_int_formula.entries[0].cell = CellValue::Formula(Expr::Literal(LiteralValue::Int(1)));
    let mut eval_5_pieces = |_: &Expr, _: usize| {
        EvalVal::Ok(RuntimeValue::Quantity {
            value: rat(5),
            quantity: PhysicalQuantity::Count,
            unit: UnitOfMeasure::Piece,
        })
    };
    assert_eq!(
        evaluate_table(
            &scalar_int_formula,
            &[RuntimeValue::Int(1)],
            None,
            &mut eval_5_pieces,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(5)))
    );

    // 7. Повреждённый `Quantity { Dimensionless, Celsius }` на безразмерной оси (`unit = None`)
    //    обязан отклоняться Fail-Closed (`IncompatibleQuantities`), а не сдвигаться на +273.15!
    assert_eq!(
        evaluate_table(
            &pct_tbl,
            &[RuntimeValue::Quantity {
                value: rat(5),
                quantity: PhysicalQuantity::Dimensionless,
                unit: UnitOfMeasure::Celsius,
            }],
            None,
            &mut eval_lit,
        ),
        EvalVal::Err(EvalError::Unit(UnitError::IncompatibleQuantities {
            from: PhysicalQuantity::Dimensionless,
            to: PhysicalQuantity::Temperature,
        }))
    );

    // 8. `OntologyScope` с 500 несортированными классами пропорционально списывает `EvalBudget`
    //    и сравнивается без heap-аллокаций (стековая маска `[u64; 8]` с дублями).
    let graph = OntologyGraph::with_upper_ontology();
    let root = graph
        .root_class_id(UpperRootKind::EnvelopeElement)
        .expect("root");
    let closure = OntologyClosure::build_from_graph(&graph).expect("closure");
    let classes: Vec<normacore_core::ClassId> = (0u32..500)
        .map(|i| normacore_core::ClassId(10_000 + i))
        .collect();
    let mut scope_fwd = OntologyScope::for_class(root);
    scope_fwd.include_classes.extend_from_slice(&classes);
    let mut scope_rev = OntologyScope::for_class(root);
    scope_rev
        .include_classes
        .extend(classes.iter().rev().copied());
    scope_rev.include_classes.push(root);
    let ont_entries: Vec<TableEntry> = (0i64..20)
        .map(|i| TableEntry {
            keys: vec![
                AxisKey::OntologyScope(if i % 2 == 0 {
                    scope_fwd.clone()
                } else {
                    scope_rev.clone()
                }),
                AxisKey::Exact(LiteralValue::Rational(rat(i))),
            ],
            cell: CellValue::Value(LiteralValue::Int(i * 10)),
        })
        .collect();
    let ont_tbl = SmartTable {
        id: "ont_budget".to_owned(),
        source_span: "Онтологический бюджет".to_owned(),
        axes: vec![
            TableAxis {
                name: "elem".to_owned(),
                domain: TableDomain::Ontology(OntologyScope::for_class(root)),
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "x".to_owned(),
                domain: TableDomain::RationalRange {
                    min: rat(0),
                    max: rat(20),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: None,
            },
        ],
        interpolation: InterpolationMode::Interpolate1D { axis: 1 },
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: ont_entries,
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let mut no_b = |_: &Expr, _: usize, _: &mut EvalBudget| EvalVal::Missing;
    let mut tiny = EvalBudget::new(20);
    assert_eq!(
        evaluate_table_with_budget(
            &ont_tbl,
            &[
                RuntimeValue::Class(root),
                RuntimeValue::Rational(frac(1, 2))
            ],
            Some(&closure),
            &mut no_b,
            0,
            &mut tiny,
        ),
        EvalVal::Err(EvalError::EvalBudgetExceeded { limit: 20 })
    );
    let mut ample = EvalBudget::new(1_000);
    assert_eq!(
        evaluate_table_with_budget(
            &ont_tbl,
            &[
                RuntimeValue::Class(root),
                RuntimeValue::Rational(frac(1, 2))
            ],
            Some(&closure),
            &mut no_b,
            0,
            &mut ample,
        ),
        EvalVal::Ok(TableEvalOutcome::Value(RuntimeValue::Int(5)))
    );
}
