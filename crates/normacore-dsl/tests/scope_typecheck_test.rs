//! Комплексные интеграционные и `proptest`-тесты для:
//! - валидации текстовых полей и идентификаторов `RulePackageIr`/`RuleIr`/`DerivedPropertyDef`,
//! - 4-уровневого слияния областей `merge_scopes` и `extract_selector_predicates`,
//! - стратификации `stratify_derived` (включая `proptest` на произвольных DAG),
//! - статического тайпчекера `typecheck_package` (все 12 пар `SI_MUL_RULES`, аффинная `Temperature`,
//!   `FireRating`, `SmartTables`, агрегаты, онтология) и вывода `infer_rule_profile`.

#![allow(clippy::expect_used)]

use std::collections::HashMap;

use normacore_core::{
    Cardinality, ClassId, DeonticModality, ExactRational, FireResistanceRating, Jurisdiction,
    JurisdictionProfile, LifecycleScope, NormDate, OntologyClosure, OntologyGraph, OntologyScope,
    PhysicalQuantity, PropId, PropertyDefinition, PropertyType, RelationId, RoleId, RoundMode,
    StructFieldDef, UnitOfMeasure, UpperRoleKind, UpperRootKind,
};
use normacore_dsl::{
    AggregateOp, AggregationScope, AlternativeCompliance, AxisKey, AxisMatchMode, BinaryOp,
    CORE_IR_SCHEMA_VERSION, CellValue, ChapterScope, ClauseScope, ClauseVerifiability,
    DecidabilityProfile, DerivedPropertyDef, DocumentMeta, DocumentScope, Expr, ExprType,
    InterpolationMode, IrValidationError, LiteralValue, MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG,
    MAX_EXPR_DEPTH, MAX_IN_SET_ITEMS, MAX_SCOPE_ITEMS, MAX_SELECTOR_PREDICATES, MAX_TEXT_FIELD_LEN,
    MandatoryLevel, ModifierOp, ModifierPolicy, PartialRegulatoryScope, RegulatoryScope, RuleBody,
    RuleIr, RulePackageIr, RuleScopeOverride, RuleSelector, ScopeError, SelectorCmpOp,
    SelectorPredicate, SimplicialDiagonal, SmartTable, SpatialLocality, SpatialPredicateKind,
    TableAxis, TableCmpOp, TableDomain, TableEntry, TableModifier, TypeError, UnaryOp,
    extract_selector_predicates, infer_rule_profile, merge_scopes, stratify_derived,
    typecheck_package,
};
use proptest::prelude::*;

/// Тестовая фикстура с полной `Upper Ontology`, подклассами, ролями, связями и свойствами `SI`.
struct TestEnv {
    graph: OntologyGraph,
    closure: OntologyClosure,
    building: ClassId,
    structure: ClassId,
    wall: ClassId,
    ext_wall: ClassId,
    int_wall: ClassId,
    door: ClassId,
    space: ClassId,
    role_external: RoleId,
    role_internal: RoleId,
    role_escape: RoleId,
    role_escape_child: RoleId,
    rel_func: RelationId,
    rel_many: RelationId,
    props: SiProps,
}

/// Набор идентификаторов свойств всех размерностей `SI` и базовых типов для тестов тайпчекера.
#[derive(Clone, Copy)]
struct SiProps {
    length: PropId,
    width: PropId,
    area: PropId,
    volume: PropId,
    velocity: PropId,
    flow_rate: PropId,
    pressure: PropId,
    force: PropId,
    occ_density: PropId,
    count_qty: PropId,
    density: PropId,
    mass: PropId,
    time: PropId,
    power: PropId,
    energy: PropId,
    therm_cond: PropId,
    therm_res: PropId,
    therm_trans: PropId,
    dimless: PropId,
    slope: PropId,
    temp_a: PropId,
    temp_b: PropId,
    temp_delta: PropId,
    int_prop: PropId,
    bool_prop: PropId,
    bool_prop2: PropId,
    enum_prop: PropId,
    fire_prop: PropId,
    date_prop: PropId,
}

/// Создаёт `NormDate` без шаблонного кода в тестах.
fn d(y: u16, m: u8, day: u8) -> NormDate {
    NormDate::new(y, m, day).expect("валидная дата")
}

/// Создаёт скалярный тип физической величины `ScalarQuantity` с канонической единицей.
const fn qty_ty(q: PhysicalQuantity) -> PropertyType {
    PropertyType::ScalarQuantity {
        quantity: q,
        canonical_unit: q.canonical_unit(),
    }
}

/// Добавляет производное свойство (`is_derived = true`) в `OntologyGraph` с явным `PropId`.
fn add_derived_prop(
    graph: &mut OntologyGraph,
    raw_id: u32,
    code: &str,
    vt: PropertyType,
) -> PropId {
    let id = PropId(raw_id);
    graph.add_property_unchecked(PropertyDefinition {
        id,
        code: code.to_owned(),
        label_ru: code.to_owned(),
        value_type: vt,
        measurement_method: None,
        jurisdiction_profile: JurisdictionProfile::Global,
        owner_class: None,
        is_derived: true,
        external_uris: vec![],
        deprecated: false,
    });
    id
}

impl TestEnv {
    /// Инициализирует богатый тестовый граф `OntologyGraph` и его `OntologyClosure`.
    fn new() -> Self {
        use PhysicalQuantity as Q;
        let mut graph = OntologyGraph::with_upper_ontology();
        let building = graph
            .root_class_id(UpperRootKind::Building)
            .expect("Building");
        let structure = graph
            .root_class_id(UpperRootKind::Structure)
            .expect("Structure");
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

        let role_external = graph
            .root_role_id(UpperRoleKind::External)
            .expect("External");
        let role_internal = graph
            .root_role_id(UpperRoleKind::Internal)
            .expect("Internal");
        let role_escape = graph
            .root_role_id(UpperRoleKind::EscapeRoute)
            .expect("EscapeRoute");
        let role_escape_child = graph
            .add_role(
                "PrimaryEscapeRoute",
                "Основной путь эвакуации",
                vec![role_escape],
                OntologyScope::for_class(space),
            )
            .expect("subrole");

        let rel_func = graph
            .add_relation(
                "located_in_space",
                "Расположен в помещении",
                OntologyScope::for_class(door),
                OntologyScope::for_class(space),
                Cardinality::new(0, Some(1)),
                None,
            )
            .expect("rel_func");
        let rel_many = graph
            .add_relation(
                "bounded_by_walls",
                "Ограничено стенами",
                OntologyScope::for_class(space),
                OntologyScope::for_class(wall),
                Cardinality::new(0, None),
                None,
            )
            .expect("rel_many");

        let std_p = graph.standard_props().expect("StandardProps");
        let mut add_p = |code: &str, vt: PropertyType| -> PropId {
            graph
                .add_property(code, code, vt, None, JurisdictionProfile::Global, None)
                .expect("add_property")
        };
        let props = SiProps {
            length: std_p.length,
            width: std_p.clear_width,
            area: std_p.area,
            volume: add_p("volume", qty_ty(Q::Volume)),
            velocity: add_p("velocity", qty_ty(Q::Velocity)),
            flow_rate: add_p("flow_rate", qty_ty(Q::VolumeFlowRate)),
            pressure: add_p("pressure", qty_ty(Q::Pressure)),
            force: add_p("force", qty_ty(Q::Force)),
            occ_density: add_p("occ_density", qty_ty(Q::OccupantDensity)),
            count_qty: add_p("count_qty", qty_ty(Q::Count)),
            density: add_p("density", qty_ty(Q::Density)),
            mass: add_p("mass", qty_ty(Q::Mass)),
            time: add_p("time", qty_ty(Q::Time)),
            power: add_p("power", qty_ty(Q::Power)),
            energy: add_p("energy", qty_ty(Q::Energy)),
            therm_cond: add_p("therm_cond", qty_ty(Q::ThermalConductivity)),
            therm_res: add_p("therm_res", qty_ty(Q::ThermalResistance)),
            therm_trans: add_p("therm_trans", qty_ty(Q::ThermalTransmittance)),
            dimless: add_p("dimless", qty_ty(Q::Dimensionless)),
            slope: std_p.slope,
            temp_a: add_p("temp_a", qty_ty(Q::Temperature)),
            temp_b: add_p("temp_b", qty_ty(Q::Temperature)),
            temp_delta: add_p("temp_delta", qty_ty(Q::TemperatureDelta)),
            int_prop: std_p.floor_index,
            bool_prop: add_p("has_sprinklers", PropertyType::ScalarBool),
            bool_prop2: add_p("is_ventilated", PropertyType::ScalarBool),
            enum_prop: add_p(
                "fire_degree",
                PropertyType::ScalarEnum {
                    allowed_values: vec!["I".into(), "II".into(), "III".into()],
                },
            ),
            fire_prop: add_p("fire_rating", PropertyType::FireRating),
            date_prop: add_p("commission_date", PropertyType::ScalarDate),
        };
        let closure = graph.build_closure().expect("closure");
        Self {
            graph,
            closure,
            building,
            structure,
            wall,
            ext_wall,
            int_wall,
            door,
            space,
            role_external,
            role_internal,
            role_escape,
            role_escape_child,
            rel_func,
            rel_many,
            props,
        }
    }

    /// Возвращает базовую регуляторную область для тестов.
    fn base_reg() -> RegulatoryScope {
        RegulatoryScope {
            jurisdiction: Jurisdiction::Eaeu,
            mandatory_level: MandatoryLevel::Mandatory,
            lifecycle_scope: vec![LifecycleScope::NewBuild, LifecycleScope::Reconstruction],
            effective_from: Some(d(2020, 1, 1)),
            effective_until: Some(d(2030, 12, 31)),
        }
    }

    /// Создаёт валидное правило `RuleIr` с заданным телом `body`.
    fn make_rule(&self, id: &str, body: RuleBody) -> RuleIr {
        RuleIr {
            id: id.to_owned(),
            clause_id: "5.1.1".to_owned(),
            source_span: "СН 2.02.05-2020 п. 5.1.1".to_owned(),
            authority_rank: 10,
            overrides: vec![],
            verifiability: ClauseVerifiability::ExecutableNative,
            modality: DeonticModality::Must,
            profile: DecidabilityProfile::DecidableLinear,
            selector: RuleSelector {
                facility_scope: Some(OntologyScope::for_class(self.building)),
                subject_scope: OntologyScope::for_class(self.wall),
                regulatory_scope: Self::base_reg(),
                context_predicates: vec![],
            },
            context: None,
            exclude_when: None,
            body,
        }
    }

    /// Создаёт валидный пакет `RulePackageIr` с заданными производными, таблицами и правилами.
    fn make_pkg(
        &self,
        derived_properties: Vec<DerivedPropertyDef>,
        tables: Vec<SmartTable>,
        rules: Vec<RuleIr>,
    ) -> RulePackageIr {
        RulePackageIr {
            schema_version: CORE_IR_SCHEMA_VERSION,
            document: DocumentMeta {
                doc_id: "sn-2-02-05".to_owned(),
                code: "СН 2.02.05-2020".to_owned(),
                title_ru: "Пожарная безопасность зданий и сооружений".to_owned(),
                references: vec!["ГОСТ 30247.0".to_owned()],
            },
            document_scope: DocumentScope {
                regulatory: Self::base_reg(),
                facility_scope: Some(OntologyScope::for_class(self.building)),
                subject_scope: Some(OntologyScope::for_class(self.wall)),
            },
            derived_properties,
            tables,
            rules,
        }
    }

    /// Создаёт простую таблицу `SmartTable` (1 ось `IntRange 1..=10 -> ScalarInt`).
    fn simple_int_table(id: &str, cell: CellValue) -> SmartTable {
        SmartTable {
            id: id.to_owned(),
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
                cell,
            }],
            modifier_policy: ModifierPolicy::Cumulative,
            modifiers: vec![],
        }
    }

    /// Создаёт таблицу с `output_type: PropertyType::Range(Length, Meter)`.
    fn range_length_table(id: &str) -> SmartTable {
        SmartTable {
            id: id.to_owned(),
            source_span: "Табл. R".to_owned(),
            axes: vec![TableAxis {
                name: "x".to_owned(),
                domain: TableDomain::IntRange { min: 1, max: 10 },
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
                keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
                cell: CellValue::Range {
                    min: ExactRational::from_i64(1),
                    max: ExactRational::from_i64(5),
                    unit: Some(UnitOfMeasure::Meter),
                },
            }],
            modifier_policy: ModifierPolicy::Cumulative,
            modifiers: vec![],
        }
    }
}

/// Удобный конструктор бинарного узла `Expr::Binary`.
fn bin(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

/// Удобный конструктор утверждения `RuleBody::Assertion`.
fn assert_body(target: Expr) -> RuleBody {
    RuleBody::Assertion {
        target,
        alternatives: AlternativeCompliance::default(),
    }
}

/// Возвращает `PropId` свойства `TestEnv` по размерности `PhysicalQuantity`.
const fn prop_of_qty(p: &SiProps, q: PhysicalQuantity) -> PropId {
    use PhysicalQuantity as Q;
    match q {
        Q::Length => p.length,
        Q::Area => p.area,
        Q::Volume => p.volume,
        Q::Velocity => p.velocity,
        Q::VolumeFlowRate => p.flow_rate,
        Q::Pressure => p.pressure,
        Q::Force => p.force,
        Q::OccupantDensity => p.occ_density,
        Q::Count => p.count_qty,
        Q::Density => p.density,
        Q::Mass => p.mass,
        Q::Time => p.time,
        Q::Power => p.power,
        Q::Energy => p.energy,
        Q::ThermalConductivity => p.therm_cond,
        Q::ThermalResistance => p.therm_res,
        Q::ThermalTransmittance => p.therm_trans,
        Q::Dimensionless => p.dimless,
        _ => p.slope,
    }
}

// ============================================================================
// Группа A: валидация текстовых полей `ir/rule.rs`, `ir/scope.rs` и JSON Schema
// ============================================================================

#[test]
fn rule_package_validates_document_text_fields_and_references() {
    let env = TestEnv::new();
    let base = env.make_pkg(vec![], vec![], vec![]);
    assert!(base.validate_ir().is_ok());

    let mut bad_code = base.clone();
    bad_code.document.code = "СН\n1.0".to_owned();
    assert!(matches!(
        bad_code.validate_ir(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "document.code"
        })
    ));

    let mut bad_title = base.clone();
    bad_title.document.title_ru = "а".repeat(MAX_TEXT_FIELD_LEN + 1);
    assert!(matches!(
        bad_title.validate_ir(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "document.title_ru"
        })
    ));

    let mut bad_ref = base;
    bad_ref.document.references.push("ГОСТ\r123".to_owned());
    assert!(matches!(
        bad_ref.validate_ir(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "document.references"
        })
    ));
}

#[test]
fn rule_validates_source_span_and_overrides_identifiers() {
    let env = TestEnv::new();
    let mut bad_span = env.make_rule("r1", assert_body(Expr::Literal(LiteralValue::Bool(true))));
    bad_span.source_span = "п. 5.1\nинъекция".to_owned();
    assert!(matches!(
        bad_span.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "rule.source_span"
        })
    ));

    let mut bad_override =
        env.make_rule("r1", assert_body(Expr::Literal(LiteralValue::Bool(true))));
    bad_override.overrides.push("   ".to_owned());
    assert!(matches!(
        bad_override.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "rule.overrides"
        })
    ));
}

#[test]
fn derived_validates_source_span_text() {
    let env = TestEnv::new();
    let def = DerivedPropertyDef {
        prop_id: PropId(1000),
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "формула\r\n1".to_owned(),
    };
    assert!(matches!(
        def.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "derived.source_span"
        })
    ));
}

#[test]
fn manual_check_validates_instruction_and_evidence_text() {
    let env = TestEnv::new();
    let bad_instr = env.make_rule(
        "m1",
        RuleBody::ManualCheck {
            instruction_ru: "Проверить\nакт".to_owned(),
            required_evidence: vec!["Акт испытаний".to_owned()],
        },
    );
    assert!(matches!(
        bad_instr.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "manual_check.instruction_ru"
        })
    ));

    let bad_ev = env.make_rule(
        "m2",
        RuleBody::ManualCheck {
            instruction_ru: "Проверить сертификат".to_owned(),
            required_evidence: vec!["x".repeat(MAX_TEXT_FIELD_LEN + 1)],
        },
    );
    assert!(matches!(
        bad_ev.validate(),
        Err(IrValidationError::InvalidIdentifier {
            kind: "manual_check.required_evidence"
        })
    ));
}

#[test]
fn selector_pushdown_rejects_string_literal_on_scalar_enum() {
    let env = TestEnv::new();
    let sel_enum = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(env.wall),
        regulatory_scope: TestEnv::base_reg(),
        context_predicates: vec![SelectorPredicate::PropEq {
            prop: env.props.enum_prop,
            value: LiteralValue::Enum("I".to_owned()),
        }],
    };
    assert!(sel_enum.is_pushdown_safe(&env.graph, &[]));

    // `LiteralValue::String` на `ScalarEnum` вызывает `Err` в `eval_cmp` — pushdown запрещён.
    let sel_str = RuleSelector {
        context_predicates: vec![SelectorPredicate::PropEq {
            prop: env.props.enum_prop,
            value: LiteralValue::String("I".to_owned()),
        }],
        ..sel_enum
    };
    assert!(!sel_str.is_pushdown_safe(&env.graph, &[]));
}

#[test]
fn rule_package_json_schema_has_no_raw_leak() {
    let schema = serde_json::to_string(&schemars::schema_for!(RulePackageIr)).expect("schema");
    assert!(!schema.contains("RawRulePackageIr"));
    assert!(!schema.contains("RawRuleIr"));
    assert!(!schema.contains("RawDerivedPropertyDef"));
    assert!(!schema.contains("RawRuleSelector"));
}

// ============================================================================
// Группа B: 4-уровневый `merge_scopes`
// ============================================================================

#[test]
fn merge_scopes_four_level_narrowing_success() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: Some(OntologyScope::for_class(env.building)),
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let chapter = ChapterScope {
        regulatory: PartialRegulatoryScope {
            jurisdiction: Some(Jurisdiction::By),
            mandatory_level: Some(MandatoryLevel::Voluntary),
            lifecycle_scope: Some(vec![LifecycleScope::NewBuild]),
            effective_from: Some(d(2021, 6, 1)),
            effective_until: None,
        },
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.ext_wall],
            include_subclasses: true,
            required_roles: vec![env.role_external],
            ..OntologyScope::default()
        }),
    };
    let clause = ClauseScope {
        regulatory: PartialRegulatoryScope {
            effective_until: Some(d(2028, 1, 1)),
            ..PartialRegulatoryScope::default()
        },
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            excluded_roles: vec![env.role_internal],
            ..OntologyScope::default()
        }),
    };
    let rule = RuleScopeOverride {
        regulatory: PartialRegulatoryScope {
            effective_from: Some(d(2022, 1, 1)),
            ..PartialRegulatoryScope::default()
        },
        facility_scope: None,
        subject_scope: None,
    };

    let merged = merge_scopes(
        &doc,
        Some(&chapter),
        Some(&clause),
        Some(&rule),
        &env.closure,
    )
    .expect("успешное 4-уровневое сужение");
    assert_eq!(merged.regulatory.jurisdiction, Jurisdiction::By);
    assert_eq!(merged.regulatory.mandatory_level, MandatoryLevel::Voluntary);
    assert_eq!(
        merged.regulatory.lifecycle_scope,
        vec![LifecycleScope::NewBuild]
    );
    assert_eq!(merged.regulatory.effective_from, Some(d(2022, 1, 1)));
    assert_eq!(merged.regulatory.effective_until, Some(d(2028, 1, 1)));
    assert_eq!(merged.subject_scope.include_classes, vec![env.ext_wall]);
    assert_eq!(merged.subject_scope.required_roles, vec![env.role_external]);
    assert_eq!(merged.subject_scope.excluded_roles, vec![env.role_internal]);
}

#[test]
fn merge_scopes_eaeu_narrows_to_by_and_ru() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch = ChapterScope {
        regulatory: PartialRegulatoryScope {
            jurisdiction: Some(Jurisdiction::By),
            ..PartialRegulatoryScope::default()
        },
        ..ChapterScope::default()
    };
    let cl = ClauseScope {
        regulatory: PartialRegulatoryScope {
            jurisdiction: Some(Jurisdiction::Eaeu),
            ..PartialRegulatoryScope::default()
        },
        ..ClauseScope::default()
    };
    let m = merge_scopes(&doc, Some(&ch), Some(&cl), None, &env.closure).expect("By");
    assert_eq!(m.regulatory.jurisdiction, Jurisdiction::By);
}

#[test]
fn merge_scopes_jurisdiction_conflict_by_vs_ru() {
    let env = TestEnv::new();
    let mut reg = TestEnv::base_reg();
    reg.jurisdiction = Jurisdiction::By;
    let doc = DocumentScope {
        regulatory: reg,
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch = ChapterScope {
        regulatory: PartialRegulatoryScope {
            jurisdiction: Some(Jurisdiction::Ru),
            ..PartialRegulatoryScope::default()
        },
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch), None, None, &env.closure),
        Err(ScopeError::IncompatibleJurisdiction {
            parent: Jurisdiction::By,
            child: Jurisdiction::Ru,
        })
    );
}

#[test]
fn merge_scopes_empty_lifecycle_intersection() {
    let env = TestEnv::new();
    let mut reg = TestEnv::base_reg();
    reg.lifecycle_scope = vec![LifecycleScope::NewBuild];
    let doc = DocumentScope {
        regulatory: reg,
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch = ChapterScope {
        regulatory: PartialRegulatoryScope {
            lifecycle_scope: Some(vec![LifecycleScope::Overhaul]),
            ..PartialRegulatoryScope::default()
        },
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch), None, None, &env.closure),
        Err(ScopeError::EmptyLifecycleIntersection)
    );
}

#[test]
fn merge_scopes_empty_effective_window_from_gt_until() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch = ChapterScope {
        regulatory: PartialRegulatoryScope {
            effective_from: Some(d(2026, 1, 1)),
            ..PartialRegulatoryScope::default()
        },
        ..ChapterScope::default()
    };
    let cl = ClauseScope {
        regulatory: PartialRegulatoryScope {
            effective_until: Some(d(2025, 12, 31)),
            ..PartialRegulatoryScope::default()
        },
        ..ClauseScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch), Some(&cl), None, &env.closure),
        Err(ScopeError::EmptyEffectiveWindow {
            from: d(2026, 1, 1),
            until: d(2025, 12, 31),
        })
    );
}

#[test]
fn merge_scopes_disjoint_roles_conflict() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.wall],
            include_subclasses: true,
            required_roles: vec![env.role_external],
            ..OntologyScope::default()
        }),
    };
    let ov = RuleScopeOverride {
        subject_scope: Some(OntologyScope {
            required_roles: vec![env.role_internal],
            ..OntologyScope::default()
        }),
        ..RuleScopeOverride::default()
    };
    assert!(matches!(
        merge_scopes(&doc, None, None, Some(&ov), &env.closure),
        Err(ScopeError::ConflictingRoles { .. })
    ));
}

#[test]
fn merge_scopes_role_hierarchy_required_subrole_vs_excluded_parent() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.space],
            include_subclasses: true,
            excluded_roles: vec![env.role_escape],
            ..OntologyScope::default()
        }),
    };
    let ch = ChapterScope {
        subject_scope: Some(OntologyScope {
            required_roles: vec![env.role_escape_child],
            ..OntologyScope::default()
        }),
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch), None, None, &env.closure),
        Err(ScopeError::ConflictingRoles {
            left: env.role_escape_child,
            right: env.role_escape,
        })
    );
}

#[test]
fn merge_scopes_unknown_required_role() {
    let env = TestEnv::new();
    let ghost = RoleId(9999);
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.wall],
            include_subclasses: true,
            required_roles: vec![ghost],
            ..OntologyScope::default()
        }),
    };
    assert_eq!(
        merge_scopes(&doc, None, None, None, &env.closure),
        Err(ScopeError::UnknownRole(ghost))
    );
}

#[test]
fn merge_scopes_unknown_excluded_role() {
    let env = TestEnv::new();
    let ghost = RoleId(8888);
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.wall],
            include_subclasses: true,
            excluded_roles: vec![ghost],
            ..OntologyScope::default()
        }),
    };
    assert_eq!(
        merge_scopes(&doc, None, None, None, &env.closure),
        Err(ScopeError::UnknownRole(ghost))
    );
}

#[test]
fn merge_scopes_unknown_include_and_exclude_class() {
    let env = TestEnv::new();
    let ghost = ClassId(7777);
    let doc_inc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(ghost)),
    };
    assert_eq!(
        merge_scopes(&doc_inc, None, None, None, &env.closure),
        Err(ScopeError::UnknownClass(ghost))
    );

    let doc_ok = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch_exc = ChapterScope {
        subject_scope: Some(OntologyScope {
            exclude_classes: vec![ghost],
            ..OntologyScope::default()
        }),
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc_ok, Some(&ch_exc), None, None, &env.closure),
        Err(ScopeError::UnknownClass(ghost))
    );
}

#[test]
fn merge_scopes_empty_class_intersection_disjoint_roots() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch = ChapterScope {
        subject_scope: Some(OntologyScope::for_class(env.door)),
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch), None, None, &env.closure),
        Err(ScopeError::EmptyClassIntersection)
    );
}

#[test]
fn merge_scopes_empty_class_after_exclude_same_class() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.ext_wall],
            exclude_classes: vec![env.ext_wall],
            include_subclasses: true,
            ..OntologyScope::default()
        }),
    };
    assert_eq!(
        merge_scopes(&doc, None, None, None, &env.closure),
        Err(ScopeError::EmptyClassIntersection)
    );
}

#[test]
fn merge_scopes_missing_subject_scope() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: Some(OntologyScope::for_class(env.building)),
        subject_scope: None,
    };
    assert_eq!(
        merge_scopes(&doc, None, None, None, &env.closure),
        Err(ScopeError::MissingSubjectScope)
    );
}

#[test]
fn merge_scopes_empty_facility_scope_intersection() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: Some(OntologyScope::for_class(env.building)),
        subject_scope: Some(OntologyScope::for_class(env.wall)),
    };
    let ch = ChapterScope {
        facility_scope: Some(OntologyScope::for_class(env.structure)),
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch), None, None, &env.closure),
        Err(ScopeError::EmptyClassIntersection)
    );
}

// ============================================================================
// Группа C: `extract_selector_predicates`
// ============================================================================

#[test]
fn extract_predicates_conjunction_and_flipped_comparisons() {
    let p_area = PropId(1);
    let p_len = PropId(2);
    let lit = |v| Expr::Literal(LiteralValue::Int(v));
    let e1 = bin(BinaryOp::Le, lit(50), Expr::SelfProp(p_area)); // 50 <= area -> area >= 50
    let e2 = bin(BinaryOp::Lt, lit(10), Expr::SelfProp(p_len)); // 10 < len -> len > 10
    let e3 = bin(BinaryOp::Gt, lit(100), Expr::SelfProp(p_area)); // 100 > area -> area < 100
    let e4 = bin(BinaryOp::Ge, lit(20), Expr::SelfProp(p_len)); // 20 >= len -> len <= 20
    let conj = bin(
        BinaryOp::And,
        bin(BinaryOp::And, e1, e2),
        bin(BinaryOp::And, e3, e4),
    );

    let preds = extract_selector_predicates(&conj);
    assert_eq!(
        preds,
        vec![
            SelectorPredicate::PropCmp {
                prop: p_area,
                op: SelectorCmpOp::Ge,
                value: LiteralValue::Int(50),
            },
            SelectorPredicate::PropCmp {
                prop: p_len,
                op: SelectorCmpOp::Gt,
                value: LiteralValue::Int(10),
            },
            SelectorPredicate::PropCmp {
                prop: p_area,
                op: SelectorCmpOp::Lt,
                value: LiteralValue::Int(100),
            },
            SelectorPredicate::PropCmp {
                prop: p_len,
                op: SelectorCmpOp::Le,
                value: LiteralValue::Int(20),
            },
        ]
    );
}

#[test]
fn extract_predicates_eq_and_neq_both_orientations() {
    let p = PropId(7);
    let expr = bin(
        BinaryOp::And,
        bin(
            BinaryOp::Eq,
            Expr::SelfProp(p),
            Expr::Literal(LiteralValue::Int(1)),
        ),
        bin(
            BinaryOp::Neq,
            Expr::Literal(LiteralValue::Int(2)),
            Expr::SelfProp(p),
        ),
    );
    assert_eq!(
        extract_selector_predicates(&expr),
        vec![
            SelectorPredicate::PropEq {
                prop: p,
                value: LiteralValue::Int(1)
            },
            SelectorPredicate::PropNeq {
                prop: p,
                value: LiteralValue::Int(2)
            },
        ]
    );
}

#[test]
fn extract_predicates_in_range_and_in_set() {
    let p1 = PropId(3);
    let p2 = PropId(4);
    let r = Expr::InRange {
        expr: Box::new(Expr::SelfProp(p1)),
        min: Box::new(Expr::Literal(LiteralValue::Int(1))),
        max: Box::new(Expr::Literal(LiteralValue::Int(10))),
        inclusive_min: true,
        inclusive_max: false,
    };
    let s = Expr::InSet {
        expr: Box::new(Expr::SelfProp(p2)),
        values: vec![
            LiteralValue::Enum("I".into()),
            LiteralValue::Enum("II".into()),
        ],
    };
    let preds = extract_selector_predicates(&bin(BinaryOp::And, r, s));
    assert_eq!(
        preds,
        vec![
            SelectorPredicate::PropRange {
                prop: p1,
                min: LiteralValue::Int(1),
                max: LiteralValue::Int(10),
                inclusive_min: true,
                inclusive_max: false,
            },
            SelectorPredicate::PropIn {
                prop: p2,
                values: vec![
                    LiteralValue::Enum("I".into()),
                    LiteralValue::Enum("II".into())
                ],
            },
        ]
    );
}

#[test]
fn extract_predicates_bool_self_prop_and_not_self_prop() {
    let p1 = PropId(11);
    let p2 = PropId(12);
    let expr = bin(
        BinaryOp::And,
        Expr::SelfProp(p1),
        Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(Expr::SelfProp(p2)),
        },
    );
    assert_eq!(
        extract_selector_predicates(&expr),
        vec![
            SelectorPredicate::PropBool {
                prop: p1,
                expected: true
            },
            SelectorPredicate::PropBool {
                prop: p2,
                expected: false
            },
        ]
    );
}

#[test]
fn extract_predicates_skips_complex_or_and_arithmetic_safely() {
    let p1 = PropId(1);
    let p2 = PropId(2);
    let p3 = PropId(3);
    let or_branch = bin(BinaryOp::Or, Expr::SelfProp(p1), Expr::SelfProp(p2));
    let arith = bin(
        BinaryOp::Gt,
        bin(
            BinaryOp::Add,
            Expr::SelfProp(p1),
            Expr::Literal(LiteralValue::Int(1)),
        ),
        Expr::Literal(LiteralValue::Int(5)),
    );
    let full = bin(
        BinaryOp::And,
        or_branch,
        bin(BinaryOp::And, arith, Expr::SelfProp(p3)),
    );
    assert_eq!(
        extract_selector_predicates(&full),
        vec![SelectorPredicate::PropBool {
            prop: p3,
            expected: true
        }]
    );
}

#[test]
fn extract_predicates_respects_max_selector_predicates_limit() {
    fn fold_balanced(xs: &[Expr]) -> Expr {
        if xs.len() == 1 {
            xs[0].clone()
        } else {
            let mid = xs.len() / 2;
            bin(
                BinaryOp::And,
                fold_balanced(&xs[..mid]),
                fold_balanced(&xs[mid..]),
            )
        }
    }
    // Строим сбалансированное дерево конъюнкций из 200 атомов (глубина <= 9).
    let leaves: Vec<Expr> = (0u32..200).map(|i| Expr::SelfProp(PropId(i))).collect();
    let tree = fold_balanced(&leaves);
    let preds = extract_selector_predicates(&tree);
    assert_eq!(preds.len(), MAX_SELECTOR_PREDICATES);
}

#[test]
fn extract_predicates_respects_max_expr_depth_limit() {
    let mut expr = Expr::SelfProp(PropId(999));
    for i in 0..(MAX_EXPR_DEPTH + 10) {
        expr = bin(
            BinaryOp::And,
            Expr::SelfProp(PropId(u32::try_from(i).expect("u32"))),
            expr,
        );
    }
    let preds = extract_selector_predicates(&expr);
    assert!(preds.len() <= MAX_EXPR_DEPTH);
    assert!(!preds.iter().any(|p| p.prop_id() == PropId(999)));
}

#[test]
fn extract_predicates_preserves_left_to_right_order() {
    let e = bin(
        BinaryOp::And,
        bin(
            BinaryOp::And,
            Expr::SelfProp(PropId(1)),
            Expr::SelfProp(PropId(2)),
        ),
        Expr::SelfProp(PropId(3)),
    );
    let ids: Vec<PropId> = extract_selector_predicates(&e)
        .iter()
        .map(SelectorPredicate::prop_id)
        .collect();
    assert_eq!(ids, vec![PropId(1), PropId(2), PropId(3)]);
}

// ============================================================================
// Группа D: `stratify_derived` + `proptest` DAG
// ============================================================================

#[test]
fn stratify_derived_multilayer_chain_1_2_3() {
    let mut env = TestEnv::new();
    let d1 = add_derived_prop(&mut env.graph, 1001, "d1", PropertyType::ScalarInt);
    let d2 = add_derived_prop(&mut env.graph, 1002, "d2", PropertyType::ScalarInt);
    let d3 = add_derived_prop(&mut env.graph, 1003, "d3", PropertyType::ScalarInt);

    let mk = |pid, expr| DerivedPropertyDef {
        prop_id: pid,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr,
        source_span: "методика".to_owned(),
    };
    // Передаём в обратном порядке (d3, d2, d1) — стратификатор сам выстроит слои 1, 2, 3.
    let input = vec![
        mk(
            d3,
            bin(BinaryOp::Add, Expr::SelfProp(d2), Expr::SelfProp(d1)),
        ),
        mk(
            d2,
            bin(BinaryOp::Add, Expr::SelfProp(d1), Expr::SelfProp(d1)),
        ),
        mk(
            d1,
            bin(
                BinaryOp::Add,
                Expr::SelfProp(env.props.int_prop),
                Expr::Literal(LiteralValue::Int(1)),
            ),
        ),
    ];
    let out = stratify_derived(&input, &[], &env.graph).expect("стратификация 1->2->3");
    assert_eq!(
        out.iter().map(|d| (d.prop_id, d.layer)).collect::<Vec<_>>(),
        vec![(d1, 1), (d2, 2), (d3, 3)]
    );
    assert_eq!(out[1].depends_on, vec![d1]);
    assert_eq!(out[2].depends_on, vec![d1, d2]);
}

#[test]
fn stratify_derived_transitive_dependency_via_smart_table() {
    let mut env = TestEnv::new();
    let d1 = add_derived_prop(&mut env.graph, 1010, "d1_tbl", PropertyType::ScalarInt);
    let d2 = add_derived_prop(&mut env.graph, 1011, "d2_tbl", PropertyType::ScalarInt);
    let table = TestEnv::simple_int_table("t_der", CellValue::Formula(Expr::SelfProp(d1)));
    let input = vec![
        DerivedPropertyDef {
            prop_id: d2,
            owner_scope: OntologyScope::for_class(env.wall),
            layer: 1,
            depends_on: vec![],
            expr: Expr::TableLookup {
                table_id: "t_der".to_owned(),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
            },
            source_span: "табл.".to_owned(),
        },
        DerivedPropertyDef {
            prop_id: d1,
            owner_scope: OntologyScope::for_class(env.wall),
            layer: 1,
            depends_on: vec![],
            expr: Expr::SelfProp(env.props.int_prop),
            source_span: "база".to_owned(),
        },
    ];
    let out = stratify_derived(&input, &[table], &env.graph).expect("транзитивная таблица");
    assert_eq!(out[0].prop_id, d1);
    assert_eq!(out[0].layer, 1);
    assert_eq!(out[1].prop_id, d2);
    assert_eq!(out[1].layer, 2);
    assert_eq!(out[1].depends_on, vec![d1]);
}

#[test]
fn stratify_derived_detects_cycle_with_exact_prop_ids() {
    let mut env = TestEnv::new();
    let a = add_derived_prop(&mut env.graph, 1020, "cyc_a", PropertyType::ScalarInt);
    let b = add_derived_prop(&mut env.graph, 1021, "cyc_b", PropertyType::ScalarInt);
    let mk = |pid, dep| DerivedPropertyDef {
        prop_id: pid,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::SelfProp(dep),
        source_span: "цикл".to_owned(),
    };
    let err = stratify_derived(&[mk(a, b), mk(b, a)], &[], &env.graph).expect_err("цикл");
    assert_eq!(err, ScopeError::DerivedCycle(vec![a, b]));
}

#[test]
fn stratify_derived_detects_self_cycle() {
    let mut env = TestEnv::new();
    let a = add_derived_prop(&mut env.graph, 1025, "self_cyc", PropertyType::ScalarInt);
    let def = DerivedPropertyDef {
        prop_id: a,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::SelfProp(a),
        source_span: "самоцикл".to_owned(),
    };
    assert_eq!(
        stratify_derived(&[def], &[], &env.graph),
        Err(ScopeError::DerivedCycle(vec![a]))
    );
}

#[test]
fn stratify_derived_rejects_exceeding_max_derived_layers() {
    let mut env = TestEnv::new();
    let total = usize::from(MAX_DERIVED_LAYERS) + 1;
    let mut ids = Vec::with_capacity(total);
    let mut defs = Vec::with_capacity(total);
    for i in 0..total {
        let raw = 2000 + u32::try_from(i).expect("u32");
        let pid = add_derived_prop(
            &mut env.graph,
            raw,
            &format!("chain_{i}"),
            PropertyType::ScalarInt,
        );
        let expr = if i == 0 {
            Expr::SelfProp(env.props.int_prop)
        } else {
            Expr::SelfProp(ids[i - 1])
        };
        ids.push(pid);
        defs.push(DerivedPropertyDef {
            prop_id: pid,
            owner_scope: OntologyScope::for_class(env.wall),
            layer: 1,
            depends_on: vec![],
            expr,
            source_span: "цепочка".to_owned(),
        });
    }
    let last = *ids.last().expect("last");
    assert_eq!(
        stratify_derived(&defs, &[], &env.graph),
        Err(ScopeError::MaxDerivedLayersExceeded {
            prop_id: last,
            layer: MAX_DERIVED_LAYERS + 1,
            max: MAX_DERIVED_LAYERS,
        })
    );
}

#[test]
fn stratify_derived_rejects_non_derived_and_unknown_property() {
    let env = TestEnv::new();
    let not_der = DerivedPropertyDef {
        prop_id: env.props.int_prop,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "не derived".to_owned(),
    };
    assert_eq!(
        stratify_derived(&[not_der], &[], &env.graph),
        Err(ScopeError::PropertyNotMarkedDerived(env.props.int_prop))
    );

    let ghost = PropId(99_999);
    let unknown = DerivedPropertyDef {
        prop_id: ghost,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "неизвестное".to_owned(),
    };
    assert_eq!(
        stratify_derived(&[unknown], &[], &env.graph),
        Err(ScopeError::UnknownDerivedProperty(ghost))
    );
}

#[test]
fn stratify_derived_rejects_duplicate_prop_id() {
    let mut env = TestEnv::new();
    let a = add_derived_prop(&mut env.graph, 1030, "dup_a", PropertyType::ScalarInt);
    let def = DerivedPropertyDef {
        prop_id: a,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "дубль".to_owned(),
    };
    assert_eq!(
        stratify_derived(&[def.clone(), def], &[], &env.graph),
        Err(ScopeError::DuplicateDerivedProperty(a))
    );
}

#[test]
fn stratify_derived_rejects_exceeding_max_derived_per_pkg() {
    let env = TestEnv::new();
    let stub = DerivedPropertyDef {
        prop_id: PropId(5000),
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(0)),
        source_span: "лимит".to_owned(),
    };
    let defs = vec![stub; MAX_DERIVED_PER_PKG + 1];
    assert_eq!(
        stratify_derived(&defs, &[], &env.graph),
        Err(ScopeError::TooManyDerivedProperties {
            actual: MAX_DERIVED_PER_PKG + 1,
            max: MAX_DERIVED_PER_PKG,
        })
    );
}

proptest! {
    /// Произвольный DAG из 1..=16 производных свойств всегда стратифицируется с монотонно
    /// растущими номерами слоёв (`layer(u) > layer(v)` для каждой зависимости `u -> v`).
    #[test]
    fn prop_stratify_arbitrary_dag_layers_strictly_monotone(
        n in 1usize..=16,
        edge_bits in prop::collection::vec(any::<bool>(), 256),
    ) {
        let mut env = TestEnv::new();
        let mut ids = Vec::with_capacity(n);
        for i in 0..n {
            let raw = 3000 + u32::try_from(i).expect("u32");
            ids.push(add_derived_prop(&mut env.graph, raw, &format!("p_{i}"), PropertyType::ScalarInt));
        }
        let mut defs = Vec::with_capacity(n);
        let mut expected_deps: HashMap<PropId, Vec<PropId>> = HashMap::new();
        for u in 0..n {
            let mut expr = Expr::SelfProp(env.props.int_prop);
            let mut deps = Vec::new();
            for v in 0..u {
                if edge_bits[u * 16 + v] {
                    expr = bin(BinaryOp::Add, expr, Expr::SelfProp(ids[v]));
                    deps.push(ids[v]);
                }
            }
            expected_deps.insert(ids[u], deps);
            defs.push(DerivedPropertyDef {
                prop_id: ids[u],
                owner_scope: OntologyScope::for_class(env.wall),
                layer: 1,
                depends_on: vec![],
                expr,
                source_span: "dag".to_owned(),
            });
        }
        // Перемешиваем в обратном порядке, чтобы проверить независимость от порядка входа.
        defs.reverse();
        let stratified = stratify_derived(&defs, &[], &env.graph).expect("DAG валиден");
        prop_assert_eq!(stratified.len(), n);
        let layer_of: HashMap<PropId, u16> = stratified.iter().map(|d| (d.prop_id, d.layer)).collect();
        for pair in stratified.windows(2) {
            prop_assert!((pair[0].layer, pair[0].prop_id) < (pair[1].layer, pair[1].prop_id));
        }
        for d in &stratified {
            prop_assert!((1..=MAX_DERIVED_LAYERS).contains(&d.layer));
            for dep in &expected_deps[&d.prop_id] {
                prop_assert!(d.layer > layer_of[dep]);
            }
        }
    }
}

// ============================================================================
// Группа E: `typecheck_package` и `infer_rule_profile`
// ============================================================================

/// Все 12 пар размерностей `SI` (`a * b = c`) для проверки умножения и обратного деления.
const ALL_12_SI_PAIRS: [(PhysicalQuantity, PhysicalQuantity, PhysicalQuantity); 12] = {
    use PhysicalQuantity as Q;
    [
        (Q::Length, Q::Length, Q::Area),
        (Q::Length, Q::Area, Q::Volume),
        (Q::Area, Q::Velocity, Q::VolumeFlowRate),
        (Q::Area, Q::Pressure, Q::Force),
        (Q::Area, Q::OccupantDensity, Q::Count),
        (Q::Volume, Q::Density, Q::Mass),
        (Q::Time, Q::Velocity, Q::Length),
        (Q::Time, Q::VolumeFlowRate, Q::Volume),
        (Q::Length, Q::Force, Q::Energy),
        (Q::Time, Q::Power, Q::Energy),
        (Q::ThermalConductivity, Q::ThermalResistance, Q::Length),
        (
            Q::ThermalTransmittance,
            Q::ThermalResistance,
            Q::Dimensionless,
        ),
    ]
};

#[test]
fn typecheck_si_mul_all_12_pairs_and_commutativity() {
    let env = TestEnv::new();
    let mut rules = Vec::new();
    for (idx, &(a, b, c)) in ALL_12_SI_PAIRS.iter().enumerate() {
        let (pa, pb, pc) = (
            prop_of_qty(&env.props, a),
            prop_of_qty(&env.props, b),
            prop_of_qty(&env.props, c),
        );
        // `a * b == c` и коммутативно `b * a == c`.
        let ab = bin(
            BinaryOp::Eq,
            bin(BinaryOp::Mul, Expr::SelfProp(pa), Expr::SelfProp(pb)),
            Expr::SelfProp(pc),
        );
        let ba = bin(
            BinaryOp::Eq,
            bin(BinaryOp::Mul, Expr::SelfProp(pb), Expr::SelfProp(pa)),
            Expr::SelfProp(pc),
        );
        rules.push(env.make_rule(
            &format!("mul_{idx}"),
            assert_body(bin(BinaryOp::And, ab, ba)),
        ));
    }
    let pkg = env.make_pkg(vec![], vec![], rules);
    assert!(typecheck_package(&pkg, &env.graph, &env.closure).is_ok());
}

#[test]
fn typecheck_si_div_all_12_pairs_reverse_and_self_ratio() {
    let env = TestEnv::new();
    let mut rules = Vec::new();
    for (idx, &(a, b, c)) in ALL_12_SI_PAIRS.iter().enumerate() {
        let (pa, pb, pc) = (
            prop_of_qty(&env.props, a),
            prop_of_qty(&env.props, b),
            prop_of_qty(&env.props, c),
        );
        let ca = bin(
            BinaryOp::Eq,
            bin(BinaryOp::Div, Expr::SelfProp(pc), Expr::SelfProp(pa)),
            Expr::SelfProp(pb),
        );
        let cb = bin(
            BinaryOp::Eq,
            bin(BinaryOp::Div, Expr::SelfProp(pc), Expr::SelfProp(pb)),
            Expr::SelfProp(pa),
        );
        rules.push(env.make_rule(
            &format!("div_{idx}"),
            assert_body(bin(BinaryOp::And, ca, cb)),
        ));
    }
    // Дополнительно: `1 / R == U`, `L / L == dimless`, `L / slope == L`.
    let inv_r = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Div,
            Expr::Literal(LiteralValue::Int(1)),
            Expr::SelfProp(env.props.therm_res),
        ),
        Expr::SelfProp(env.props.therm_trans),
    );
    let self_div = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Div,
            Expr::SelfProp(env.props.length),
            Expr::SelfProp(env.props.width),
        ),
        Expr::SelfProp(env.props.dimless),
    );
    let dimless_div = bin(
        BinaryOp::Eq,
        bin(
            BinaryOp::Div,
            Expr::SelfProp(env.props.length),
            Expr::SelfProp(env.props.slope),
        ),
        Expr::SelfProp(env.props.length),
    );
    rules.push(env.make_rule(
        "div_extra",
        assert_body(bin(
            BinaryOp::And,
            inv_r,
            bin(BinaryOp::And, self_div, dimless_div),
        )),
    ));
    let pkg = env.make_pkg(vec![], vec![], rules);
    assert!(typecheck_package(&pkg, &env.graph, &env.closure).is_ok());
}

#[test]
fn typecheck_si_incompatible_mul_and_div_rejected() {
    let env = TestEnv::new();
    let bad_mul = bin(
        BinaryOp::Mul,
        Expr::SelfProp(env.props.length),
        Expr::SelfProp(env.props.time),
    );
    let bad_div = bin(
        BinaryOp::Div,
        Expr::SelfProp(env.props.area),
        Expr::SelfProp(env.props.time),
    );
    let r = env.make_rule(
        "bad_si",
        assert_body(bin(
            BinaryOp::And,
            bin(BinaryOp::Eq, bad_mul, Expr::SelfProp(env.props.length)),
            bin(BinaryOp::Eq, bad_div, Expr::SelfProp(env.props.length)),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r]),
        &env.graph,
        &env.closure,
    )
    .expect_err("несовместимые размерности");
    let count = errs
        .iter()
        .filter(|e| matches!(e, TypeError::IncompatibleDimension { .. }))
        .count();
    assert_eq!(count, 2);
}

#[test]
fn typecheck_temperature_affine_valid_ops() {
    let env = TestEnv::new();
    let ta = Expr::SelfProp(env.props.temp_a);
    let tb = Expr::SelfProp(env.props.temp_b);
    let td = Expr::SelfProp(env.props.temp_delta);
    let c1 = bin(
        BinaryOp::Eq,
        bin(BinaryOp::Sub, ta.clone(), tb.clone()),
        td.clone(),
    );
    let c2 = bin(
        BinaryOp::Eq,
        bin(BinaryOp::Add, ta.clone(), td.clone()),
        tb.clone(),
    );
    let c3 = bin(
        BinaryOp::Eq,
        bin(BinaryOp::Add, td.clone(), ta.clone()),
        tb.clone(),
    );
    let c4 = bin(BinaryOp::Eq, bin(BinaryOp::Sub, ta.clone(), td), tb.clone());
    let c5 = bin(
        BinaryOp::Ge,
        Expr::Round {
            expr: Box::new(ta),
            step: ExactRational::one(),
            unit: Some(UnitOfMeasure::Celsius),
            mode: RoundMode::HalfUp,
        },
        Expr::Round {
            expr: Box::new(tb),
            step: ExactRational::one(),
            unit: Some(UnitOfMeasure::Fahrenheit),
            mode: RoundMode::HalfUp,
        },
    );
    let all = bin(
        BinaryOp::And,
        c1,
        bin(
            BinaryOp::And,
            c2,
            bin(BinaryOp::And, c3, bin(BinaryOp::And, c4, c5)),
        ),
    );
    let pkg = env.make_pkg(
        vec![],
        vec![],
        vec![env.make_rule("temp_ok", assert_body(all))],
    );
    assert!(typecheck_package(&pkg, &env.graph, &env.closure).is_ok());
}

#[test]
fn typecheck_temperature_forbidden_ops_rejected() {
    let env = TestEnv::new();
    let ta = || Expr::SelfProp(env.props.temp_a);
    let tb = || Expr::SelfProp(env.props.temp_b);
    let td = || Expr::SelfProp(env.props.temp_delta);
    let cases = vec![
        bin(BinaryOp::Eq, bin(BinaryOp::Add, ta(), tb()), ta()),
        bin(BinaryOp::Eq, bin(BinaryOp::Sub, td(), ta()), ta()),
        bin(
            BinaryOp::Eq,
            bin(BinaryOp::Mul, ta(), Expr::Literal(LiteralValue::Int(2))),
            ta(),
        ),
        bin(
            BinaryOp::Eq,
            bin(BinaryOp::Div, ta(), Expr::Literal(LiteralValue::Int(2))),
            ta(),
        ),
        bin(
            BinaryOp::Eq,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(ta()),
            },
            ta(),
        ),
        bin(
            BinaryOp::Eq,
            Expr::Unary {
                op: UnaryOp::Abs,
                expr: Box::new(ta()),
            },
            ta(),
        ),
    ];
    for (idx, expr) in cases.into_iter().enumerate() {
        let pkg = env.make_pkg(
            vec![],
            vec![],
            vec![env.make_rule(&format!("tbad_{idx}"), assert_body(expr))],
        );
        let errs =
            typecheck_package(&pkg, &env.graph, &env.closure).expect_err("запрещённая операция T");
        assert!(
            errs.iter()
                .any(|e| matches!(e, TypeError::IncompatibleDimension { .. })),
            "case {idx}: {errs:?}"
        );
    }

    // Round без Celsius/Fahrenheit (`None` и `Some(Kelvin)`) -> `TemperatureRoundRequiresUnit`.
    for unit in [None, Some(UnitOfMeasure::Kelvin)] {
        let r = env.make_rule(
            "t_round",
            assert_body(bin(
                BinaryOp::Eq,
                Expr::Round {
                    expr: Box::new(ta()),
                    step: ExactRational::one(),
                    unit,
                    mode: RoundMode::HalfUp,
                },
                tb(),
            )),
        );
        let errs = typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r]),
            &env.graph,
            &env.closure,
        )
        .expect_err("Round T");
        assert!(errs.contains(&TypeError::TemperatureRoundRequiresUnit));
    }

    // `Sum` по `Temperature` запрещена.
    let sum_temp = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "s".to_owned(),
        target_scope: OntologyScope::for_class(env.space),
        via_relation: None,
        agg_scope: AggregationScope::PerFederation,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "s".to_owned(),
            prop: env.props.temp_a,
        })),
        result_unit: None,
    };
    let r_sum = env.make_rule("sum_t", assert_body(bin(BinaryOp::Eq, sum_temp, ta())));
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_sum]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Sum Temperature");
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );
}

#[test]
fn typecheck_fire_rating_meets_valid_and_invalid() {
    let env = TestEnv::new();
    let req = LiteralValue::FireRating(FireResistanceRating {
        r: Some(60),
        e: Some(60),
        i: Some(60),
        ..FireResistanceRating::default()
    });
    let ok_rule = env.make_rule(
        "fire_ok",
        assert_body(bin(
            BinaryOp::MeetsFireRating,
            Expr::SelfProp(env.props.fire_prop),
            Expr::Literal(req.clone()),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![ok_rule]),
            &env.graph,
            &env.closure
        )
        .is_ok()
    );

    let bad_cmp = env.make_rule(
        "fire_lt",
        assert_body(bin(
            BinaryOp::Lt,
            Expr::SelfProp(env.props.fire_prop),
            Expr::Literal(req),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![bad_cmp]),
        &env.graph,
        &env.closure,
    )
    .expect_err("упорядочение FireRating");
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );
}

#[test]
fn typecheck_table_lookup_on_range_table_rejected() {
    let env = TestEnv::new();
    let tbl = TestEnv::range_length_table("t_range");
    let rule = env.make_rule(
        "lookup_range",
        assert_body(bin(
            BinaryOp::Eq,
            Expr::TableLookup {
                table_id: "t_range".to_owned(),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
            },
            Expr::SelfProp(env.props.length),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![tbl], vec![rule]),
        &env.graph,
        &env.closure,
    )
    .expect_err("TableLookup на Range");
    assert!(errs.iter().any(
        |e| matches!(e, TypeError::InvalidTableDefinition { table_id, .. } if table_id == "t_range")
    ));
}

#[test]
fn typecheck_table_check_in_range_only_for_range_output() {
    let env = TestEnv::new();
    let tbl_range = TestEnv::range_length_table("t_rng");
    let tbl_int = TestEnv::simple_int_table("t_int", CellValue::Value(LiteralValue::Int(5)));

    let ok_rule = env.make_rule(
        "in_range_ok",
        RuleBody::TableCheck {
            table_id: "t_rng".to_owned(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::SelfProp(env.props.length),
            cmp: TableCmpOp::InRange,
            alternatives: AlternativeCompliance::default(),
        },
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![tbl_range.clone()], vec![ok_rule]),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );

    // `InRange` на скалярной `ScalarInt` таблице — ошибка!
    let bad_scalar = env.make_rule(
        "in_range_bad_scalar",
        RuleBody::TableCheck {
            table_id: "t_int".to_owned(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::SelfProp(env.props.int_prop),
            cmp: TableCmpOp::InRange,
            alternatives: AlternativeCompliance::default(),
        },
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![tbl_int], vec![bad_scalar]),
        &env.graph,
        &env.closure,
    )
    .expect_err("InRange на ScalarInt");
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    // `Le` на `PropertyType::Range` таблице — ошибка!
    let bad_le_on_range = env.make_rule(
        "le_on_range",
        RuleBody::TableCheck {
            table_id: "t_rng".to_owned(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::SelfProp(env.props.length),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance::default(),
        },
    );
    let errs2 = typecheck_package(
        &env.make_pkg(vec![], vec![tbl_range], vec![bad_le_on_range]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Le на Range");
    assert!(
        errs2
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );
}

#[test]
fn typecheck_table_axis_rational_and_int_agreements() {
    let env = TestEnv::new();
    let tbl_rat_none = SmartTable {
        id: "t_rn".to_owned(),
        source_span: "T".to_owned(),
        axes: vec![TableAxis {
            name: "r".to_owned(),
            domain: TableDomain::RationalRange {
                min: ExactRational::zero(),
                max: ExactRational::from_i64(10),
                inclusive_min: true,
                inclusive_max: true,
            },
            match_mode: AxisMatchMode::Exact,
            unit: None,
        }],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![AxisKey::Exact(LiteralValue::Int(1))],
            cell: CellValue::Value(LiteralValue::Int(1)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let tbl_int_none = TestEnv::simple_int_table("t_in", CellValue::Value(LiteralValue::Int(1)));

    // `RationalRange(unit=None)` принимает `Slope`, `IntRange(unit=None)` принимает `Count`.
    let r_ok = env.make_rule(
        "ax_ok",
        assert_body(bin(
            BinaryOp::Eq,
            Expr::TableLookup {
                table_id: "t_rn".into(),
                args: vec![Expr::SelfProp(env.props.slope)],
            },
            Expr::TableLookup {
                table_id: "t_in".into(),
                args: vec![Expr::SelfProp(env.props.count_qty)],
            },
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![tbl_rat_none.clone(), tbl_int_none], vec![r_ok]),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );

    // `RationalRange(unit=None)` ОТКЛОНЯЕТ `Count` (строгое согласование с PR 2A)!
    let r_bad_count = env.make_rule(
        "ax_bad_count",
        assert_body(bin(
            BinaryOp::Eq,
            Expr::TableLookup {
                table_id: "t_rn".into(),
                args: vec![Expr::SelfProp(env.props.count_qty)],
            },
            Expr::Literal(LiteralValue::Int(1)),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![tbl_rat_none], vec![r_bad_count]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Count на безразмерной RationalRange");
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );
}

#[test]
fn typecheck_detects_table_cycle_t1_t2_t1() {
    let env = TestEnv::new();
    let t1 = TestEnv::simple_int_table(
        "t1",
        CellValue::Formula(Expr::TableLookup {
            table_id: "t2".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
        }),
    );
    let t2 = TestEnv::simple_int_table(
        "t2",
        CellValue::Formula(Expr::TableLookup {
            table_id: "t1".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
        }),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![t1, t2], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("цикл таблиц");
    assert!(errs.contains(&TypeError::TableCycle(vec!["t1".into(), "t2".into()])));
}

#[test]
fn typecheck_related_prop_non_functional_and_unknown_relation() {
    let env = TestEnv::new();
    let r_ok = env.make_rule(
        "rel_ok",
        assert_body(bin(
            BinaryOp::Gt,
            Expr::RelatedProp {
                relation: env.rel_func,
                prop: env.props.area,
            },
            Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(10),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            }),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_ok]),
            &env.graph,
            &env.closure
        )
        .is_ok()
    );

    let ghost_rel = RelationId(999);
    let r_bad = env.make_rule(
        "rel_bad",
        assert_body(bin(
            BinaryOp::And,
            bin(
                BinaryOp::Eq,
                Expr::RelatedProp {
                    relation: env.rel_many,
                    prop: env.props.int_prop,
                },
                Expr::Literal(LiteralValue::Int(1)),
            ),
            bin(
                BinaryOp::Eq,
                Expr::RelatedProp {
                    relation: ghost_rel,
                    prop: env.props.int_prop,
                },
                Expr::Literal(LiteralValue::Int(1)),
            ),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_bad]),
        &env.graph,
        &env.closure,
    )
    .expect_err("нефункциональная и неизвестная связь");
    assert!(
        errs.contains(&TypeError::RelatedPropRequiresFunctionalRelation(
            env.rel_many
        ))
    );
    assert!(errs.contains(&TypeError::UnknownRelation(ghost_rel)));
}

#[test]
fn typecheck_unbound_var_prop_outside_aggregate() {
    let env = TestEnv::new();
    let r = env.make_rule(
        "unbound",
        assert_body(bin(
            BinaryOp::Eq,
            Expr::VarProp {
                var: "x".into(),
                prop: env.props.int_prop,
            },
            Expr::Literal(LiteralValue::Int(0)),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r]),
        &env.graph,
        &env.closure,
    )
    .expect_err("несвязанная переменная");
    assert!(errs.contains(&TypeError::UnboundVariable("x".into())));
}

#[test]
fn typecheck_aggregate_group_by_on_sum_and_missing_body() {
    let env = TestEnv::new();
    // При невалидном IR `typecheck_package` немедленно возвращает fail-fast `IrValidation`.
    let bad_group_by = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: Some(env.props.int_prop),
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "w".into(),
            prop: env.props.int_prop,
        })),
        result_unit: None,
    };
    let r1 = env.make_rule(
        "bad_agg_gb",
        assert_body(bin(
            BinaryOp::Eq,
            bad_group_by,
            Expr::Literal(LiteralValue::Int(0)),
        )),
    );
    let errs1 = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r1]),
        &env.graph,
        &env.closure,
    )
    .expect_err("group_by на Sum");
    assert_eq!(errs1.len(), 1);
    assert!(matches!(
        errs1[0],
        TypeError::IrValidation(IrValidationError::InvalidExpr(_))
    ));

    let missing_body = Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    let r2 = env.make_rule(
        "bad_agg_body",
        assert_body(bin(
            BinaryOp::Eq,
            missing_body,
            Expr::Literal(LiteralValue::Int(0)),
        )),
    );
    let errs2 = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r2]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Sum без body");
    assert_eq!(errs2.len(), 1);
    assert!(matches!(
        errs2[0],
        TypeError::IrValidation(IrValidationError::InvalidExpr(_))
    ));
}

#[test]
fn typecheck_aggregate_and_spatial_check_exclude_classes_and_excluded_roles() {
    let env = TestEnv::new();
    let ghost_cls = ClassId(4444);
    let ghost_role = RoleId(5555);
    let bad_scope = OntologyScope {
        include_classes: vec![env.wall],
        exclude_classes: vec![ghost_cls],
        include_subclasses: true,
        required_roles: vec![],
        excluded_roles: vec![ghost_role],
    };
    let agg = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "w".into(),
        target_scope: bad_scope.clone(),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    let spatial = Expr::SpatialCall {
        predicate: SpatialPredicateKind::Intersects,
        locality: SpatialLocality::SameStorey,
        target_scope: Some(bad_scope),
        params: vec![],
    };
    let r = env.make_rule(
        "scope_refs",
        assert_body(bin(
            BinaryOp::And,
            bin(BinaryOp::Gt, agg, Expr::Literal(LiteralValue::Int(0))),
            spatial,
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r]),
        &env.graph,
        &env.closure,
    )
    .expect_err("неизвестные exclude_classes/excluded_roles");
    assert_eq!(
        errs.iter()
            .filter(|e| **e == TypeError::UnknownClass(ghost_cls))
            .count(),
        2
    );
    assert_eq!(
        errs.iter()
            .filter(|e| **e == TypeError::UnknownRole(ghost_role))
            .count(),
        2
    );
}

#[test]
fn typecheck_in_set_checks_unknown_class_literal() {
    let env = TestEnv::new();
    let ghost = ClassId(6666);
    let r = env.make_rule(
        "inset_cls",
        assert_body(Expr::InSet {
            expr: Box::new(Expr::SelfClass),
            values: vec![LiteralValue::Class(env.wall), LiteralValue::Class(ghost)],
        }),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r]),
        &env.graph,
        &env.closure,
    )
    .expect_err("неизвестный ClassId в InSet");
    assert!(errs.contains(&TypeError::UnknownClass(ghost)));
}

#[test]
fn typecheck_ontology_table_empty_axis_unknown_class_and_unknown_enum_value() {
    let env = TestEnv::new();
    let ghost = ClassId(7070);
    let tbl_ont = SmartTable {
        id: "t_ont".into(),
        source_span: "T".into(),
        axes: vec![
            TableAxis {
                name: "cls".into(),
                domain: TableDomain::Ontology(OntologyScope {
                    include_classes: vec![env.wall],
                    exclude_classes: vec![env.wall],
                    include_subclasses: true,
                    ..OntologyScope::default()
                }),
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
            TableAxis {
                name: "deg".into(),
                domain: TableDomain::EnumSet {
                    values: vec!["I".into(), "II".into()],
                },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            },
        ],
        interpolation: InterpolationMode::ExactMatch,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![
                AxisKey::Exact(LiteralValue::Class(ghost)),
                AxisKey::Exact(LiteralValue::Enum("MISSING".into())),
            ],
            cell: CellValue::Value(LiteralValue::Int(1)),
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![tbl_ont], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("пустая Ontology-ось, UnknownClass и чужой Enum");
    assert!(errs.contains(&TypeError::UnknownClass(ghost)));
    let inv_cnt = errs
        .iter()
        .filter(|e| matches!(e, TypeError::InvalidTableDefinition { .. }))
        .count();
    assert!(
        inv_cnt >= 2,
        "ожидались ошибки пустой Ontology-оси и EnumSet: {errs:?}"
    );
}

#[test]
fn typecheck_checks_empty_facility_owner_scope_and_selector_predicates() {
    let mut env = TestEnv::new();
    let d_prop = add_derived_prop(
        &mut env.graph,
        1080,
        "d_empty_owner",
        PropertyType::ScalarInt,
    );
    let empty_sc = OntologyScope {
        include_classes: vec![env.wall],
        exclude_classes: vec![env.wall],
        include_subclasses: true,
        ..OntologyScope::default()
    };
    let der = DerivedPropertyDef {
        prop_id: d_prop,
        owner_scope: empty_sc.clone(),
        layer: 1,
        depends_on: vec![],
        expr: Expr::Literal(LiteralValue::Int(1)),
        source_span: "d".into(),
    };
    let ghost_prop = PropId(88_888);
    let mut rule = env.make_rule(
        "r_scopes",
        assert_body(Expr::Literal(LiteralValue::Bool(true))),
    );
    rule.selector.facility_scope = Some(empty_sc.clone());
    rule.selector.subject_scope = empty_sc;
    rule.selector
        .context_predicates
        .push(SelectorPredicate::PropBool {
            prop: ghost_prop,
            expected: true,
        });

    let errs = typecheck_package(
        &env.make_pkg(vec![der], vec![], vec![rule]),
        &env.graph,
        &env.closure,
    )
    .expect_err("пустые области и неизвестный предикат");
    assert!(errs.contains(&TypeError::EmptyRuleSubjectScope("r_scopes".into())));
    assert!(errs.contains(&TypeError::UnknownProperty(ghost_prop)));
    let empty_cnt = errs
        .iter()
        .filter(|e| **e == TypeError::Scope(ScopeError::EmptyClassIntersection))
        .count();
    assert_eq!(
        empty_cnt, 2,
        "ожидались ошибки для owner_scope и facility_scope: {errs:?}"
    );
}

#[test]
fn typecheck_expr_depth_exceeded_reported_as_ir_validation() {
    let env = TestEnv::new();
    let mut deep = Expr::Literal(LiteralValue::Bool(true));
    for _ in 0..=MAX_EXPR_DEPTH {
        deep = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(deep),
        };
    }
    let pkg = env.make_pkg(
        vec![],
        vec![],
        vec![env.make_rule("deep_r", assert_body(deep))],
    );
    let errs =
        typecheck_package(&pkg, &env.graph, &env.closure).expect_err("глубина > MAX_EXPR_DEPTH");
    assert!(errs.contains(&TypeError::IrValidation(
        IrValidationError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH,
        }
    )));
}

#[test]
fn infer_profile_all_five_levels_direct() {
    let env = TestEnv::new();
    let tbl = TestEnv::simple_int_table("t_prof", CellValue::Value(LiteralValue::Int(10)));
    let r_lin = env.make_rule(
        "p_lin",
        assert_body(bin(
            BinaryOp::Ge,
            bin(
                BinaryOp::Mul,
                Expr::SelfProp(env.props.length),
                Expr::Literal(LiteralValue::Int(2)),
            ),
            Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(4),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            }),
        )),
    );
    let r_tbl = env.make_rule(
        "p_tbl",
        RuleBody::TableCheck {
            table_id: "t_prof".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::SelfProp(env.props.int_prop),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance::default(),
        },
    );
    let r_agg = env.make_rule(
        "p_agg",
        assert_body(bin(
            BinaryOp::Ge,
            Expr::Aggregate {
                op: AggregateOp::Count,
                var: "w".into(),
                target_scope: OntologyScope::for_class(env.wall),
                via_relation: None,
                agg_scope: AggregationScope::PerStorey,
                group_by: None,
                filter: None,
                body: None,
                result_unit: None,
            },
            Expr::Literal(LiteralValue::Int(1)),
        )),
    );
    let r_nonlin = env.make_rule(
        "p_nonlin",
        assert_body(bin(
            BinaryOp::Ge,
            bin(
                BinaryOp::Mul,
                Expr::SelfProp(env.props.length),
                Expr::SelfProp(env.props.width),
            ),
            Expr::SelfProp(env.props.area),
        )),
    );
    let r_spatial = env.make_rule(
        "p_spatial",
        assert_body(Expr::SpatialCall {
            predicate: SpatialPredicateKind::DoorSwingClearance,
            locality: SpatialLocality::LocalTile { halo_mm: 500 },
            target_scope: None,
            params: vec![],
        }),
    );

    let pkg = env.make_pkg(
        vec![],
        vec![tbl],
        vec![r_lin, r_tbl, r_agg, r_nonlin, r_spatial],
    );
    let rep = typecheck_package(&pkg, &env.graph, &env.closure).expect("все 5 профилей валидны");
    assert_eq!(
        rep.rule_profiles["p_lin"],
        DecidabilityProfile::DecidableLinear
    );
    assert_eq!(
        rep.rule_profiles["p_tbl"],
        DecidabilityProfile::DecidableTable
    );
    assert_eq!(
        rep.rule_profiles["p_agg"],
        DecidabilityProfile::AggregateBounded
    );
    assert_eq!(
        rep.rule_profiles["p_nonlin"],
        DecidabilityProfile::NonlinearBestEffort
    );
    assert_eq!(
        rep.rule_profiles["p_spatial"],
        DecidabilityProfile::SpatialOracle
    );
}

#[test]
fn infer_profile_transitive_via_derived_and_table_formulas() {
    let mut env = TestEnv::new();
    let d_agg = add_derived_prop(&mut env.graph, 1090, "d_agg", PropertyType::ScalarInt);
    let d_sp = add_derived_prop(&mut env.graph, 1091, "d_sp", PropertyType::ScalarBool);

    // `t_with_agg` содержит формулу с `Aggregate`, `d_agg` вызывает `t_with_agg`, а правило читает `d_agg`.
    let t_with_agg = TestEnv::simple_int_table(
        "t_with_agg",
        CellValue::Formula(Expr::Aggregate {
            op: AggregateOp::Count,
            var: "w".into(),
            target_scope: OntologyScope::for_class(env.wall),
            via_relation: None,
            agg_scope: AggregationScope::PerStorey,
            group_by: None,
            filter: None,
            body: None,
            result_unit: None,
        }),
    );
    // `t_mod_nonlin` содержит нелинейную формулу в модификаторе `OverrideCell`.
    let mut t_mod_nonlin =
        TestEnv::simple_int_table("t_mod_nl", CellValue::Value(LiteralValue::Int(1)));
    t_mod_nonlin.modifiers.push(TableModifier {
        id: "m1".into(),
        source_note: "прим.".into(),
        when: Expr::SelfProp(env.props.bool_prop),
        op: ModifierOp::OverrideCell(CellValue::Formula(bin(
            BinaryOp::Mul,
            Expr::SelfProp(env.props.int_prop),
            Expr::SelfProp(env.props.int_prop),
        ))),
    });

    let der_agg = DerivedPropertyDef {
        prop_id: d_agg,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::TableLookup {
            table_id: "t_with_agg".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
        },
        source_span: "d_agg".into(),
    };
    let der_sp = DerivedPropertyDef {
        prop_id: d_sp,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr: Expr::SpatialCall {
            predicate: SpatialPredicateKind::Intersects,
            locality: SpatialLocality::SameStorey,
            target_scope: Some(OntologyScope::for_class(env.wall)),
            params: vec![],
        },
        source_span: "d_sp".into(),
    };

    let r1 = env.make_rule(
        "r_der_agg",
        assert_body(bin(
            BinaryOp::Ge,
            Expr::SelfProp(d_agg),
            Expr::Literal(LiteralValue::Int(1)),
        )),
    );
    let r2 = env.make_rule("r_der_sp", assert_body(Expr::SelfProp(d_sp)));
    let r3 = env.make_rule(
        "r_mod_nl",
        assert_body(bin(
            BinaryOp::Ge,
            Expr::TableLookup {
                table_id: "t_mod_nl".into(),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
            },
            Expr::Literal(LiteralValue::Int(0)),
        )),
    );
    let pkg = env.make_pkg(
        vec![der_agg, der_sp],
        vec![t_with_agg, t_mod_nonlin],
        vec![r1, r2, r3],
    );
    let rep =
        typecheck_package(&pkg, &env.graph, &env.closure).expect("транзитивный вывод профиля");
    assert_eq!(
        rep.rule_profiles["r_der_agg"],
        DecidabilityProfile::AggregateBounded
    );
    assert_eq!(
        rep.rule_profiles["r_der_sp"],
        DecidabilityProfile::SpatialOracle
    );
    assert_eq!(
        rep.rule_profiles["r_mod_nl"],
        DecidabilityProfile::NonlinearBestEffort
    );
}

#[test]
fn infer_profile_bilinear_and_simplicial_formula_upgrade_to_nonlinear() {
    let env = TestEnv::new();
    let mk_2d = |id: &str, mode: InterpolationMode, cell: CellValue| SmartTable {
        id: id.into(),
        source_span: "2D".into(),
        axes: vec![
            TableAxis {
                name: "x".into(),
                domain: TableDomain::RationalRange {
                    min: ExactRational::zero(),
                    max: ExactRational::from_i64(10),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: None,
            },
            TableAxis {
                name: "y".into(),
                domain: TableDomain::RationalRange {
                    min: ExactRational::zero(),
                    max: ExactRational::from_i64(10),
                    inclusive_min: true,
                    inclusive_max: true,
                },
                match_mode: AxisMatchMode::Interpolate,
                unit: None,
            },
        ],
        interpolation: mode,
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        entries: vec![TableEntry {
            keys: vec![
                AxisKey::Exact(LiteralValue::Int(0)),
                AxisKey::Exact(LiteralValue::Int(0)),
            ],
            cell,
        }],
        modifier_policy: ModifierPolicy::Cumulative,
        modifiers: vec![],
    };

    let t_bilin = mk_2d(
        "t_bilin",
        InterpolationMode::Interpolate2DBilinear {
            axis_x: 0,
            axis_y: 1,
        },
        CellValue::Value(LiteralValue::Int(5)),
    );
    let t_simp_const = mk_2d(
        "t_simp_c",
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Main,
        },
        CellValue::Formula(bin(
            BinaryOp::Add,
            Expr::Literal(LiteralValue::Int(2)),
            Expr::Literal(LiteralValue::Int(3)),
        )),
    );
    let t_simp_var = mk_2d(
        "t_simp_v",
        InterpolationMode::Interpolate2DSimplicial {
            axis_x: 0,
            axis_y: 1,
            diagonal: SimplicialDiagonal::Anti,
        },
        CellValue::Formula(bin(
            BinaryOp::Mul,
            Expr::SelfProp(env.props.int_prop),
            Expr::Literal(LiteralValue::Int(2)),
        )),
    );

    let tables: HashMap<&str, &SmartTable> = [
        (t_bilin.id.as_str(), &t_bilin),
        (t_simp_const.id.as_str(), &t_simp_const),
        (t_simp_var.id.as_str(), &t_simp_var),
    ]
    .into_iter()
    .collect();
    let derived: HashMap<PropId, &DerivedPropertyDef> = HashMap::new();

    let mk_call = |tid: &str| {
        env.make_rule(
            tid,
            RuleBody::TableCheck {
                table_id: tid.into(),
                args: vec![
                    Expr::Literal(LiteralValue::Int(1)),
                    Expr::Literal(LiteralValue::Int(1)),
                ],
                target_expr: Expr::SelfProp(env.props.int_prop),
                cmp: TableCmpOp::Le,
                alternatives: AlternativeCompliance::default(),
            },
        )
    };
    assert_eq!(
        infer_rule_profile(&mk_call("t_bilin"), &tables, &derived),
        DecidabilityProfile::NonlinearBestEffort
    );
    assert_eq!(
        infer_rule_profile(&mk_call("t_simp_c"), &tables, &derived),
        DecidabilityProfile::DecidableTable
    );
    assert_eq!(
        infer_rule_profile(&mk_call("t_simp_v"), &tables, &derived),
        DecidabilityProfile::NonlinearBestEffort
    );
}

#[test]
fn merge_scopes_partial_overlap_with_exclude_keeps_remaining_subclass() {
    let env = TestEnv::new();
    let doc = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.wall],
            exclude_classes: vec![env.int_wall],
            include_subclasses: true,
            ..OntologyScope::default()
        }),
    };
    let ch_ok = ChapterScope {
        subject_scope: Some(OntologyScope::for_class(env.wall)),
        ..ChapterScope::default()
    };
    let merged = merge_scopes(&doc, Some(&ch_ok), None, None, &env.closure)
        .expect("остаются Wall и ExtWall");
    let resolved = env.closure.resolve_scope(&merged.subject_scope);
    assert!(resolved.contains(env.ext_wall.0));
    assert!(!resolved.contains(env.int_wall.0));

    let ch_empty = ChapterScope {
        subject_scope: Some(OntologyScope::for_class(env.int_wall)),
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(&doc, Some(&ch_empty), None, None, &env.closure),
        Err(ScopeError::EmptyClassIntersection)
    );
}

#[test]
fn typecheck_date_ordering_bool_logic_and_if_unification() {
    let env = TestEnv::new();
    let date_ok = bin(
        BinaryOp::Ge,
        Expr::SelfProp(env.props.date_prop),
        Expr::Literal(LiteralValue::Date(d(2024, 1, 1))),
    );
    let if_num = Expr::If {
        cond: Box::new(bin(
            BinaryOp::And,
            Expr::SelfProp(env.props.bool_prop),
            Expr::SelfProp(env.props.bool_prop2),
        )),
        then_branch: Box::new(Expr::SelfProp(env.props.int_prop)),
        else_branch: Box::new(Expr::Literal(LiteralValue::Rational(
            ExactRational::from_i64(2),
        ))),
    };
    let r_ok = env.make_rule(
        "date_if_ok",
        assert_body(bin(
            BinaryOp::And,
            date_ok,
            bin(BinaryOp::Ge, if_num, Expr::Literal(LiteralValue::Int(0))),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_ok]),
            &env.graph,
            &env.closure
        )
        .is_ok()
    );

    let bad_date_add = env.make_rule(
        "date_add",
        assert_body(bin(
            BinaryOp::Eq,
            bin(
                BinaryOp::Add,
                Expr::SelfProp(env.props.date_prop),
                Expr::Literal(LiteralValue::Int(1)),
            ),
            Expr::SelfProp(env.props.date_prop),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![bad_date_add]),
        &env.graph,
        &env.closure,
    )
    .expect_err("арифметика по Date");
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::IncompatibleDimension { .. }))
    );
}

#[test]
fn typecheck_aggregate_all_with_group_by_and_bound_var_prop_ok() {
    let env = TestEnv::new();
    let all_expr = Expr::Aggregate {
        op: AggregateOp::All,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: Some(env.rel_many),
        agg_scope: AggregationScope::PerStorey,
        group_by: Some(env.props.int_prop),
        filter: Some(Box::new(Expr::VarProp {
            var: "w".into(),
            prop: env.props.bool_prop,
        })),
        body: Some(Box::new(bin(
            BinaryOp::Ge,
            Expr::VarProp {
                var: "w".into(),
                prop: env.props.length,
            },
            Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(1),
                quantity: PhysicalQuantity::Length,
                unit: UnitOfMeasure::Meter,
            }),
        ))),
        result_unit: None,
    };
    let r = env.make_rule("agg_all_ok", assert_body(all_expr));
    let rep = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r]),
        &env.graph,
        &env.closure,
    )
    .expect("валидный Aggregate::All с group_by");
    assert_eq!(
        rep.rule_profiles["agg_all_ok"],
        DecidabilityProfile::AggregateBounded
    );
}

#[test]
fn merge_scopes_wave2_compact_parent_empty_include_dedup_and_limit() {
    let env = TestEnv::new();

    // 1. `bm == bm_p` сохраняет компактную форму родителя без распаковки (`include_subclasses == true`).
    let doc_sub = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.ext_wall, env.ext_wall],
            exclude_classes: vec![],
            include_subclasses: true,
            required_roles: vec![env.role_external, env.role_external],
            excluded_roles: vec![],
        }),
    };
    let ch_wide = ChapterScope {
        subject_scope: Some(OntologyScope::for_class(env.wall)),
        ..ChapterScope::default()
    };
    let merged = merge_scopes(&doc_sub, Some(&ch_wide), None, None, &env.closure)
        .expect("сужение ExtWall ∩ Wall");
    assert!(merged.subject_scope.include_subclasses);
    assert_eq!(merged.subject_scope.include_classes, vec![env.ext_wall]);
    assert_eq!(merged.subject_scope.required_roles, vec![env.role_external]);

    // 2. `parent = { include: [], exclude: [Wall], sub: true }` + `child = { include: [ExtWall], sub: false }`
    // обязан вычитать подклассы `Wall` (включая `ExtWall`) -> `EmptyClassIntersection`.
    let doc_excl_sub = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope {
            include_classes: vec![],
            exclude_classes: vec![env.wall, env.wall],
            include_subclasses: true,
            ..OntologyScope::default()
        }),
    };
    let ch_exact_child = ChapterScope {
        subject_scope: Some(OntologyScope {
            include_classes: vec![env.ext_wall],
            exclude_classes: vec![],
            include_subclasses: false,
            ..OntologyScope::default()
        }),
        ..ChapterScope::default()
    };
    assert_eq!(
        merge_scopes(
            &doc_excl_sub,
            Some(&ch_exact_child),
            None,
            None,
            &env.closure
        ),
        Err(ScopeError::EmptyClassIntersection)
    );

    // 3. Несжимаемое пересечение > `MAX_SCOPE_ITEMS` (513 общих подклассов) -> `ScopeLimitExceeded`.
    let mut g = OntologyGraph::with_upper_ontology();
    let wall = g.root_class_id(UpperRootKind::Wall).expect("Wall");
    let pa = g
        .add_class(
            "ParentA",
            "Родитель A",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .expect("ParentA");
    let pb = g
        .add_class(
            "ParentB",
            "Родитель B",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .expect("ParentB");
    let _ = g
        .add_class("OnlyA", "Только A", UpperRootKind::Wall, Some(pa), false)
        .expect("OnlyA");
    let _ = g
        .add_class("OnlyB", "Только B", UpperRootKind::Wall, Some(pb), false)
        .expect("OnlyB");
    for i in 0..=MAX_SCOPE_ITEMS {
        let c = g
            .add_class(
                format!("Common_{i}"),
                format!("Общий {i}"),
                UpperRootKind::Wall,
                Some(pa),
                false,
            )
            .expect("common");
        g.add_parent_edge(c, pb, false).expect("second parent");
    }
    let big_closure = g.build_closure().expect("closure");
    let doc_big = DocumentScope {
        regulatory: TestEnv::base_reg(),
        facility_scope: None,
        subject_scope: Some(OntologyScope::for_class(pa)),
    };
    let ch_big = ChapterScope {
        subject_scope: Some(OntologyScope::for_class(pb)),
        ..ChapterScope::default()
    };
    let expected_actual = u64::try_from(MAX_SCOPE_ITEMS + 1).expect("u64");
    assert_eq!(
        merge_scopes(&doc_big, Some(&ch_big), None, None, &big_closure),
        Err(ScopeError::ScopeLimitExceeded {
            actual: expected_actual,
            max: MAX_SCOPE_ITEMS,
        })
    );
}

#[test]
fn extract_selector_predicates_handles_mixed_and_empty_ranges() {
    let env = TestEnv::new();
    let mixed = Expr::InRange {
        expr: Box::new(Expr::SelfProp(env.props.int_prop)),
        min: Box::new(Expr::Literal(LiteralValue::Int(0))),
        max: Box::new(Expr::Literal(LiteralValue::Rational(
            ExactRational::new(5, 2).expect("5/2"),
        ))),
        inclusive_min: true,
        inclusive_max: true,
    };
    let empty_rng = Expr::InRange {
        expr: Box::new(Expr::SelfProp(env.props.int_prop)),
        min: Box::new(Expr::Literal(LiteralValue::Int(10))),
        max: Box::new(Expr::Literal(LiteralValue::Int(5))),
        inclusive_min: true,
        inclusive_max: true,
    };
    let ctx = bin(BinaryOp::And, mixed, empty_rng);
    let preds = extract_selector_predicates(&ctx);
    assert_eq!(preds.len(), 1);
    let sel = RuleSelector {
        facility_scope: None,
        subject_scope: OntologyScope::for_class(env.wall),
        regulatory_scope: TestEnv::base_reg(),
        context_predicates: preds,
    };
    assert!(sel.validate().is_ok());
}

#[test]
fn typecheck_wave2_sum_unit_round_assignable_count_roles_predicates_and_cap() {
    let mut env = TestEnv::new();

    // 1. `Aggregate(Sum, Area, result_unit: None)` -> `TypeMismatch`; с `Some(SquareMeter)` -> `Ok`.
    let mk_sum = |result_unit| Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "w".into(),
            prop: env.props.area,
        })),
        result_unit,
    };
    let r_sum_none = env.make_rule(
        "sum_no_unit",
        assert_body(bin(
            BinaryOp::Ge,
            mk_sum(None),
            Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(0),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            }),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_sum_none]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Sum по Area без result_unit");
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    let r_sum_ok = env.make_rule(
        "sum_with_unit",
        assert_body(bin(
            BinaryOp::Ge,
            mk_sum(Some(UnitOfMeasure::SquareMeter)),
            Expr::Literal(LiteralValue::Quantity {
                value: ExactRational::from_i64(0),
                quantity: PhysicalQuantity::Area,
                unit: UnitOfMeasure::SquareMeter,
            }),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_sum_ok]),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );

    // 2. `Round(Int, step=3/2)` -> `Rational` (не `ScalarInt`!), `Round(Rational, unit=Some(Percent))`
    // -> `ScalarQuantity(Dimensionless)`, а `assignable_to` отвергает `Rational`/`Dimensionless` в `ScalarInt`
    // и недопустимый `Enum("BAD")` из ветки `If`.
    let d_int = add_derived_prop(&mut env.graph, 2001, "d_int_w2", PropertyType::ScalarInt);
    let d_dim = add_derived_prop(
        &mut env.graph,
        2002,
        "d_dim_w2",
        qty_ty(PhysicalQuantity::Dimensionless),
    );
    let d_enum = add_derived_prop(
        &mut env.graph,
        2003,
        "d_enum_w2",
        PropertyType::ScalarEnum {
            allowed_values: vec!["I".into(), "II".into(), "III".into()],
        },
    );
    let mk_der = |prop_id, expr| DerivedPropertyDef {
        prop_id,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr,
        source_span: "w2".into(),
    };

    let round_half = Expr::Round {
        expr: Box::new(Expr::SelfProp(env.props.int_prop)),
        step: ExactRational::new(3, 2).expect("3/2"),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    let round_int = Expr::Round {
        expr: Box::new(Expr::SelfProp(env.props.int_prop)),
        step: ExactRational::from_i64(2),
        unit: None,
        mode: RoundMode::HalfUp,
    };
    let round_pct = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Rational(
            ExactRational::new(1, 2).expect("1/2"),
        ))),
        step: ExactRational::one(),
        unit: Some(UnitOfMeasure::Percent),
        mode: RoundMode::HalfUp,
    };

    // `Round(Int, step=3/2)` не присваивается в `ScalarInt`, а `Round(Int, step=2)` и `Round(Rat, Percent)` — да.
    let errs_half = typecheck_package(
        &env.make_pkg(vec![mk_der(d_int, round_half)], vec![], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Round(Int, 3/2) в ScalarInt");
    assert!(
        errs_half
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    assert!(
        typecheck_package(
            &env.make_pkg(
                vec![mk_der(d_int, round_int), mk_der(d_dim, round_pct)],
                vec![],
                vec![],
            ),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );

    // `Rational` и `Dimensionless` не присваиваются в `ScalarInt`.
    for bad_expr in [
        Expr::Literal(LiteralValue::Rational(ExactRational::from_i64(1))),
        Expr::SelfProp(env.props.dimless),
    ] {
        let errs_assign = typecheck_package(
            &env.make_pkg(vec![mk_der(d_int, bad_expr)], vec![], vec![]),
            &env.graph,
            &env.closure,
        )
        .expect_err("Rational/Dimensionless в ScalarInt");
        assert!(
            errs_assign
                .iter()
                .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
        );
    }

    // `Round(Rational, unit=Some(Meter))` — несовместимая размерность -> `TypeMismatch`.
    let round_bad_unit = Expr::Round {
        expr: Box::new(Expr::Literal(LiteralValue::Rational(ExactRational::one()))),
        step: ExactRational::one(),
        unit: Some(UnitOfMeasure::Meter),
        mode: RoundMode::HalfUp,
    };
    let errs_unit = typecheck_package(
        &env.make_pkg(vec![mk_der(d_dim, round_bad_unit)], vec![], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Round(Rat, Meter)");
    assert!(
        errs_unit
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    // `CellValue::Formula` при `output_type: PropertyType::Range` -> fail-fast `IrValidation(InvalidTable)`.
    let mut range_formula_tbl = TestEnv::range_length_table("t_rng_formula");
    range_formula_tbl.entries[0].cell = CellValue::Formula(Expr::SelfProp(env.props.length));
    let errs_range_formula = typecheck_package(
        &env.make_pkg(vec![], vec![range_formula_tbl], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Formula в Range-таблице");
    assert!(errs_range_formula.iter().any(|e| matches!(
        e,
        TypeError::IrValidation(IrValidationError::InvalidTable { table_id, .. })
            if table_id == "t_rng_formula"
    )));

    // Плохой `Enum("BAD")` из `else`-ветки `If` отвергается при присвоении в `ScalarEnum(["I","II","III"])`.
    let bad_if_enum = Expr::If {
        cond: Box::new(Expr::SelfProp(env.props.bool_prop)),
        then_branch: Box::new(Expr::Literal(LiteralValue::Enum("I".into()))),
        else_branch: Box::new(Expr::Literal(LiteralValue::Enum("BAD".into()))),
    };
    let errs_enum = typecheck_package(
        &env.make_pkg(vec![mk_der(d_enum, bad_if_enum)], vec![], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("плохой Enum из ветки If");
    assert!(
        errs_enum
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    // 3. `Count` с `body: Some(...)` -> ошибка.
    let bad_count = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
        result_unit: None,
    };
    let r_count = env.make_rule(
        "bad_count",
        assert_body(bin(
            BinaryOp::Ge,
            bad_count,
            Expr::Literal(LiteralValue::Int(0)),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_count]),
            &env.graph,
            &env.closure,
        )
        .is_err()
    );

    // 4. Конфликтующие роли в `RuleIr.selector.subject_scope` -> `ScopeError::ConflictingRoles`.
    let mut r_roles = env.make_rule(
        "bad_roles",
        assert_body(Expr::Literal(LiteralValue::Bool(true))),
    );
    r_roles.selector.subject_scope.required_roles = vec![env.role_external, env.role_internal];
    let errs_roles = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_roles]),
        &env.graph,
        &env.closure,
    )
    .expect_err("конфликт ролей в subject_scope");
    assert!(
        errs_roles
            .iter()
            .any(|e| matches!(e, TypeError::Scope(ScopeError::ConflictingRoles { .. })))
    );

    // 5. Несовместимый `context_predicates` (и `context: None` с предикатом, и `Area >= Int(5)`).
    let mut r_bad_pred = env.make_rule(
        "bad_pred",
        assert_body(Expr::Literal(LiteralValue::Bool(true))),
    );
    r_bad_pred.context = Some(Expr::Literal(LiteralValue::Bool(true)));
    r_bad_pred
        .selector
        .context_predicates
        .push(SelectorPredicate::PropCmp {
            prop: env.props.area,
            op: SelectorCmpOp::Ge,
            value: LiteralValue::Int(5),
        });
    let errs_pred = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_bad_pred]),
        &env.graph,
        &env.closure,
    )
    .expect_err("несовместимый context_predicate");
    assert!(
        errs_pred
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    let mut r_ctx_none = env.make_rule(
        "ctx_none_pred",
        assert_body(Expr::Literal(LiteralValue::Bool(true))),
    );
    r_ctx_none.context = None;
    r_ctx_none
        .selector
        .context_predicates
        .push(SelectorPredicate::PropBool {
            prop: env.props.bool_prop,
            expected: true,
        });
    let errs_cn = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_ctx_none]),
        &env.graph,
        &env.closure,
    )
    .expect_err("context: None с непустыми context_predicates");
    assert!(
        errs_cn
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    // 6. `TypeMismatch` на `ScalarEnum` из `MAX_IN_SET_ITEMS` (1 024) значений НЕ содержит сырые значения,
    // а общее число ошибок ограничено `MAX_TYPECHECK_ERRORS` (256).
    let secret_vals: Vec<String> = (0..MAX_IN_SET_ITEMS)
        .map(|i| format!("SECRET_ENUM_{i:04}"))
        .collect();
    let big_enum = env
        .graph
        .add_property(
            "big_secret_enum",
            "Большое перечисление",
            PropertyType::ScalarEnum {
                allowed_values: secret_vals,
            },
            None,
            JurisdictionProfile::Global,
            None,
        )
        .expect("big_enum");
    let cap = normacore_dsl::typecheck::MAX_TYPECHECK_ERRORS;
    let rules_300: Vec<RuleIr> = (0..(cap + 44))
        .map(|i| env.make_rule(&format!("r_cap_{i}"), assert_body(Expr::SelfProp(big_enum))))
        .collect();
    let errs_cap = typecheck_package(
        &env.make_pkg(vec![], vec![], rules_300),
        &env.graph,
        &env.closure,
    )
    .expect_err("300 ошибочных правил");
    assert_eq!(errs_cap.len(), cap);
    let rendered = errs_cap[0].to_string();
    assert!(rendered.contains("ScalarEnum"), "got: {rendered}");
    assert!(
        !rendered.contains("SECRET_ENUM_"),
        "утечка enum: {rendered}"
    );
}

#[test]
fn typecheck_wave3_incompatible_dimension_redaction_and_table_cycle_truncation() {
    let mut env = TestEnv::new();
    let secret_vals: Vec<String> = (0..MAX_IN_SET_ITEMS)
        .map(|i| format!("SECRET_ENUM_{i:04}"))
        .collect();
    let big_enum = env
        .graph
        .add_property(
            "big_enum_dim",
            "Перечисление",
            PropertyType::ScalarEnum {
                allowed_values: secret_vals,
            },
            None,
            JurisdictionProfile::Global,
            None,
        )
        .expect("big_enum_dim");

    // 1. `IncompatibleDimension` на `Add(SelfProp(big_enum), Literal(Int(1)))` не раскрывает `SECRET_ENUM_*`.
    let r_dim = env.make_rule(
        "r_enum_add",
        assert_body(bin(
            BinaryOp::Eq,
            bin(
                BinaryOp::Add,
                Expr::SelfProp(big_enum),
                Expr::Literal(LiteralValue::Int(1)),
            ),
            Expr::Literal(LiteralValue::Int(1)),
        )),
    );
    let errs = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_dim]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Add по ScalarEnum");
    let dim_err = errs
        .iter()
        .find(|e| matches!(e, TypeError::IncompatibleDimension { .. }))
        .expect("ожидалась IncompatibleDimension");
    let rendered = dim_err.to_string();
    assert!(rendered.contains("ScalarEnum"), "got: {rendered}");
    assert!(
        !rendered.contains("SECRET_ENUM_"),
        "утечка enum в IncompatibleDimension: {rendered}"
    );

    // 2. `TableCycle` при 20 таблицах усекается до 16 имён в `Display`.
    let tables_20: Vec<SmartTable> = (0..20)
        .map(|i| {
            let next = (i + 1) % 20;
            TestEnv::simple_int_table(
                &format!("t_{i:02}"),
                CellValue::Formula(Expr::TableLookup {
                    table_id: format!("t_{next:02}"),
                    args: vec![Expr::Literal(LiteralValue::Int(1))],
                }),
            )
        })
        .collect();
    let errs_cyc = typecheck_package(
        &env.make_pkg(vec![], tables_20, vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("цикл из 20 таблиц");
    let cyc_err = errs_cyc
        .iter()
        .find(|e| matches!(e, TypeError::TableCycle(ids) if ids.len() == 20))
        .expect("ожидалась TableCycle длины 20");
    let cyc_msg = cyc_err.to_string();
    assert!(cyc_msg.contains("... (+4)"), "got: {cyc_msg}");
    assert!(
        !cyc_msg.contains("t_19"),
        "не должно быть 20-й таблицы: {cyc_msg}"
    );
}

#[test]
fn typecheck_wave3_count_soundness_and_sum_unit_strictness() {
    let mut env = TestEnv::new();
    let d_cnt = add_derived_prop(
        &mut env.graph,
        2101,
        "d_cnt_w3",
        qty_ty(PhysicalQuantity::Count),
    );
    let d_occ = add_derived_prop(
        &mut env.graph,
        2102,
        "d_occ_w3",
        qty_ty(PhysicalQuantity::OccupantDensity),
    );
    let mk_der = |prop_id, expr| DerivedPropertyDef {
        prop_id,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr,
        source_span: "w3".into(),
    };
    let agg_count = || Expr::Aggregate {
        op: AggregateOp::Count,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };

    // `DerivedPropertyDef(Count) = Aggregate(Count)` -> `TypeMismatch` (Int не присваивается в Count).
    let errs_cnt = typecheck_package(
        &env.make_pkg(vec![mk_der(d_cnt, agg_count())], vec![], vec![]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Int в слот Count");
    assert!(
        errs_cnt
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    // `If(cond, Int, Qty(Count))` -> `TypeMismatch`.
    let bad_if = Expr::If {
        cond: Box::new(Expr::SelfProp(env.props.bool_prop)),
        then_branch: Box::new(Expr::Literal(LiteralValue::Int(1))),
        else_branch: Box::new(Expr::SelfProp(env.props.count_qty)),
    };
    let r_if = env.make_rule(
        "if_int_count",
        assert_body(bin(
            BinaryOp::Eq,
            bad_if,
            Expr::SelfProp(env.props.count_qty),
        )),
    );
    let errs_if = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_if]),
        &env.graph,
        &env.closure,
    )
    .expect_err("If(Int, Count)");
    assert!(
        errs_if
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );

    // `DerivedPropertyDef(Count) = Aggregate(Count) * Literal(1 Piece)` и `Count / Area = OccupantDensity` -> `Ok`.
    let one_piece = Expr::Literal(LiteralValue::Quantity {
        value: ExactRational::one(),
        quantity: PhysicalQuantity::Count,
        unit: UnitOfMeasure::Piece,
    });
    let cnt_mul = bin(BinaryOp::Mul, agg_count(), one_piece);
    let occ_div = bin(
        BinaryOp::Div,
        Expr::SelfProp(env.props.count_qty),
        Expr::SelfProp(env.props.area),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(
                vec![mk_der(d_cnt, cnt_mul), mk_der(d_occ, occ_div)],
                vec![],
                vec![]
            ),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );

    // `Sum` строгий: `Count` требует `Some(Piece)`, `ScalarInt` требует `None`.
    let mk_sum = |prop, result_unit| Expr::Aggregate {
        op: AggregateOp::Sum,
        var: "w".into(),
        target_scope: OntologyScope::for_class(env.wall),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: Some(Box::new(Expr::VarProp {
            var: "w".into(),
            prop,
        })),
        result_unit,
    };
    let r_sum_cnt_none = env.make_rule(
        "sum_cnt_none",
        assert_body(bin(
            BinaryOp::Ge,
            mk_sum(env.props.count_qty, None),
            Expr::SelfProp(env.props.count_qty),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_sum_cnt_none]),
            &env.graph,
            &env.closure,
        )
        .is_err()
    );

    let r_sum_int_pct = env.make_rule(
        "sum_int_pct",
        assert_body(bin(
            BinaryOp::Ge,
            mk_sum(env.props.int_prop, Some(UnitOfMeasure::Percent)),
            Expr::Literal(LiteralValue::Int(0)),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_sum_int_pct]),
            &env.graph,
            &env.closure,
        )
        .is_err()
    );

    let r_sum_ok = env.make_rule(
        "sum_ok",
        assert_body(bin(
            BinaryOp::And,
            bin(
                BinaryOp::Ge,
                mk_sum(env.props.count_qty, Some(UnitOfMeasure::Piece)),
                Expr::SelfProp(env.props.count_qty),
            ),
            bin(
                BinaryOp::Ge,
                mk_sum(env.props.int_prop, None),
                Expr::Literal(LiteralValue::Int(0)),
            ),
        )),
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_sum_ok]),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );
}

#[test]
fn typecheck_wave3_document_scope_and_nested_conflicting_roles() {
    let env = TestEnv::new();
    let ghost_cls = ClassId(99_901);
    let ghost_role = RoleId(99_902);
    let mut pkg = env.make_pkg(vec![], vec![], vec![]);
    pkg.document_scope.facility_scope = Some(OntologyScope {
        include_classes: vec![ghost_cls],
        exclude_classes: vec![],
        include_subclasses: true,
        required_roles: vec![ghost_role],
        excluded_roles: vec![],
    });
    pkg.document_scope.subject_scope = Some(OntologyScope {
        include_classes: vec![env.wall],
        exclude_classes: vec![env.wall],
        include_subclasses: true,
        required_roles: vec![env.role_external, env.role_internal],
        excluded_roles: vec![],
    });
    let errs = typecheck_package(&pkg, &env.graph, &env.closure).expect_err("document_scope");
    assert!(errs.contains(&TypeError::UnknownClass(ghost_cls)));
    assert!(errs.contains(&TypeError::UnknownRole(ghost_role)));
    assert!(errs.contains(&TypeError::Scope(ScopeError::EmptyClassIntersection)));
    assert!(
        errs.iter()
            .any(|e| matches!(e, TypeError::Scope(ScopeError::ConflictingRoles { .. })))
    );

    // Конфликтующие роли в `Aggregate.target_scope` и `SpatialCall.target_scope`.
    let bad_roles_scope = OntologyScope {
        include_classes: vec![env.wall],
        exclude_classes: vec![],
        include_subclasses: true,
        required_roles: vec![env.role_external, env.role_internal],
        excluded_roles: vec![],
    };
    let agg = Expr::Aggregate {
        op: AggregateOp::Count,
        var: "w".into(),
        target_scope: bad_roles_scope.clone(),
        via_relation: None,
        agg_scope: AggregationScope::PerStorey,
        group_by: None,
        filter: None,
        body: None,
        result_unit: None,
    };
    let spatial = Expr::SpatialCall {
        predicate: SpatialPredicateKind::Intersects,
        locality: SpatialLocality::SameStorey,
        target_scope: Some(bad_roles_scope),
        params: vec![],
    };
    let r = env.make_rule(
        "nested_roles",
        assert_body(bin(
            BinaryOp::And,
            bin(BinaryOp::Ge, agg, Expr::Literal(LiteralValue::Int(0))),
            spatial,
        )),
    );
    let errs2 = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r]),
        &env.graph,
        &env.closure,
    )
    .expect_err("конфликт ролей в Aggregate и SpatialCall");
    let conflict_cnt = errs2
        .iter()
        .filter(|e| matches!(e, TypeError::Scope(ScopeError::ConflictingRoles { .. })))
        .count();
    assert_eq!(conflict_cnt, 2, "got: {errs2:?}");
}

#[test]
fn typecheck_wave3_cross_ref_profile_cycle_depth_fail_closed_and_slope_commutativity() {
    let env = TestEnv::new();

    // 1. `ProfileCache` наследует `SpatialOracle` через `TableCheck -> SmartTable -> CrossRef -> Rule(SpatialCall)`
    // и не зацикливается при взаимном цикле `CrossRef <-> Rule`.
    let mut t_xref = TestEnv::simple_int_table("t_xref", CellValue::CrossRef("7.2.1".into()));
    t_xref.entries.push(TableEntry {
        keys: vec![AxisKey::Exact(LiteralValue::Int(2))],
        cell: CellValue::CrossRef("7.1.1".into()),
    });
    let mut r_caller = env.make_rule(
        "r_caller",
        RuleBody::TableCheck {
            table_id: "t_xref".into(),
            args: vec![Expr::Literal(LiteralValue::Int(1))],
            target_expr: Expr::SelfProp(env.props.int_prop),
            cmp: TableCmpOp::Le,
            alternatives: AlternativeCompliance::default(),
        },
    );
    r_caller.clause_id = "7.1.1".into();
    let mut r_spatial = env.make_rule(
        "r_spatial",
        assert_body(bin(
            BinaryOp::And,
            Expr::SpatialCall {
                predicate: SpatialPredicateKind::Intersects,
                locality: SpatialLocality::SameStorey,
                target_scope: None,
                params: vec![],
            },
            bin(
                BinaryOp::Eq,
                Expr::TableLookup {
                    table_id: "t_xref".into(),
                    args: vec![Expr::Literal(LiteralValue::Int(2))],
                },
                Expr::SelfProp(env.props.int_prop),
            ),
        )),
    );
    r_spatial.clause_id = "7.2.1".into();
    let rep = typecheck_package(
        &env.make_pkg(vec![], vec![t_xref], vec![r_caller, r_spatial]),
        &env.graph,
        &env.closure,
    )
    .expect("цикл CrossRef валиден");
    assert_eq!(
        rep.rule_profiles["r_caller"],
        DecidabilityProfile::SpatialOracle
    );
    assert_eq!(
        rep.rule_profiles["r_spatial"],
        DecidabilityProfile::SpatialOracle
    );

    // 2. `infer_rule_profile` на дереве глубже `MAX_EXPR_DEPTH` возвращает Fail-Closed `SpatialOracle`.
    let mut deep = Expr::Literal(LiteralValue::Bool(true));
    for _ in 0..=(MAX_EXPR_DEPTH + 2) {
        deep = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(deep),
        };
    }
    let r_deep = env.make_rule("r_deep_prof", assert_body(deep));
    assert_eq!(
        infer_rule_profile(&r_deep, &HashMap::new(), &HashMap::new()),
        DecidabilityProfile::SpatialOracle
    );

    // 3. Коммутативность `si_mul_div`: `Slope * Dimensionless == Dimensionless * Slope == Slope`.
    let r_sd = env.make_rule(
        "slope_dim",
        assert_body(bin(
            BinaryOp::Eq,
            bin(
                BinaryOp::Add,
                bin(
                    BinaryOp::Mul,
                    Expr::SelfProp(env.props.slope),
                    Expr::SelfProp(env.props.dimless),
                ),
                Expr::SelfProp(env.props.length),
            ),
            Expr::SelfProp(env.props.length),
        )),
    );
    let r_ds = env.make_rule(
        "dim_slope",
        assert_body(bin(
            BinaryOp::Eq,
            bin(
                BinaryOp::Add,
                bin(
                    BinaryOp::Mul,
                    Expr::SelfProp(env.props.dimless),
                    Expr::SelfProp(env.props.slope),
                ),
                Expr::SelfProp(env.props.length),
            ),
            Expr::SelfProp(env.props.length),
        )),
    );
    let errs_comm = typecheck_package(
        &env.make_pkg(vec![], vec![], vec![r_sd, r_ds]),
        &env.graph,
        &env.closure,
    )
    .expect_err("Slope + Length -> IncompatibleDimension");
    let left_types: Vec<&ExprType> = errs_comm
        .iter()
        .filter_map(|e| match e {
            TypeError::IncompatibleDimension {
                op: "Add", left, ..
            } => Some(left),
            _ => None,
        })
        .collect();
    let expected_slope = ExprType::Property(qty_ty(PhysicalQuantity::Slope));
    assert_eq!(left_types, vec![&expected_slope, &expected_slope]);
}

#[test]
fn typecheck_group_by_rejects_non_scalar_and_accepts_scalars() {
    let mut env = TestEnv::new();
    let mut add_p = |code: &str, vt: PropertyType| -> PropId {
        env.graph
            .add_property(code, code, vt, None, JurisdictionProfile::Global, None)
            .expect("добавление тестового свойства")
    };
    let arr_prop = add_p(
        "arr_ints",
        PropertyType::Array {
            item_type: Box::new(PropertyType::ScalarInt),
        },
    );
    let struct_prop = add_p(
        "struct_meta",
        PropertyType::Struct {
            fields: vec![StructFieldDef {
                name: "flag".to_owned(),
                field_type: PropertyType::ScalarInt,
                required: true,
            }],
        },
    );
    let range_prop = add_p(
        "range_len",
        PropertyType::Range {
            quantity: PhysicalQuantity::Length,
            canonical_unit: UnitOfMeasure::Meter,
        },
    );
    let str_prop = add_p("label_str", PropertyType::ScalarString);

    let mk_rule = |op: AggregateOp, gb: PropId| {
        env.make_rule(
            "r_group_by",
            assert_body(Expr::Aggregate {
                op,
                var: "w".into(),
                target_scope: OntologyScope::for_class(env.wall),
                via_relation: None,
                agg_scope: AggregationScope::PerStorey,
                group_by: Some(gb),
                filter: None,
                body: Some(Box::new(Expr::VarProp {
                    var: "w".into(),
                    prop: env.props.bool_prop,
                })),
                result_unit: None,
            }),
        )
    };

    // Нескалярные типы (`Array`, `Struct`, `Range`) обязаны отклоняться с `TypeMismatch`.
    for (bad_prop, kind) in [
        (arr_prop, "Array"),
        (struct_prop, "Struct"),
        (range_prop, "Range(Length)"),
    ] {
        for op in [AggregateOp::All, AggregateOp::Any] {
            let errs = typecheck_package(
                &env.make_pkg(vec![], vec![], vec![mk_rule(op, bad_prop)]),
                &env.graph,
                &env.closure,
            )
            .expect_err("нескалярный group_by обязан отклоняться");
            assert!(
                errs.iter()
                    .any(|e| matches!(e, TypeError::TypeMismatch { actual, .. } if actual == kind)),
                "для {kind} ({op:?}) ожидался TypeMismatch, получено: {errs:?}"
            );
        }
    }

    // Все 7 скалярных сравнимых типов допустимы в `group_by` для `All` и `Any`.
    let scalars = [
        env.props.length,
        env.props.int_prop,
        env.props.bool_prop,
        str_prop,
        env.props.enum_prop,
        env.props.date_prop,
        env.props.fire_prop,
    ];
    for pid in scalars {
        for op in [AggregateOp::All, AggregateOp::Any] {
            typecheck_package(
                &env.make_pkg(vec![], vec![], vec![mk_rule(op, pid)]),
                &env.graph,
                &env.closure,
            )
            .expect("скалярный group_by обязан проходить тайпчекер");
        }
    }
}

#[test]
fn typecheck_profile_cache_cross_ref_clause_node_scale_and_direction() {
    let env = TestEnv::new();
    // 50 таблиц x 20 ячеек CrossRef("9.9.9") x 50 правил пункта "9.9.9" (одно с SpatialCall).
    let tables: Vec<SmartTable> = (0..50usize)
        .map(|i| SmartTable {
            id: format!("t_xref_{i}"),
            source_span: format!("Табл. {i}"),
            axes: vec![TableAxis {
                name: "k".to_owned(),
                domain: TableDomain::IntRange { min: 1, max: 20 },
                match_mode: AxisMatchMode::Exact,
                unit: None,
            }],
            interpolation: InterpolationMode::ExactMatch,
            output_type: PropertyType::ScalarInt,
            output_unit: None,
            entries: (1..=20i64)
                .map(|k| TableEntry {
                    keys: vec![AxisKey::Exact(LiteralValue::Int(k))],
                    cell: CellValue::CrossRef("9.9.9".into()),
                })
                .collect(),
            modifier_policy: ModifierPolicy::Cumulative,
            modifiers: vec![],
        })
        .collect();

    let mut rules = Vec::with_capacity(100);
    for i in 0..50usize {
        let expr = if i == 49 {
            Expr::SpatialCall {
                predicate: SpatialPredicateKind::Intersects,
                locality: SpatialLocality::SameStorey,
                target_scope: None,
                params: vec![],
            }
        } else {
            Expr::SelfProp(env.props.bool_prop)
        };
        let mut r = env.make_rule(&format!("r_target_{i}"), assert_body(expr));
        r.clause_id = "9.9.9".into();
        rules.push(r);
    }
    for i in 0..50usize {
        let mut caller = env.make_rule(
            &format!("r_caller_{i}"),
            RuleBody::TableCheck {
                table_id: format!("t_xref_{i}"),
                args: vec![Expr::Literal(LiteralValue::Int(1))],
                target_expr: Expr::SelfProp(env.props.int_prop),
                cmp: TableCmpOp::Le,
                alternatives: AlternativeCompliance::default(),
            },
        );
        caller.clause_id = format!("10.{i}");
        rules.push(caller);
    }

    let rep = typecheck_package(
        &env.make_pkg(vec![], tables, rules),
        &env.graph,
        &env.closure,
    )
    .expect("массовый граф CrossRef через clause_node валиден");

    for i in 0..50usize {
        assert_eq!(
            rep.rule_profiles[&format!("r_caller_{i}")],
            DecidabilityProfile::SpatialOracle
        );
    }
    assert_eq!(
        rep.rule_profiles["r_target_49"],
        DecidabilityProfile::SpatialOracle
    );
    // Линейное правило того же пункта `9.9.9` не должно получать профиль соседей назад от `clause_node`.
    assert_eq!(
        rep.rule_profiles["r_target_0"],
        DecidabilityProfile::DecidableLinear
    );
}

#[test]
fn typecheck_scalar_int_table_lookup_interpolation_modifiers_target_scope_and_csc_pipeline() {
    let mut env = TestEnv::new();
    let d_int = add_derived_prop(&mut env.graph, 2101, "d_int_tbl", PropertyType::ScalarInt);
    let mk_int_tbl = |id: &str, interp: InterpolationMode, mods: Vec<TableModifier>| SmartTable {
        id: id.into(),
        source_span: "СН табл.".into(),
        axes: vec![TableAxis {
            name: "x".into(),
            domain: TableDomain::RationalRange {
                min: ExactRational::zero(),
                max: ExactRational::from_i64(10),
                inclusive_min: true,
                inclusive_max: true,
            },
            unit: None,
            match_mode: if interp == InterpolationMode::ExactMatch {
                AxisMatchMode::Exact
            } else {
                AxisMatchMode::Interpolate
            },
        }],
        output_type: PropertyType::ScalarInt,
        output_unit: None,
        interpolation: interp,
        entries: vec![
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(0))],
                cell: CellValue::Value(LiteralValue::Int(1)),
            },
            TableEntry {
                keys: vec![AxisKey::Exact(LiteralValue::Int(10))],
                cell: CellValue::Value(LiteralValue::Int(5)),
            },
        ],
        modifiers: mods,
        modifier_policy: ModifierPolicy::Cumulative,
    };

    let t_interp = mk_int_tbl(
        "t_int_interp",
        InterpolationMode::Interpolate1D { axis: 0 },
        vec![],
    );
    let t_frac_mod = mk_int_tbl(
        "t_int_frac",
        InterpolationMode::ExactMatch,
        vec![TableModifier {
            id: "m_half".into(),
            when: Expr::SelfProp(env.props.bool_prop),
            op: ModifierOp::Scale(ExactRational::new(3, 2).expect("3/2")),
            source_note: "x1.5".into(),
        }],
    );
    let t_exact_mod = mk_int_tbl(
        "t_int_exact",
        InterpolationMode::ExactMatch,
        vec![TableModifier {
            id: "m_two".into(),
            when: Expr::SelfProp(env.props.bool_prop),
            op: ModifierOp::Scale(ExactRational::from_i64(2)),
            source_note: "x2".into(),
        }],
    );

    let mk_lookup = |tid: &str| Expr::TableLookup {
        table_id: tid.into(),
        args: vec![Expr::Literal(LiteralValue::Int(5))],
    };
    let mk_der = |expr| DerivedPropertyDef {
        prop_id: d_int,
        owner_scope: OntologyScope::for_class(env.wall),
        layer: 1,
        depends_on: vec![],
        expr,
        source_span: "p".into(),
    };

    // Интерполяция и дробный модификатор на `ScalarInt` дают `ExprType::Rational` -> без `Round` нельзя в `ScalarInt`.
    for (tbl, tid) in [
        (t_interp.clone(), "t_int_interp"),
        (t_frac_mod, "t_int_frac"),
    ] {
        let errs = typecheck_package(
            &env.make_pkg(vec![mk_der(mk_lookup(tid))], vec![tbl], vec![]),
            &env.graph,
            &env.closure,
        )
        .expect_err("Rational без Round в ScalarInt");
        assert!(
            errs.iter()
                .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
        );
    }
    // `TableLookup` на `ScalarInt` с `Interpolate1D` -> `ExprType::Rational`: напрямую в `IntRange`-ось
    // отклоняется, а через `Round(step=1, unit=Some(Piece))` (`ScalarQuantity(Count)`) — принимается!
    let t_int_axis = SmartTable {
        id: "t_int_axis".into(),
        source_span: "СН ось".into(),
        axes: vec![TableAxis {
            name: "n".into(),
            domain: TableDomain::IntRange { min: 0, max: 10 },
            unit: None,
            match_mode: AxisMatchMode::Range,
        }],
        output_type: PropertyType::ScalarBool,
        output_unit: None,
        interpolation: InterpolationMode::ExactMatch,
        entries: vec![TableEntry {
            keys: vec![AxisKey::IntRange { min: 0, max: 10 }],
            cell: CellValue::Value(LiteralValue::Bool(true)),
        }],
        modifiers: vec![],
        modifier_policy: ModifierPolicy::Cumulative,
    };
    let bad_axis_rule = env.make_rule(
        "r_bad_int_axis",
        assert_body(Expr::TableLookup {
            table_id: "t_int_axis".into(),
            args: vec![mk_lookup("t_int_interp")],
        }),
    );
    let bad_axis_errs = typecheck_package(
        &env.make_pkg(
            vec![],
            vec![t_interp.clone(), t_int_axis.clone()],
            vec![bad_axis_rule],
        ),
        &env.graph,
        &env.closure,
    )
    .expect_err("Rational на IntRange-оси");
    assert!(
        bad_axis_errs
            .iter()
            .any(|e| matches!(e, TypeError::TypeMismatch { .. }))
    );
    let rounded_piece = Expr::Round {
        expr: Box::new(mk_lookup("t_int_interp")),
        step: ExactRational::one(),
        unit: Some(UnitOfMeasure::Piece),
        mode: RoundMode::HalfUp,
    };
    let ok_axis_rule = env.make_rule(
        "r_ok_int_axis",
        assert_body(Expr::TableLookup {
            table_id: "t_int_axis".into(),
            args: vec![rounded_piece],
        }),
    );
    let rounded_int_ok = Expr::Round {
        expr: Box::new(mk_lookup("t_int_interp")),
        step: ExactRational::one(),
        unit: None,
        mode: RoundMode::Ceil,
    };
    let rounded_half_err = Expr::Round {
        expr: Box::new(mk_lookup("t_int_interp")),
        step: ExactRational::new(1, 2).expect("1/2"),
        unit: None,
        mode: RoundMode::Ceil,
    };
    assert!(
        typecheck_package(
            &env.make_pkg(
                vec![mk_der(rounded_int_ok)],
                vec![t_interp.clone(), t_int_axis],
                vec![ok_axis_rule],
            ),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );
    assert!(
        typecheck_package(
            &env.make_pkg(vec![mk_der(rounded_half_err)], vec![t_interp], vec![]),
            &env.graph,
            &env.closure,
        )
        .is_err()
    );
    assert!(
        typecheck_package(
            &env.make_pkg(
                vec![mk_der(mk_lookup("t_int_exact"))],
                vec![t_exact_mod],
                vec![]
            ),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );

    // Пустой `target_scope` (`Wall \ Wall` и `[]`) в `Aggregate` и `SpatialCall` -> `EmptyClassIntersection`.
    let empty_diff = OntologyScope {
        include_classes: vec![env.wall],
        exclude_classes: vec![env.wall],
        ..OntologyScope::default()
    };
    let r_empty_agg = env.make_rule(
        "r_empty_agg",
        assert_body(Expr::Aggregate {
            op: AggregateOp::All,
            var: "x".into(),
            target_scope: empty_diff.clone(),
            via_relation: None,
            agg_scope: AggregationScope::PerFederation,
            group_by: None,
            filter: None,
            body: Some(Box::new(Expr::Literal(LiteralValue::Bool(true)))),
            result_unit: None,
        }),
    );
    let r_empty_sp = env.make_rule(
        "r_empty_sp",
        assert_body(Expr::SpatialCall {
            predicate: SpatialPredicateKind::Intersects,
            locality: SpatialLocality::SameStorey,
            target_scope: Some(OntologyScope::default()),
            params: vec![],
        }),
    );
    for r in [r_empty_agg, r_empty_sp] {
        let errs = typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r]),
            &env.graph,
            &env.closure,
        )
        .expect_err("пустой target_scope");
        assert!(
            errs.iter()
                .any(|e| matches!(e, TypeError::Scope(ScopeError::EmptyClassIntersection)))
        );
    }

    // Конвейер `extract_selector_predicates -> typecheck_package -> is_pushdown_safe`:
    // `FireRating` и пустой `InSet` пропускаются, а `(ScalarInt, Quantity(Count, Piece))` принимается!
    let fire_eq = bin(
        BinaryOp::Eq,
        Expr::SelfProp(env.props.fire_prop),
        Expr::Literal(LiteralValue::FireRating(FireResistanceRating {
            r: Some(45),
            e: Some(45),
            i: Some(45),
            w: None,
            s: None,
        })),
    );
    let int_vs_piece = bin(
        BinaryOp::Ge,
        Expr::SelfProp(env.props.int_prop),
        Expr::Literal(LiteralValue::Quantity {
            value: ExactRational::from_i64(2),
            quantity: PhysicalQuantity::Count,
            unit: UnitOfMeasure::Piece,
        }),
    );
    let empty_in = Expr::InSet {
        expr: Box::new(Expr::SelfProp(env.props.int_prop)),
        values: vec![],
    };
    let ctx = bin(
        BinaryOp::And,
        fire_eq,
        bin(BinaryOp::And, int_vs_piece, empty_in),
    );
    let preds = extract_selector_predicates(&ctx);
    assert_eq!(preds.len(), 1);
    let mut r_pipe = env.make_rule(
        "r_pipe",
        assert_body(Expr::Literal(LiteralValue::Bool(true))),
    );
    r_pipe.context = Some(ctx);
    r_pipe.selector.context_predicates = preds;
    assert!(
        typecheck_package(
            &env.make_pkg(vec![], vec![], vec![r_pipe.clone()]),
            &env.graph,
            &env.closure,
        )
        .is_ok()
    );
    assert!(r_pipe.is_pushdown_safe(&env.graph, &[]));
}
