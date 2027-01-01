//! Комплексные тесты Closed-World `T-Box` валидатора (`TBoxValidator`, Pitfall Gate),
//! детерминированного экспорта/импорта `OWL 2` (`Turtle 1.1` / `JSON-LD`) и `SKOS`,
//! а также стресс-проверка масштабирования на 100 000 классов (`< 200 мс` в release).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use proptest::prelude::*;
use serde_json::{Value, json};

use normacore_core::{
    Cardinality, ClassDefinition, ClassId, ClassLifecycle, ClassMutability, ClassPropertyBinding,
    DisjointExplanation, ExactRational, ExportError, FireResistanceRating, Jurisdiction,
    JurisdictionProfile, MaterialLayer, MeasurementMethod, NormDate, OntologyGraph, OntologyScope,
    ParentEdge, PhysicalQuantity, PropId, PropertyType, PropertyValue, RelationDefinition,
    RelationId, RoleDefinition, RoleDisjointExplanation, RoleId, StructFieldDef, TBoxIssue,
    TBoxIssueKind, TBoxSeverity, TBoxValidator, UnitOfMeasure, UpperRoleKind, UpperRootKind,
    export_owl_jsonld, export_owl_turtle, export_skos_turtle, import_owl_jsonld,
};

/// Вспомогательные конструкторы, проверки путей и генератор 100 000-классового графа.
#[cfg(test)]
mod support {
    use super::*;

    /// Целевое число классов для стресс-тестов производительности валидатора.
    pub const STRESS_CLASS_COUNT: usize = 100_000;

    /// Десять независимых физических корней для генерации 100K таксономии.
    pub const BRANCH_ROOTS: [UpperRootKind; 10] = [
        UpperRootKind::Wall,
        UpperRootKind::Slab,
        UpperRootKind::Door,
        UpperRootKind::Window,
        UpperRootKind::Column,
        UpperRootKind::Beam,
        UpperRootKind::Pipe,
        UpperRootKind::Duct,
        UpperRootKind::Space,
        UpperRootKind::Equipment,
    ];

    /// Создаёт точное рациональное число `ExactRational` из числителя и знаменателя.
    pub fn rat(num: i128, den: i128) -> ExactRational {
        ExactRational::new(num, den).expect("тестовый знаменатель обязан быть ненулевым")
    }

    /// Детерминированный генератор псевдослучайных чисел (`xorshift64*`) для `proptest`.
    pub struct SplitRng(u64);

    impl SplitRng {
        /// Инициализирует генератор ненулевым начальным состоянием.
        pub const fn new(seed: u64) -> Self {
            Self(if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            })
        }

        /// Возвращает следующее псевдослучайное `u64`.
        pub fn next_u64(&mut self) -> u64 {
            let mut state = self.0;
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            self.0 = state;
            state.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
    }

    /// Добавляет дочерний класс с `has_attached_rules = true`, чтобы избежать шума от обёрток.
    pub fn add_semantic_class(
        graph: &mut OntologyGraph,
        code: &str,
        label_ru: &str,
        root: UpperRootKind,
        parent: ClassId,
    ) -> ClassId {
        let class_id = graph
            .add_class(code, label_ru, root, Some(parent), false)
            .expect("добавление тестового класса должно завершаться успешно");
        graph
            .set_class_has_attached_rules(class_id, true)
            .expect("установка флага правил обязана завершаться успешно");
        class_id
    }

    /// Формирует расширяемое `ClassDefinition` с произвольным `ClassId` для негативных тестов.
    pub fn raw_class(
        id: ClassId,
        code: &str,
        label_ru: &str,
        root: UpperRootKind,
        parents: Vec<ParentEdge>,
        has_attached_rules: bool,
    ) -> ClassDefinition {
        ClassDefinition {
            id,
            code: code.to_owned(),
            label_ru: label_ru.to_owned(),
            root,
            parents,
            own_properties: Vec::new(),
            disjoint_with: Vec::new(),
            equivalent_to: Vec::new(),
            external_uris: Vec::new(),
            mutability: ClassMutability::Extensible,
            lifecycle: ClassLifecycle::Active,
            is_abstract: false,
            has_attached_rules,
        }
    }

    /// Формирует расширяемое `RoleDefinition` с произвольным `RoleId`.
    pub fn raw_role(
        id: RoleId,
        code: &str,
        label_ru: &str,
        parents: Vec<RoleId>,
        applicable_to: OntologyScope,
    ) -> RoleDefinition {
        RoleDefinition {
            id,
            code: code.to_owned(),
            label_ru: label_ru.to_owned(),
            parents,
            applicable_to,
            disjoint_with: Vec::new(),
            external_uris: Vec::new(),
            mutability: ClassMutability::Extensible,
            lifecycle: ClassLifecycle::Active,
        }
    }

    /// Проверяет, что каждый шаг пути `path` классов — реальное ребро в `parents` или `equivalent_to`.
    pub fn is_valid_class_path(
        graph: &OntologyGraph,
        path: &[ClassId],
        start: ClassId,
        end: ClassId,
    ) -> bool {
        if path.first().copied() != Some(start) || path.last().copied() != Some(end) {
            return false;
        }
        path.windows(2).all(|pair| {
            let src = pair[0];
            let dst = pair[1];
            graph.class(src).is_some_and(|cls| {
                cls.parents.iter().any(|edge| edge.parent == dst)
                    || cls.equivalent_to.contains(&dst)
            })
        })
    }

    /// Проверяет, что каждый шаг пути `path` ролей — реальное ребро в `parents`.
    pub fn is_valid_role_path(
        graph: &OntologyGraph,
        path: &[RoleId],
        start: RoleId,
        end: RoleId,
    ) -> bool {
        if path.first().copied() != Some(start) || path.last().copied() != Some(end) {
            return false;
        }
        path.windows(2).all(|pair| {
            let src = pair[0];
            let dst = pair[1];
            graph
                .role(src)
                .is_some_and(|role| role.parents.contains(&dst))
        })
    }

    /// Возвращает все найденные `DisjointExplanation` из списка находок отчёта.
    pub fn extract_disjoint_explanations(issues: &[TBoxIssue]) -> Vec<&DisjointExplanation> {
        issues
            .iter()
            .filter_map(|issue| match &issue.kind {
                TBoxIssueKind::UnsatisfiableClass(expl) => Some(expl),
                _ => None,
            })
            .collect()
    }

    /// Возвращает все найденные `RoleDisjointExplanation` из списка находок отчёта.
    pub fn extract_role_disjoint_explanations(
        issues: &[TBoxIssue],
    ) -> Vec<&RoleDisjointExplanation> {
        issues
            .iter()
            .filter_map(|issue| match &issue.kind {
                TBoxIssueKind::UnsatisfiableRole(expl) => Some(expl),
                _ => None,
            })
            .collect()
    }

    /// Строит детерминированный синтетический `T-Box` граф ровно на 100 000 активных классов
    /// поверх `OntologyGraph::with_upper_ontology()`.
    ///
    /// Возвращает `(graph, deep_wall_leaf, deep_door_node)` для проверки чистого графа
    /// и сценария с инъекцией единственного глубокого конфликта `DisjointWith`.
    pub fn build_synthetic_tbox_100k() -> (OntologyGraph, ClassId, ClassId) {
        let mut graph = OntologyGraph::with_upper_ontology();
        let mut next_id = graph
            .classes()
            .iter()
            .map(|cls| cls.id.0)
            .max()
            .map_or(0, |max_id| max_id.saturating_add(1));

        let mut push_cls = |g: &mut OntologyGraph,
                            root: UpperRootKind,
                            parents: Vec<ParentEdge>,
                            is_abstract: bool,
                            has_rules: bool|
         -> ClassId {
            let raw = next_id;
            next_id = raw.saturating_add(1);
            let cid = ClassId(raw);
            g.add_class_unchecked(ClassDefinition {
                id: cid,
                code: format!("StressCls_{raw}"),
                label_ru: format!("Класс масштаба {raw}"),
                root,
                parents,
                own_properties: Vec::new(),
                disjoint_with: Vec::new(),
                equivalent_to: Vec::new(),
                external_uris: Vec::new(),
                mutability: ClassMutability::Extensible,
                lifecycle: ClassLifecycle::Active,
                is_abstract,
                has_attached_rules: has_rules,
            });
            cid
        };

        let mut level4_pool: Vec<(UpperRootKind, ClassId, ClassId)> = Vec::with_capacity(80_000);
        let mut sample_door_node = None;

        for root_kind in BRANCH_ROOTS {
            let root_id = graph
                .root_class_id(root_kind)
                .expect("замороженный корень обязан присутствовать");

            let mut level1_nodes = Vec::with_capacity(10);
            for _ in 0..10usize {
                level1_nodes.push(push_cls(
                    &mut graph,
                    root_kind,
                    vec![ParentEdge {
                        parent: root_id,
                        is_primary: true,
                    }],
                    true,
                    false,
                ));
            }
            let mut mixin_nodes = Vec::with_capacity(4);
            for _ in 0..4usize {
                mixin_nodes.push(push_cls(
                    &mut graph,
                    root_kind,
                    vec![ParentEdge {
                        parent: root_id,
                        is_primary: true,
                    }],
                    true,
                    false,
                ));
            }
            graph
                .add_disjoint_classes(level1_nodes[0], level1_nodes[1])
                .expect("добавление доменной пары disjoint должно завершаться успешно");

            for &parent_l1 in &level1_nodes {
                for sub_idx in 0..10usize {
                    let mixin_idx = sub_idx % mixin_nodes.len();
                    let alt_mixin = mixin_nodes[(mixin_idx + 1) % mixin_nodes.len()];
                    let node_l2 = push_cls(
                        &mut graph,
                        root_kind,
                        vec![
                            ParentEdge {
                                parent: parent_l1,
                                is_primary: true,
                            },
                            ParentEdge {
                                parent: mixin_nodes[mixin_idx],
                                is_primary: false,
                            },
                        ],
                        false,
                        false,
                    );
                    for _ in 0..10usize {
                        let node_l3 = push_cls(
                            &mut graph,
                            root_kind,
                            vec![ParentEdge {
                                parent: node_l2,
                                is_primary: true,
                            }],
                            false,
                            false,
                        );
                        for _ in 0..8usize {
                            let node_l4 = push_cls(
                                &mut graph,
                                root_kind,
                                vec![ParentEdge {
                                    parent: node_l3,
                                    is_primary: true,
                                }],
                                false,
                                true,
                            );
                            if root_kind == UpperRootKind::Door && sample_door_node.is_none() {
                                sample_door_node = Some(node_l4);
                            }
                            level4_pool.push((root_kind, node_l4, alt_mixin));
                        }
                    }
                }
            }
        }

        let mut sample_wall_leaf = None;
        for &(root_kind, parent_l4, alt_mixin) in &level4_pool {
            if graph.classes().len() >= STRESS_CLASS_COUNT {
                break;
            }
            let node_l5 = push_cls(
                &mut graph,
                root_kind,
                vec![
                    ParentEdge {
                        parent: parent_l4,
                        is_primary: true,
                    },
                    ParentEdge {
                        parent: alt_mixin,
                        is_primary: false,
                    },
                ],
                false,
                true,
            );
            if root_kind == UpperRootKind::Wall && sample_wall_leaf.is_none() {
                sample_wall_leaf = Some(node_l5);
            }
        }

        (
            graph,
            sample_wall_leaf.expect("лист ветки Wall обязан быть создан"),
            sample_door_node.expect("узел ветки Door обязан быть создан"),
        )
    }

    /// Строит богатый валидный граф поверх Upper Ontology для round-trip тестов `OWL 2` / `SKOS`.
    pub fn build_rich_valid_graph() -> OntologyGraph {
        let mut graph = OntologyGraph::with_upper_ontology();
        let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
        let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();
        let space_id = graph.root_class_id(UpperRootKind::Space).unwrap();
        let ext_role = graph.root_role_id(UpperRoleKind::External).unwrap();
        let int_role = graph.root_role_id(UpperRoleKind::Internal).unwrap();
        let fire_barrier = graph.root_role_id(UpperRoleKind::FireBarrier).unwrap();

        // Полииерархия без избыточных рёбер: два абстрактных фасета под `Wall` + конкретный класс.
        let masonry_facet = graph
            .add_class(
                "MasonryFacet",
                "Каменная кладка",
                UpperRootKind::Wall,
                Some(wall_id),
                true,
            )
            .unwrap();
        let acoustic_facet = graph
            .add_class(
                "AcousticFacet",
                "Звукоизоляционная конструкция",
                UpperRootKind::Wall,
                Some(wall_id),
                true,
            )
            .unwrap();
        let partition_wall = add_semantic_class(
            &mut graph,
            "AcousticBrickWall",
            "Кирпичная звукоизоляционная стена",
            UpperRootKind::Wall,
            masonry_facet,
        );
        graph
            .add_parent_edge(partition_wall, acoustic_facet, false)
            .unwrap();
        let mut wall_def = graph.class(partition_wall).unwrap().clone();
        wall_def.external_uris.extend([
            "https://identifier.buildingsmart.org/uri/buildingsmart/ifc/4.3/class/IfcWall"
                .to_owned(),
            "https://normacore.org/ext/ksi/wall_brick".to_owned(),
        ]);
        graph.add_class_unchecked(wall_def);

        // Непересекающиеся дочерние классы дверей и пара эквивалентных классов.
        let swing_door = add_semantic_class(
            &mut graph,
            "SwingDoor",
            "Распашная дверь",
            UpperRootKind::Door,
            door_id,
        );
        let sliding_door = add_semantic_class(
            &mut graph,
            "SlidingDoor",
            "Раздвижная дверь",
            UpperRootKind::Door,
            door_id,
        );
        graph
            .add_disjoint_classes(swing_door, sliding_door)
            .unwrap();

        let alias_swing_door = add_semantic_class(
            &mut graph,
            "HingedDoorAlias",
            "Навесная распашная дверь",
            UpperRootKind::Door,
            door_id,
        );
        graph
            .add_equivalent_classes(swing_door, alias_swing_door)
            .unwrap();

        // Свойства разных типов, методик измерения и юрисдикций.
        let sound_index = graph
            .add_property(
                "airborne_sound_index",
                "Индекс изоляции воздушного шума",
                PropertyType::ScalarQuantity {
                    quantity: PhysicalQuantity::SoundLevel,
                    canonical_unit: UnitOfMeasure::Decibel,
                },
                Some(MeasurementMethod::Custom("SN_2_04_01_RW".to_owned())),
                JurisdictionProfile::Specific(Jurisdiction::By),
                Some(partition_wall),
            )
            .unwrap();
        let mut updated_sound = graph.property(sound_index).unwrap().clone();
        updated_sound.is_derived = true;
        updated_sound
            .external_uris
            .push("https://normacore.org/prop/rw".to_owned());
        graph.add_property_unchecked(updated_sound);

        let fire_rating_prop = graph
            .add_property(
                "fire_rating_profile",
                "Предел огнестойкости конструкции",
                PropertyType::Struct {
                    fields: vec![
                        StructFieldDef {
                            name: "duration".to_owned(),
                            field_type: PropertyType::ScalarQuantity {
                                quantity: PhysicalQuantity::Time,
                                canonical_unit: UnitOfMeasure::Minute,
                            },
                            required: true,
                        },
                        StructFieldDef {
                            name: "grade".to_owned(),
                            field_type: PropertyType::ScalarEnum {
                                allowed_values: vec!["EI30".to_owned(), "EI60".to_owned()],
                            },
                            required: false,
                        },
                    ],
                },
                Some(MeasurementMethod::FireHazardClassRuK),
                JurisdictionProfile::Specific(Jurisdiction::Ru),
                Some(partition_wall),
            )
            .unwrap();

        let layers_prop = graph
            .add_property(
                "layer_composition",
                "Многослойный состав конструкции",
                PropertyType::Array {
                    item_type: Box::new(PropertyType::ScalarString),
                },
                None,
                JurisdictionProfile::Global,
                Some(partition_wall),
            )
            .unwrap();

        let temp_range_prop = graph
            .add_property(
                "operating_temp_range",
                "Рабочий диапазон температур",
                PropertyType::Range {
                    quantity: PhysicalQuantity::Temperature,
                    canonical_unit: UnitOfMeasure::Celsius,
                },
                None,
                JurisdictionProfile::Global,
                Some(partition_wall),
            )
            .unwrap();

        let cert_date_prop = graph
            .add_property(
                "certificate_issue_date",
                "Дата выдачи сертификата",
                PropertyType::ScalarDate,
                None,
                JurisdictionProfile::Global,
                Some(partition_wall),
            )
            .unwrap();

        let fire_struct_meta = graph
            .add_property(
                "fire_passport_summary",
                "Карточка параметров огнестойкости",
                PropertyType::Struct {
                    fields: vec![
                        StructFieldDef {
                            name: "duration".to_owned(),
                            field_type: PropertyType::ScalarQuantity {
                                quantity: PhysicalQuantity::Time,
                                canonical_unit: UnitOfMeasure::Minute,
                            },
                            required: true,
                        },
                        StructFieldDef {
                            name: "grade".to_owned(),
                            field_type: PropertyType::ScalarEnum {
                                allowed_values: vec!["EI30".to_owned(), "EI60".to_owned()],
                            },
                            required: false,
                        },
                    ],
                },
                None,
                JurisdictionProfile::Global,
                Some(partition_wall),
            )
            .unwrap();

        let contact_area_prop = graph
            .add_property(
                "contact_area",
                "Площадь примыкания",
                PropertyType::ScalarQuantity {
                    quantity: PhysicalQuantity::Area,
                    canonical_unit: UnitOfMeasure::SquareMeter,
                },
                Some(MeasurementMethod::TotalArea),
                JurisdictionProfile::Global,
                None,
            )
            .unwrap();

        // Привязки свойств на `partition_wall` со сложными `PropertyValue` и `override_type_constraint`.
        let mut struct_defaults = BTreeMap::new();
        struct_defaults.insert("duration".to_owned(), PropertyValue::Rational(rat(60, 1)));
        struct_defaults.insert("grade".to_owned(), PropertyValue::Enum("EI60".to_owned()));

        let wall_bindings = [
            ClassPropertyBinding {
                prop_id: sound_index,
                required: true,
                default_value: Some(PropertyValue::Rational(rat(52, 1))),
                override_type_constraint: None,
            },
            ClassPropertyBinding {
                prop_id: fire_rating_prop,
                required: true,
                default_value: Some(PropertyValue::FireRating(FireResistanceRating {
                    r: Some(60),
                    e: Some(60),
                    i: Some(60),
                    w: None,
                    s: Some(30),
                })),
                override_type_constraint: Some(PropertyType::Struct {
                    fields: vec![StructFieldDef {
                        name: "duration".to_owned(),
                        field_type: PropertyType::ScalarQuantity {
                            quantity: PhysicalQuantity::Time,
                            canonical_unit: UnitOfMeasure::Minute,
                        },
                        required: true,
                    }],
                }),
            },
            ClassPropertyBinding {
                prop_id: fire_struct_meta,
                required: false,
                default_value: Some(PropertyValue::Struct(struct_defaults)),
                override_type_constraint: None,
            },
            ClassPropertyBinding {
                prop_id: layers_prop,
                required: false,
                default_value: Some(PropertyValue::MaterialLayers(vec![MaterialLayer {
                    material_code: "BRICK_M150".to_owned(),
                    thickness_mm: rat(250, 1),
                    combustibility_group: Some("НГ".to_owned()),
                    thermal_conductivity: Some(rat(56, 100)),
                }])),
                override_type_constraint: None,
            },
            ClassPropertyBinding {
                prop_id: temp_range_prop,
                required: false,
                default_value: Some(PropertyValue::Range {
                    min: rat(-40, 1),
                    max: rat(50, 1),
                }),
                override_type_constraint: None,
            },
            ClassPropertyBinding {
                prop_id: cert_date_prop,
                required: false,
                default_value: Some(PropertyValue::Date(NormDate::new(2025, 3, 15).unwrap())),
                override_type_constraint: None,
            },
        ];
        for binding in wall_bindings {
            graph.bind_class_property(partition_wall, binding).unwrap();
        }

        // Дочерние роли с `applicable_to`, `exclude_classes`, `required_roles`, `excluded_roles` и `disjoint_with`.
        let fire_wall_role = graph
            .add_role(
                "FireWallType1",
                "Противопожарная стена 1-го типа",
                vec![fire_barrier],
                OntologyScope {
                    include_classes: vec![wall_id],
                    exclude_classes: vec![sliding_door],
                    include_subclasses: true,
                    required_roles: vec![ext_role],
                    excluded_roles: vec![int_role],
                },
            )
            .unwrap();
        let smoke_barrier_role = graph
            .add_role(
                "SmokeScreenRole",
                "Противодымный экран",
                vec![fire_barrier],
                OntologyScope::for_class(wall_id),
            )
            .unwrap();
        let mut fw_updated = graph.role(fire_wall_role).unwrap().clone();
        fw_updated.disjoint_with.push(smoke_barrier_role);
        fw_updated
            .external_uris
            .push("https://normacore.org/role/fire_wall_1".to_owned());
        graph.add_role_unchecked(fw_updated);
        let mut sb_updated = graph.role(smoke_barrier_role).unwrap().clone();
        sb_updated.disjoint_with.push(fire_wall_role);
        graph.add_role_unchecked(sb_updated);

        // Симметричная пара связей `bounded_by` <-> `bounds_space` с `Cardinality` и `edge_properties`.
        let bounded_by = graph
            .add_relation(
                "bounded_by",
                "Ограничивается конструкцией",
                OntologyScope::for_class(space_id),
                OntologyScope::for_class(wall_id),
                Cardinality::new(1, None),
                None,
            )
            .unwrap();
        let bounds_space = graph
            .add_relation(
                "bounds_space",
                "Ограничивает помещение",
                OntologyScope::for_class(wall_id),
                OntologyScope::for_class(space_id),
                Cardinality::new(0, Some(2)),
                Some(bounded_by),
            )
            .unwrap();
        let mut fwd_rel = graph.relation(bounded_by).unwrap().clone();
        fwd_rel.inverse = Some(bounds_space);
        fwd_rel.edge_properties.push(contact_area_prop);
        fwd_rel
            .external_uris
            .push("https://standards.buildingsmart.org/IFC/DEV/IFC4_3/RC1/HTML/schema/ifcproductextension/lexical/ifcrelspaceboundary.htm".to_owned());
        graph.add_relation_unchecked(fwd_rel);

        let mut inv_rel = graph.relation(bounds_space).unwrap().clone();
        inv_rel.edge_properties.push(contact_area_prop);
        graph.add_relation_unchecked(inv_rel);

        graph
    }
}

// ============================================================================
// 1. Валидный Upper Ontology и базовые контракты валидатора
// ============================================================================

/// Проверяет, что замороженный `OntologyGraph::with_upper_ontology()` полностью валиден без ошибок и предупреждений.
#[test]
fn valid_upper_ontology_passes_with_zero_issues() {
    let graph = OntologyGraph::with_upper_ontology();
    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
    assert!(report.closure.is_some());
    assert_eq!(report.stats.active_classes, 42);
    assert_eq!(report.stats.active_roles, 10);
    assert_eq!(report.stats.properties, 12);
    assert_eq!(report.stats.relations, 0);
    assert_eq!(report.stats.error_count, 0);
    assert_eq!(report.stats.warning_count, 0);
    assert_eq!(report.stats.redundant_edges, 0);
    assert_eq!(report.stats.unsatisfiable_classes, 0);
}

/// Проверяет, что богатая доменная онтология поверх Upper Ontology проходит Pitfall Gate без единой находки.
#[test]
fn valid_extended_domain_ontology_passes_cleanly() {
    let graph = support::build_rich_valid_graph();
    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
    assert!(report.closure.is_some());
    assert_eq!(report.stats.error_count, 0);
    assert_eq!(report.stats.warning_count, 0);
    assert_eq!(report.stats.unsatisfiable_classes, 0);
    assert_eq!(report.stats.relations, 2);
}

/// Проверяет валидацию пустого `OntologyGraph::empty()`.
#[test]
fn empty_ontology_graph_is_valid_with_zero_stats() {
    let graph = OntologyGraph::empty();
    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
    assert!(report.closure.is_some());
    assert_eq!(report.stats.active_classes, 0);
    assert_eq!(report.stats.active_roles, 0);
    assert_eq!(report.stats.properties, 0);
    assert_eq!(report.stats.relations, 0);
}

/// Проверяет строгий детерминизм порядка находок и статистики при повторных вызовах валидатора.
#[test]
fn validator_report_is_deterministic_across_repeated_runs() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();

    let conflict_cls = support::add_semantic_class(
        &mut graph,
        "WallDoor",
        "Стена-дверь",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_parent_edge(conflict_cls, door_id, false).unwrap();
    let _bare_wrapper = graph
        .add_class(
            "BareLeaf",
            "Пустая обёртка",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();
    let _bad_prop = graph
        .add_property(
            "min_required_gap",
            "Зазор",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Second,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let first_report = TBoxValidator::validate(&graph);
    let second_report = TBoxValidator::validate(&graph);

    assert_eq!(first_report.is_valid, second_report.is_valid);
    assert_eq!(first_report.stats, second_report.stats);
    assert_eq!(first_report.issues, second_report.issues);
}

// ============================================================================
// 2. Циклы (итеративный Tarjan SCC), эквивалентность и роли
// ============================================================================

/// Проверяет обнаружение петли `A -> A` и отключение `closure`.
#[test]
fn detects_class_self_loop_cycle() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let loop_cls = support::add_semantic_class(
        &mut graph,
        "SelfLoop",
        "Петля",
        UpperRootKind::Wall,
        wall_id,
    );
    graph
        .add_parent_edge_unchecked(
            loop_cls,
            ParentEdge {
                parent: loop_cls,
                is_primary: false,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    let expected_issue = TBoxIssue {
        severity: TBoxSeverity::Error,
        kind: TBoxIssueKind::InheritanceCycle(vec![loop_cls]),
    };
    assert!(report.issues.contains(&expected_issue));
}

/// Проверяет обнаружение цикла длины 2 (`A -> B -> A`).
#[test]
fn detects_class_cycle_length_two() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let alpha_cls = support::add_semantic_class(
        &mut graph,
        "CycleAlpha",
        "Альфа",
        UpperRootKind::Wall,
        wall_id,
    );
    let beta_cls = support::add_semantic_class(
        &mut graph,
        "CycleBeta",
        "Бета",
        UpperRootKind::Wall,
        alpha_cls,
    );
    graph
        .add_parent_edge_unchecked(
            alpha_cls,
            ParentEdge {
                parent: beta_cls,
                is_primary: false,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let mut expected = vec![alpha_cls, beta_cls];
    expected.sort_unstable();

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::InheritanceCycle(expected)))
    );
}

/// Проверяет обнаружение цикла длины 5 без попадания стороннего ациклического хвоста в SCC.
#[test]
fn detects_class_cycle_length_five_without_acyclic_tail() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let mut ring = Vec::with_capacity(5);
    for step in 0..5usize {
        let parent = if step == 0 { wall_id } else { ring[step - 1] };
        let node = support::add_semantic_class(
            &mut graph,
            &format!("RingNode_{step}"),
            &format!("Узел кольца {step}"),
            UpperRootKind::Wall,
            parent,
        );
        ring.push(node);
    }
    graph
        .add_parent_edge_unchecked(
            ring[0],
            ParentEdge {
                parent: ring[4],
                is_primary: false,
            },
        )
        .unwrap();

    // Ациклический потомок кольца не является частью сильной компоненты.
    let tail_cls = support::add_semantic_class(
        &mut graph,
        "AcyclicTail",
        "Хвост кольца",
        UpperRootKind::Wall,
        ring[2],
    );

    let report = TBoxValidator::validate(&graph);
    let mut expected_ring = ring;
    expected_ring.sort_unstable();

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    let cycle_issues: Vec<&Vec<ClassId>> = report
        .issues
        .iter()
        .filter_map(|issue| match &issue.kind {
            TBoxIssueKind::InheritanceCycle(scc) => Some(scc),
            _ => None,
        })
        .collect();
    assert_eq!(cycle_issues.len(), 1);
    assert_eq!(cycle_issues[0], &expected_ring);
    assert!(!cycle_issues[0].contains(&tail_cls));
}

/// Проверяет итеративность `Tarjan SCC` и `Kahn topo` на глубокой ациклической цепочке из 15 000 классов.
#[test]
fn deep_chain_15000_classes_validates_without_stack_overflow() {
    const CHAIN_LEN: u32 = 15_000;
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let base_id = graph
        .classes()
        .iter()
        .map(|cls| cls.id.0)
        .max()
        .map_or(0, |max_id| max_id.saturating_add(1));

    let mut prev_parent = wall_id;
    for step in 0..CHAIN_LEN {
        let cid = ClassId(base_id + step);
        let is_leaf = step + 1 == CHAIN_LEN;
        graph.add_class_unchecked(support::raw_class(
            cid,
            &format!("Chain_{step}"),
            &format!("Звено цепочки {step}"),
            UpperRootKind::Wall,
            vec![ParentEdge {
                parent: prev_parent,
                is_primary: true,
            }],
            is_leaf,
        ));
        prev_parent = cid;
    }

    let report = TBoxValidator::validate(&graph);
    let closure = report
        .closure
        .as_ref()
        .expect("ациклическая цепочка обязана построить замыкание");

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
    assert_eq!(
        report.stats.active_classes,
        42 + usize::try_from(CHAIN_LEN).unwrap()
    );
    assert!(closure.is_subclass_of(prev_parent, wall_id));
}

/// Проверяет итеративность `Tarjan SCC` на одном цикле глубиной 15 000 классов без stack overflow.
#[test]
fn deep_cycle_15000_classes_detected_without_stack_overflow() {
    const CYCLE_LEN: u32 = 15_000;
    let mut graph = OntologyGraph::empty();

    for step in 0..CYCLE_LEN {
        let next_step = (step + 1) % CYCLE_LEN;
        graph.add_class_unchecked(support::raw_class(
            ClassId(step),
            &format!("DeepCycle_{step}"),
            &format!("Узел глубокого цикла {step}"),
            UpperRootKind::Wall,
            vec![ParentEdge {
                parent: ClassId(next_step),
                is_primary: true,
            }],
            true,
        ));
    }

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    let cycle_sizes: Vec<usize> = report
        .issues
        .iter()
        .filter_map(|issue| match &issue.kind {
            TBoxIssueKind::InheritanceCycle(scc) => Some(scc.len()),
            _ => None,
        })
        .collect();
    assert_eq!(cycle_sizes, vec![usize::try_from(CYCLE_LEN).unwrap()]);
}

/// Проверяет обнаружение строгого ребра наследования внутри одной компоненты `equivalent_to`.
#[test]
fn detects_equivalence_strict_inheritance_inside_component() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let first_cls = support::add_semantic_class(
        &mut graph,
        "EqInnerA",
        "Эквивалент A",
        UpperRootKind::Wall,
        wall_id,
    );
    let second_cls = support::add_semantic_class(
        &mut graph,
        "EqInnerB",
        "Эквивалент B",
        UpperRootKind::Wall,
        first_cls,
    );
    graph
        .add_equivalent_classes_unchecked(first_cls, second_cls)
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let mut expected = vec![first_cls, second_cls];
    expected.sort_unstable();

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::EquivalenceInheritanceCycle(expected)
    )));
}

/// Проверяет цикл наследования между двумя компонентами `equivalent_to` при ациклическом графе `parents`.
#[test]
fn detects_equivalence_cycle_between_components_without_parent_cycle() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let left_comp_one = support::add_semantic_class(
        &mut graph,
        "CompA1",
        "Компонента A1",
        UpperRootKind::Wall,
        wall_id,
    );
    let left_comp_two = support::add_semantic_class(
        &mut graph,
        "CompA2",
        "Компонента A2",
        UpperRootKind::Wall,
        wall_id,
    );
    let right_comp_one = support::add_semantic_class(
        &mut graph,
        "CompB1",
        "Компонента B1",
        UpperRootKind::Wall,
        wall_id,
    );
    let right_comp_two = support::add_semantic_class(
        &mut graph,
        "CompB2",
        "Компонента B2",
        UpperRootKind::Wall,
        wall_id,
    );

    graph
        .add_equivalent_classes(left_comp_one, left_comp_two)
        .unwrap();
    graph
        .add_equivalent_classes(right_comp_one, right_comp_two)
        .unwrap();
    // Строгие рёбра `left_comp_one -> right_comp_one` и `right_comp_two -> left_comp_two` не образуют
    // цикла по `parents`, но образуют цикл на конденсированном графе компонент эквивалентности.
    graph
        .add_parent_edge(left_comp_one, right_comp_one, false)
        .unwrap();
    graph
        .add_parent_edge_unchecked(
            right_comp_two,
            ParentEdge {
                parent: left_comp_two,
                is_primary: false,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let mut expected = vec![left_comp_one, left_comp_two, right_comp_one, right_comp_two];
    expected.sort_unstable();

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    assert!(
        !report
            .issues
            .iter()
            .any(|issue| matches!(issue.kind, TBoxIssueKind::InheritanceCycle(_)))
    );
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::EquivalenceInheritanceCycle(expected)
    )));
}

/// Проверяет обнаружение несимметричного `equivalent_to` (односторонняя ссылка и удалённая цель).
#[test]
fn detects_asymmetric_equivalence_one_way_and_deleted_target() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let source_cls = support::add_semantic_class(
        &mut graph,
        "AsymSource",
        "Источник эквивалентности",
        UpperRootKind::Wall,
        wall_id,
    );
    let target_cls = support::add_semantic_class(
        &mut graph,
        "AsymTarget",
        "Цель без обратной ссылки",
        UpperRootKind::Wall,
        wall_id,
    );
    let deleted_cls = support::add_semantic_class(
        &mut graph,
        "DeletedEq",
        "Удалённая цель",
        UpperRootKind::Wall,
        wall_id,
    );

    let mut src_def = graph.class(source_cls).unwrap().clone();
    src_def.equivalent_to = vec![target_cls, deleted_cls];
    graph.add_class_unchecked(src_def);
    graph.soft_delete_class(deleted_cls).unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    // Цикла нет, поэтому замыкание строится несмотря на ошибку несимметричной эквивалентности.
    assert!(report.closure.is_some());
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::AsymmetricEquivalence {
                from: source_cls,
                to: target_cls,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::AsymmetricEquivalence {
                from: source_cls,
                to: deleted_cls,
            }))
    );
}

/// Проверяет обнаружение цикла в иерархии нормативных ролей (`RoleCycle`).
#[test]
fn detects_role_cycle_and_disables_closure() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let scope = OntologyScope::for_class(wall_id);

    let role_first = RoleId(100);
    let role_second = RoleId(101);
    let role_third = RoleId(102);

    graph.add_role_unchecked(support::raw_role(
        role_first,
        "RoleCycle1",
        "Циклическая роль 1",
        vec![role_second],
        scope.clone(),
    ));
    graph.add_role_unchecked(support::raw_role(
        role_second,
        "RoleCycle2",
        "Циклическая роль 2",
        vec![role_third],
        scope.clone(),
    ));
    graph.add_role_unchecked(support::raw_role(
        role_third,
        "RoleCycle3",
        "Циклическая роль 3",
        vec![role_first],
        scope,
    ));

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::RoleCycle(vec![
                role_first,
                role_second,
                role_third
            ])))
    );
}

/// Проверяет, что при наличии цикла `closure == None`, но все локальные проверки Pitfall Gate всё равно выполняются.
#[test]
fn local_checks_still_run_when_cycle_disables_closure() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    // 1. Создаём цикл классов, чтобы `closure` стал `None`.
    let cyc_first =
        support::add_semantic_class(&mut graph, "CycA", "Цикл A", UpperRootKind::Wall, wall_id);
    let cyc_second =
        support::add_semantic_class(&mut graph, "CycB", "Цикл B", UpperRootKind::Wall, cyc_first);
    graph
        .add_parent_edge_unchecked(
            cyc_first,
            ParentEdge {
                parent: cyc_second,
                is_primary: false,
            },
        )
        .unwrap();

    // 2. Свойство с невалидной единицей СИ и модальностью.
    let bad_unit_and_modal = graph
        .add_property(
            "min_required_length",
            "Минимально допустимая длина",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Second,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    // 3. Омонимы без `MeasurementMethod`.
    let hom_first = graph
        .add_property(
            "height_plain_1",
            "Высота",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Meter,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let hom_second = graph
        .add_property(
            "height_plain_2",
            "высота",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Millimeter,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    // 4. Битая связь (плохая кардинальность, пустой домен, отсутствующая обратная связь, битое edge_property).
    let broken_rel = RelationId(500);
    let missing_inv = RelationId(999);
    let missing_edge_prop = PropId(999_999);
    graph.add_relation_unchecked(RelationDefinition {
        id: broken_rel,
        code: "broken_cyclic_rel".to_owned(),
        label_ru: "Битая связь при цикле".to_owned(),
        domain_scope: OntologyScope::default(),
        range_scope: OntologyScope::for_class(wall_id),
        cardinality: Cardinality::new(4, Some(2)),
        inverse: Some(missing_inv),
        edge_properties: vec![missing_edge_prop],
        external_uris: Vec::new(),
    });

    // 5. Роль с пустой областью применимости.
    let empty_role = graph
        .add_role(
            "EmptyScopeRole",
            "Роль без области",
            Vec::new(),
            OntologyScope::default(),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(report.closure.is_none());
    assert!(
        report
            .issues
            .iter()
            .any(|issue| matches!(issue.kind, TBoxIssueKind::InheritanceCycle(_)))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::InvalidUnitForQuantity(
                bad_unit_and_modal
            )))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::ModalityInPropertyName(
                bad_unit_and_modal
            )))
    );
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::HomonymWithoutMeasurementMethod(vec![hom_first, hom_second])
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::InvalidRelationCardinality {
            relation_id: broken_rel,
            min: 4,
            max: Some(2),
        }
    )));
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::EmptyRelationScope {
                relation_id: broken_rel,
                is_domain: true,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::BrokenInverseRelation {
                relation_id: broken_rel,
                inverse_id: missing_inv,
            }))
    );
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownRelationEdgeProperty {
            relation_id: broken_rel,
            missing_prop: missing_edge_prop,
        }
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::RoleApplicableToEmptyScope(empty_role)
    )));
}

// ============================================================================
// 3. DisjointWith unsatisfiable classes/roles и минимальный трасс-объяснение
// ============================================================================

/// Проверяет прямой конфликт `DisjointWith` (`WallDoor` наследует `Wall` и `Door`).
#[test]
fn detects_direct_disjoint_conflict_wall_door() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();

    let wall_door = support::add_semantic_class(
        &mut graph,
        "WallDoor",
        "Противоречивая стена-дверь",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_parent_edge(wall_door, door_id, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    let explanations = support::extract_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert!(report.closure.is_some());
    assert_eq!(report.stats.unsatisfiable_classes, 1);
    assert_eq!(explanations.len(), 1);
    assert_eq!(explanations[0].class_id, wall_door);
    assert_eq!(explanations[0].disjoint_a, wall_id);
    assert_eq!(explanations[0].disjoint_b, door_id);
    assert_eq!(explanations[0].path_to_a, vec![wall_door, wall_id]);
    assert_eq!(explanations[0].path_to_b, vec![wall_door, door_id]);
}

/// Проверяет глубокий конфликт на глубине 4 и минимальность путей `BFS` при наличии обходной длинной ветки.
#[test]
fn deep_disjoint_conflict_depth_four_returns_minimal_paths() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();

    // Короткая ветка к `Wall` (4 ребра от `conflict_cls` до `wall_id`).
    let wall_l1 = support::add_semantic_class(
        &mut graph,
        "WallL1",
        "Стена ур.1",
        UpperRootKind::Wall,
        wall_id,
    );
    let wall_l2 = support::add_semantic_class(
        &mut graph,
        "WallL2",
        "Стена ур.2",
        UpperRootKind::Wall,
        wall_l1,
    );
    let wall_l3 = support::add_semantic_class(
        &mut graph,
        "WallL3",
        "Стена ур.3",
        UpperRootKind::Wall,
        wall_l2,
    );

    // Более длинная альтернативная ветка к `Wall` (6 рёбер от `conflict_cls` до `wall_id`).
    let alt_l1 = support::add_semantic_class(
        &mut graph,
        "WallAlt1",
        "Обход 1",
        UpperRootKind::Wall,
        wall_id,
    );
    let alt_l2 = support::add_semantic_class(
        &mut graph,
        "WallAlt2",
        "Обход 2",
        UpperRootKind::Wall,
        alt_l1,
    );
    let alt_l3 = support::add_semantic_class(
        &mut graph,
        "WallAlt3",
        "Обход 3",
        UpperRootKind::Wall,
        alt_l2,
    );
    let alt_l4 = support::add_semantic_class(
        &mut graph,
        "WallAlt4",
        "Обход 4",
        UpperRootKind::Wall,
        alt_l3,
    );
    let alt_l5 = support::add_semantic_class(
        &mut graph,
        "WallAlt5",
        "Обход 5",
        UpperRootKind::Wall,
        alt_l4,
    );

    // Ветка к `Door` (4 ребра от `conflict_cls` до `door_id`).
    let door_l1 = support::add_semantic_class(
        &mut graph,
        "DoorL1",
        "Дверь ур.1",
        UpperRootKind::Door,
        door_id,
    );
    let door_l2 = support::add_semantic_class(
        &mut graph,
        "DoorL2",
        "Дверь ур.2",
        UpperRootKind::Door,
        door_l1,
    );
    let door_l3 = support::add_semantic_class(
        &mut graph,
        "DoorL3",
        "Дверь ур.3",
        UpperRootKind::Door,
        door_l2,
    );

    let conflict_cls = support::add_semantic_class(
        &mut graph,
        "DeepConflict",
        "Глубокий конфликт",
        UpperRootKind::Wall,
        alt_l5,
    );
    graph.add_parent_edge(conflict_cls, wall_l3, false).unwrap();
    graph.add_parent_edge(conflict_cls, door_l3, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    let explanations = support::extract_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert_eq!(report.stats.unsatisfiable_classes, 1);
    assert_eq!(explanations.len(), 1);
    let expl = explanations[0];
    assert_eq!(expl.class_id, conflict_cls);
    assert_eq!(expl.disjoint_a, wall_id);
    assert_eq!(expl.disjoint_b, door_id);
    assert_eq!(
        expl.path_to_a,
        vec![conflict_cls, wall_l3, wall_l2, wall_l1, wall_id]
    );
    assert_eq!(
        expl.path_to_b,
        vec![conflict_cls, door_l3, door_l2, door_l1, door_id]
    );
    assert!(support::is_valid_class_path(
        &graph,
        &expl.path_to_a,
        conflict_cls,
        wall_id
    ));
    assert!(support::is_valid_class_path(
        &graph,
        &expl.path_to_b,
        conflict_cls,
        door_id
    ));
}

/// Проверяет, что при 1 000 потомков под конфликтным `WallDoor` выделяется ровно 1 корневая точка конфликта.
#[test]
fn disjoint_conflict_with_1000_descendants_reports_single_root_without_duplicates() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();

    let wall_door = support::add_semantic_class(
        &mut graph,
        "RootWallDoor",
        "Корень конфликта",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_parent_edge(wall_door, door_id, false).unwrap();

    // Строим поддерево из 1 000 потомков (ветвление шириной 4).
    let mut parents_queue = vec![wall_door];
    for idx in 0..1_000usize {
        let parent_id = parents_queue[idx / 4];
        let descendant = support::add_semantic_class(
            &mut graph,
            &format!("DescWallDoor_{idx}"),
            &format!("Потомок конфликта {idx}"),
            UpperRootKind::Wall,
            parent_id,
        );
        parents_queue.push(descendant);
    }

    let report = TBoxValidator::validate(&graph);
    let explanations = support::extract_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert_eq!(report.stats.unsatisfiable_classes, 1);
    assert_eq!(explanations.len(), 1);
    assert_eq!(explanations[0].class_id, wall_door);
}

/// Проверяет конфликт `DisjointWith` непосредственно между эквивалентными классами (`A eq B`, `A disjoint B`).
#[test]
fn detects_disjoint_conflict_directly_between_equivalent_classes() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let first_eq = support::add_semantic_class(
        &mut graph,
        "EqDisjA",
        "Класс A",
        UpperRootKind::Wall,
        wall_id,
    );
    let second_eq = support::add_semantic_class(
        &mut graph,
        "EqDisjB",
        "Класс B",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_equivalent_classes(first_eq, second_eq).unwrap();
    graph.add_disjoint_classes(first_eq, second_eq).unwrap();

    let report = TBoxValidator::validate(&graph);
    let explanations = support::extract_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert!(report.closure.is_some());
    assert_eq!(report.stats.unsatisfiable_classes, 2);
    assert_eq!(explanations.len(), 2);
    for expl in explanations {
        assert!(support::is_valid_class_path(
            &graph,
            &expl.path_to_a,
            expl.class_id,
            expl.disjoint_a,
        ));
        assert!(support::is_valid_class_path(
            &graph,
            &expl.path_to_b,
            expl.class_id,
            expl.disjoint_b,
        ));
    }
}

/// Проверяет распространение конфликта `DisjointWith` через эквивалентного родителя (`Child -> Alias eq Alpha`).
#[test]
fn detects_disjoint_conflict_through_equivalent_parent() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let alpha = support::add_semantic_class(
        &mut graph,
        "AlphaType",
        "Тип Альфа",
        UpperRootKind::Wall,
        wall_id,
    );
    let beta = support::add_semantic_class(
        &mut graph,
        "BetaType",
        "Тип Бета",
        UpperRootKind::Wall,
        wall_id,
    );
    let alias_alpha = support::add_semantic_class(
        &mut graph,
        "AliasAlpha",
        "Синоним Альфа",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_disjoint_classes(alpha, beta).unwrap();
    graph.add_equivalent_classes(alpha, alias_alpha).unwrap();

    let child_cls = support::add_semantic_class(
        &mut graph,
        "ChildViaEquiv",
        "Потомок через эквивалентность",
        UpperRootKind::Wall,
        alias_alpha,
    );
    graph.add_parent_edge(child_cls, beta, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    let explanations = support::extract_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert_eq!(report.stats.unsatisfiable_classes, 1);
    assert_eq!(explanations.len(), 1);
    let expl = explanations[0];
    assert_eq!(expl.class_id, child_cls);
    assert_eq!(expl.disjoint_a, alpha);
    assert_eq!(expl.disjoint_b, beta);
    assert_eq!(expl.path_to_a, vec![child_cls, alias_alpha, alpha]);
    assert_eq!(expl.path_to_b, vec![child_cls, beta]);
}

/// Проверяет обнаружение неудовлетворимой роли `ExternalInternalRole` с минимальным трассом `RoleDisjointExplanation`.
#[test]
fn detects_unsatisfiable_role_external_internal_with_explanation() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let ext_role = graph.root_role_id(UpperRoleKind::External).unwrap();
    let int_role = graph.root_role_id(UpperRoleKind::Internal).unwrap();

    let conflict_role = graph
        .add_role(
            "ExternalInternalRole",
            "Противоречивая наружно-внутренняя роль",
            vec![ext_role, int_role],
            OntologyScope::for_class(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let role_explanations = support::extract_role_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert_eq!(role_explanations.len(), 1);
    let expl = role_explanations[0];
    assert_eq!(expl.role_id, conflict_role);
    assert_eq!(expl.disjoint_a, ext_role);
    assert_eq!(expl.disjoint_b, int_role);
    assert_eq!(expl.path_to_a, vec![conflict_role, ext_role]);
    assert_eq!(expl.path_to_b, vec![conflict_role, int_role]);
    assert!(support::is_valid_role_path(
        &graph,
        &expl.path_to_a,
        conflict_role,
        ext_role
    ));
    assert!(support::is_valid_role_path(
        &graph,
        &expl.path_to_b,
        conflict_role,
        int_role
    ));
}

/// Проверяет выделение единственной корневой точки конфликта ролей без дублирования на подролях.
#[test]
fn deep_unsatisfiable_role_reports_single_root_without_descendant_duplicates() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let scope = OntologyScope::for_class(wall_id);
    let ext_role = graph.root_role_id(UpperRoleKind::External).unwrap();
    let int_role = graph.root_role_id(UpperRoleKind::Internal).unwrap();

    let ext_sub = graph
        .add_role("FacadeRole", "Фасадная роль", vec![ext_role], scope.clone())
        .unwrap();
    let int_sub = graph
        .add_role(
            "InteriorRole",
            "Интерьерная роль",
            vec![int_role],
            scope.clone(),
        )
        .unwrap();
    let conflict_root = graph
        .add_role(
            "FacadeInteriorRole",
            "Конфликтная роль",
            vec![ext_sub, int_sub],
            scope.clone(),
        )
        .unwrap();
    let _child_under_conflict = graph
        .add_role(
            "SubConflictRole",
            "Дочерняя роль конфликта",
            vec![conflict_root],
            scope,
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let role_explanations = support::extract_role_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert_eq!(role_explanations.len(), 1);
    let expl = role_explanations[0];
    assert_eq!(expl.role_id, conflict_root);
    assert_eq!(expl.path_to_a, vec![conflict_root, ext_sub, ext_role]);
    assert_eq!(expl.path_to_b, vec![conflict_root, int_sub, int_role]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// `proptest` на случайные DAG с инъекцией `DisjointWith`: проверяет валидность путей
    /// каждого `DisjointExplanation`, отсутствие дублей на потомке конфликта и точность статистики.
    #[test]
    fn proptest_random_dag_with_disjoint_injection_produces_valid_explanations(
        node_count in 6usize..=18usize,
        edge_permille in 150u32..=450u32,
        seed in any::<u64>(),
        inject_conflict in any::<bool>(),
    ) {
        let mut rng = support::SplitRng::new(seed);
        let mut graph = OntologyGraph::with_upper_ontology();
        let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

        let mut nodes = Vec::with_capacity(node_count);
        let mut reach = vec![vec![false; node_count]; node_count];

        for cur in 0..node_count {
            reach[cur][cur] = true;
            let mut chosen_parents = Vec::new();
            for cand in 0..cur {
                let roll = u32::try_from(rng.next_u64() % 1_000).unwrap();
                if roll < edge_permille {
                    chosen_parents.push(cand);
                }
            }
            let first_parent = chosen_parents.first().map_or(wall_id, |&idx| nodes[idx]);
            let cid = support::add_semantic_class(
                &mut graph,
                &format!("PropDag_{cur}"),
                &format!("Узел DAG {cur}"),
                UpperRootKind::Wall,
                first_parent,
            );
            for &extra in chosen_parents.iter().skip(1) {
                graph.add_parent_edge(cid, nodes[extra], false).unwrap();
            }
            for &parent_idx in &chosen_parents {
                let (before_cur, from_cur) = reach.split_at_mut(cur);
                for (dst, &src) in from_cur[0]
                    .iter_mut()
                    .zip(before_cur[parent_idx].iter())
                    .take(parent_idx + 1)
                {
                    if src {
                        *dst = true;
                    }
                }
            }
            nodes.push(cid);
        }

        // Ищем пару несравнимых вершин в DAG для инъекции `DisjointWith`.
        let mut incomparable_pair = None;
        for (left_idx, left_row) in reach.iter().enumerate() {
            for (right_idx, right_row) in reach.iter().enumerate().skip(left_idx + 1) {
                if !left_row[right_idx] && !right_row[left_idx] {
                    incomparable_pair = Some((left_idx, right_idx));
                    break;
                }
            }
            if incomparable_pair.is_some() {
                break;
            }
        }

        let mut injected_sub_leaf = None;
        let mut expected_has_conflict = false;
        if let Some((left_idx, right_idx)) = incomparable_pair {
            let left_id = nodes[left_idx];
            let right_id = nodes[right_idx];
            graph.add_disjoint_classes(left_id, right_id).unwrap();

            let already_intersecting = (0..node_count)
                .any(|cand| reach[cand][left_idx] && reach[cand][right_idx]);
            expected_has_conflict = already_intersecting;

            if inject_conflict {
                let conflict_cls = support::add_semantic_class(
                    &mut graph,
                    "InjectedConflict",
                    "Внедрённый конфликт",
                    UpperRootKind::Wall,
                    left_id,
                );
                graph.add_parent_edge(conflict_cls, right_id, false).unwrap();
                let sub_leaf = support::add_semantic_class(
                    &mut graph,
                    "InjectedConflictLeaf",
                    "Потомок внедрённого конфликта",
                    UpperRootKind::Wall,
                    conflict_cls,
                );
                injected_sub_leaf = Some(sub_leaf);
                expected_has_conflict = true;
            }
        }

        let report = TBoxValidator::validate(&graph);
        let closure_present = report.closure.is_some();
        prop_assert!(closure_present);
        let closure = report.closure.as_ref().unwrap();

        let explanations = support::extract_disjoint_explanations(&report.issues);
        let unique_unsat: BTreeSet<ClassId> = explanations.iter().map(|e| e.class_id).collect();
        prop_assert_eq!(report.stats.unsatisfiable_classes, unique_unsat.len());

        if expected_has_conflict {
            prop_assert!(!report.is_valid);
            prop_assert_ne!(explanations.len(), 0);
        } else {
            prop_assert!(report.is_valid);
            prop_assert_eq!(explanations.len(), 0);
        }

        for expl in &explanations {
            let path_a_ok =
                support::is_valid_class_path(&graph, &expl.path_to_a, expl.class_id, expl.disjoint_a);
            let path_b_ok =
                support::is_valid_class_path(&graph, &expl.path_to_b, expl.class_id, expl.disjoint_b);
            prop_assert!(path_a_ok);
            prop_assert!(path_b_ok);
            prop_assert!(closure.is_subclass_of(expl.class_id, expl.disjoint_a));
            prop_assert!(closure.is_subclass_of(expl.class_id, expl.disjoint_b));
        }

        // Потомок конфликтного класса никогда не должен дублироваться как корневая точка конфликта.
        if let Some(sub_leaf) = injected_sub_leaf {
            let sub_is_reported = explanations.iter().any(|e| e.class_id == sub_leaf);
            prop_assert!(!sub_is_reported);
        }
    }
}

// ============================================================================
// 4. Transitive Reduction и структурные ошибки/предупреждения
// ============================================================================

/// Проверяет обнаружение избыточного ребра `C -> A` при `C -> B -> A` и метод `redundant_parent_edges`.
#[test]
fn detects_redundant_parent_edge_and_matches_helper() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let mid_cls = support::add_semantic_class(
        &mut graph,
        "MidWall",
        "Промежуточная стена",
        UpperRootKind::Wall,
        wall_id,
    );
    let child_cls = support::add_semantic_class(
        &mut graph,
        "LeafWall",
        "Листовая стена",
        UpperRootKind::Wall,
        mid_cls,
    );
    graph.add_parent_edge(child_cls, wall_id, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    let closure = report.closure.as_ref().unwrap();

    assert!(report.is_valid);
    assert_eq!(report.stats.redundant_edges, 1);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::warning(TBoxIssueKind::RedundantParentEdge {
                child: child_cls,
                parent: wall_id,
            }))
    );
    assert_eq!(
        TBoxValidator::redundant_parent_edges(&graph, closure),
        vec![(child_cls, wall_id)]
    );
}

/// Проверяет `redundant_parent_edges` на многоуровневой цепочке и отсутствие ложных срабатываний в чистом ромбе.
#[test]
fn redundant_parent_edges_multi_hop_and_clean_diamond() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    // Многоуровневая цепочка с двумя избыточными рёбрами к `wall_id` и `step_one`.
    let step_one =
        support::add_semantic_class(&mut graph, "StepOne", "Шаг 1", UpperRootKind::Wall, wall_id);
    let step_two = support::add_semantic_class(
        &mut graph,
        "StepTwo",
        "Шаг 2",
        UpperRootKind::Wall,
        step_one,
    );
    let step_three = support::add_semantic_class(
        &mut graph,
        "StepThree",
        "Шаг 3",
        UpperRootKind::Wall,
        step_two,
    );
    graph.add_parent_edge(step_three, wall_id, false).unwrap();
    graph.add_parent_edge(step_three, step_one, false).unwrap();

    // Чистый ромб (оба родителя несравнимы, избыточности нет).
    let left_facet = support::add_semantic_class(
        &mut graph,
        "LeftFacet",
        "Левый фасет",
        UpperRootKind::Wall,
        wall_id,
    );
    let right_facet = support::add_semantic_class(
        &mut graph,
        "RightFacet",
        "Правый фасет",
        UpperRootKind::Wall,
        wall_id,
    );
    let diamond_join = support::add_semantic_class(
        &mut graph,
        "DiamondJoin",
        "Объединение ромба",
        UpperRootKind::Wall,
        left_facet,
    );
    graph
        .add_parent_edge(diamond_join, right_facet, false)
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let closure = report.closure.as_ref().unwrap();
    let mut expected = vec![(step_three, wall_id), (step_three, step_one)];
    expected.sort_unstable();

    assert!(report.is_valid);
    assert_eq!(report.stats.redundant_edges, 2);
    assert_eq!(
        TBoxValidator::redundant_parent_edges(&graph, closure),
        expected
    );
}

/// Проверяет предупреждение `DuplicateParentEdge` при дублировании ребра наследования.
#[test]
fn detects_duplicate_parent_edge_warning() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let dup_cls = support::add_semantic_class(
        &mut graph,
        "DupParentCls",
        "Дублированный родитель",
        UpperRootKind::Wall,
        wall_id,
    );
    graph
        .add_parent_edge_unchecked(
            dup_cls,
            ParentEdge {
                parent: wall_id,
                is_primary: false,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.stats.warning_count, 1);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::warning(TBoxIssueKind::DuplicateParentEdge {
                child: dup_cls,
                parent: wall_id,
            }))
    );
}

/// Проверяет ошибку `MultiplePrimaryParents` при наличии двух `is_primary`-родителей.
#[test]
fn detects_multiple_primary_parents_error() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let facet_left = support::add_semantic_class(
        &mut graph,
        "PriLeft",
        "Основной 1",
        UpperRootKind::Wall,
        wall_id,
    );
    let facet_right = support::add_semantic_class(
        &mut graph,
        "PriRight",
        "Основной 2",
        UpperRootKind::Wall,
        wall_id,
    );
    let multi_cls = support::add_semantic_class(
        &mut graph,
        "MultiPri",
        "Два основных родителя",
        UpperRootKind::Wall,
        facet_left,
    );
    graph
        .add_parent_edge_unchecked(
            multi_cls,
            ParentEdge {
                parent: facet_right,
                is_primary: true,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    let mut expected_parents = vec![facet_left, facet_right];
    expected_parents.sort_unstable();

    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::MultiplePrimaryParents {
                class_id: multi_cls,
                primary_parents: expected_parents,
            }))
    );
}

/// Проверяет ошибку `UnrootedClass`, если расширяемый класс не достигает ни одного `FrozenRoot`.
#[test]
fn detects_unrooted_class_error() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let floating_cls = graph
        .add_class(
            "FloatingClass",
            "Неукоренённый класс",
            UpperRootKind::Wall,
            None,
            false,
        )
        .unwrap();
    graph
        .set_class_has_attached_rules(floating_cls, true)
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnrootedClass(
                floating_cls
            )))
    );
}

/// Проверяет `OrphanClass` (Warning) и `UnrootedClass` (Error) после мягкого удаления единственного родителя.
#[test]
fn detects_orphan_and_unrooted_after_soft_delete() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let mid_cls = support::add_semantic_class(
        &mut graph,
        "SoftDelParent",
        "Удаляемый родитель",
        UpperRootKind::Wall,
        wall_id,
    );
    let leaf_cls = support::add_semantic_class(
        &mut graph,
        "OrphanedLeaf",
        "Осиротевший лист",
        UpperRootKind::Wall,
        mid_cls,
    );

    let orphaned = graph.soft_delete_class(mid_cls).unwrap();
    assert_eq!(orphaned, vec![leaf_cls]);

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.active_classes, 43);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::warning(TBoxIssueKind::OrphanClass(leaf_cls)))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnrootedClass(leaf_cls)))
    );
    assert!(
        !report
            .issues
            .iter()
            .any(|issue| matches!(issue.kind, TBoxIssueKind::UnknownParentReference { .. }))
    );
}

/// Проверяет, что класс со статусом `Orphan`, но с живым корнем-предком даёт только `Warning` без блокировки валидности.
#[test]
fn orphan_class_with_frozen_ancestor_is_warning_only() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let orphan_cls = support::add_semantic_class(
        &mut graph,
        "MarkedOrphan",
        "Помеченный сирота",
        UpperRootKind::Wall,
        wall_id,
    );
    let mut orphan_def = graph.class(orphan_cls).unwrap().clone();
    orphan_def.lifecycle = ClassLifecycle::Orphan;
    graph.add_class_unchecked(orphan_def);

    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.stats.warning_count, 1);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::warning(TBoxIssueKind::OrphanClass(orphan_cls)))
    );
}

/// Проверяет ошибку `UnknownParentReference` при ссылке на несуществующий `ClassId`.
#[test]
fn detects_unknown_parent_reference_error() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let bad_child = support::add_semantic_class(
        &mut graph,
        "BadParentRef",
        "Битый родитель",
        UpperRootKind::Wall,
        wall_id,
    );
    let missing_parent = ClassId(777_777);
    graph
        .add_parent_edge_unchecked(
            bad_child,
            ParentEdge {
                parent: missing_parent,
                is_primary: false,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnknownParentReference {
                class_id: bad_child,
                missing_parent,
            }))
    );
}

/// Проверяет ошибку `UnknownPropertyReference` при привязке несуществующего `PropId` к классу.
#[test]
fn detects_unknown_property_reference_error() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let bad_cls = support::add_semantic_class(
        &mut graph,
        "BadPropRef",
        "Битое свойство",
        UpperRootKind::Wall,
        wall_id,
    );
    let missing_prop = PropId(888_888);
    let mut bad_def = graph.class(bad_cls).unwrap().clone();
    bad_def.own_properties.push(ClassPropertyBinding {
        prop_id: missing_prop,
        required: true,
        default_value: None,
        override_type_constraint: None,
    });
    graph.add_class_unchecked(bad_def);

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnknownPropertyReference {
                class_id: bad_cls,
                missing_prop,
            }))
    );
}

/// Проверяет предупреждение `WrapperClassWithoutSemantics` на пустом листовом классе.
#[test]
fn detects_wrapper_class_without_semantics_warning() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let wrapper_cls = graph
        .add_class(
            "EmptyWrapper",
            "Пустая обёртка",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.stats.warning_count, 1);
    let expected_warning = TBoxIssue {
        severity: TBoxSeverity::Warning,
        kind: TBoxIssueKind::WrapperClassWithoutSemantics(wrapper_cls),
    };
    assert!(report.issues.contains(&expected_warning));
}

/// Проверяет все 5 способов снять `WrapperClassWithoutSemantics`: свойство, правила, абстрактность, потомок, `DisjointWith`.
#[test]
fn wrapper_warning_cleared_by_property_rules_abstract_child_or_disjoint() {
    let base_graph = OntologyGraph::with_upper_ontology();
    let wall_id = base_graph.root_class_id(UpperRootKind::Wall).unwrap();
    let thickness_prop = base_graph.standard_props().unwrap().thickness;

    // 1. Собственное свойство снимает предупреждение.
    let mut with_prop = base_graph.clone();
    let cls_prop = with_prop
        .add_class(
            "WithProp",
            "Со свойством",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();
    with_prop
        .bind_class_property(
            cls_prop,
            ClassPropertyBinding {
                prop_id: thickness_prop,
                required: false,
                default_value: None,
                override_type_constraint: None,
            },
        )
        .unwrap();
    assert_eq!(TBoxValidator::validate(&with_prop).issues.len(), 0);

    // 2. Флаг `has_attached_rules = true` снимает предупреждение.
    let mut with_rules = base_graph.clone();
    let cls_rules = with_rules
        .add_class(
            "WithRules",
            "С правилами",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();
    with_rules
        .set_class_has_attached_rules(cls_rules, true)
        .unwrap();
    assert_eq!(TBoxValidator::validate(&with_rules).issues.len(), 0);

    // 3. Абстрактный класс (`is_abstract = true`) не считается обёрткой.
    let mut with_abstract = base_graph.clone();
    let _cls_abs = with_abstract
        .add_class(
            "AbstractWall",
            "Абстрактная стена",
            UpperRootKind::Wall,
            Some(wall_id),
            true,
        )
        .unwrap();
    assert_eq!(TBoxValidator::validate(&with_abstract).issues.len(), 0);

    // 4. Наличие потомка снимает предупреждение с родителя.
    let mut with_child = base_graph.clone();
    let parent_cls = with_child
        .add_class(
            "ParentWithChild",
            "Родитель",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();
    let _child_cls = support::add_semantic_class(
        &mut with_child,
        "ConcreteChild",
        "Потомок",
        UpperRootKind::Wall,
        parent_cls,
    );
    assert_eq!(TBoxValidator::validate(&with_child).issues.len(), 0);

    // 5. Явное `DisjointWith` придаёт классу логическую семантику и снимает предупреждение.
    let mut with_disjoint = base_graph;
    let first_cls = with_disjoint
        .add_class(
            "BrickType",
            "Кирпичный тип",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();
    let second_cls = with_disjoint
        .add_class(
            "TimberType",
            "Деревянный тип",
            UpperRootKind::Wall,
            Some(wall_id),
            false,
        )
        .unwrap();
    with_disjoint
        .add_disjoint_classes(first_cls, second_cls)
        .unwrap();
    assert_eq!(TBoxValidator::validate(&with_disjoint).issues.len(), 0);
}

// ============================================================================
// 5. Локальные проверки Pitfall Gate (единицы, модальность, омонимы, связи, роли)
// ============================================================================

/// Проверяет несовместимые единицы СИ: `Length` с `Second` и аффинную `Temperature` с `CelsiusDelta`.
#[test]
fn detects_invalid_unit_for_quantity_length_and_temperature_delta() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let bad_length = graph
        .add_property(
            "bad_wall_span",
            "Пролёт стены",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Second,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let bad_temp = graph
        .add_property(
            "bad_ambient_temp",
            "Температура среды",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Temperature,
                canonical_unit: UnitOfMeasure::CelsiusDelta,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::InvalidUnitForQuantity(
                bad_length
            )))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::InvalidUnitForQuantity(
                bad_temp
            )))
    );
}

/// Проверяет рекурсивный контроль единиц внутри `Range`, `Array`, `Struct` и валидность совместимых единиц.
#[test]
fn detects_invalid_units_in_nested_types_and_accepts_compatible_units() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let bad_range = graph
        .add_property(
            "bad_area_range",
            "Диапазон площади",
            PropertyType::Range {
                quantity: PhysicalQuantity::Area,
                canonical_unit: UnitOfMeasure::Meter,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let bad_array = graph
        .add_property(
            "bad_mass_list",
            "Список масс",
            PropertyType::Array {
                item_type: Box::new(PropertyType::ScalarQuantity {
                    quantity: PhysicalQuantity::Mass,
                    canonical_unit: UnitOfMeasure::Second,
                }),
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let bad_struct = graph
        .add_property(
            "bad_pressure_struct",
            "Структура давления",
            PropertyType::Struct {
                fields: vec![StructFieldDef {
                    name: "pressure".to_owned(),
                    field_type: PropertyType::ScalarQuantity {
                        quantity: PhysicalQuantity::Pressure,
                        canonical_unit: UnitOfMeasure::Lux,
                    },
                    required: true,
                }],
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    // Совместимые единицы не должны давать ошибок.
    let _ok_slope = graph
        .add_property(
            "ramp_slope_percent",
            "Уклон пандуса в процентах",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Slope,
                canonical_unit: UnitOfMeasure::Percent,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let _ok_delta = graph
        .add_property(
            "thermal_drop",
            "Перепад температур",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::TemperatureDelta,
                canonical_unit: UnitOfMeasure::CelsiusDelta,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 3);
    for prop_id in [bad_range, bad_array, bad_struct] {
        assert!(
            report
                .issues
                .contains(&TBoxIssue::error(TBoxIssueKind::InvalidUnitForQuantity(
                    prop_id
                )))
        );
    }
}

/// Проверяет обнаружение англоязычной деонтической модальности в `snake_case` и `camelCase`.
#[test]
fn detects_english_modality_in_property_codes_snake_and_camel_case() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let cases = [
        ("min_required_width", "Ширина прохода 1"),
        ("max_allowed_distance", "Дистанция эвакуации"),
        ("must_be_fireproof", "Огнестойкость флага"),
        ("minRequiredWidth", "Ширина прохода 2"),
        ("normativeMaxHeight", "Предельная высота"),
    ];
    let mut prop_ids = Vec::new();
    for (code, label) in cases {
        let pid = graph
            .add_property(
                code,
                label,
                PropertyType::ScalarInt,
                None,
                JurisdictionProfile::Global,
                Some(wall_id),
            )
            .unwrap();
        prop_ids.push(pid);
    }

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, prop_ids.len());
    for pid in prop_ids {
        assert!(
            report
                .issues
                .contains(&TBoxIssue::error(TBoxIssueKind::ModalityInPropertyName(
                    pid
                )))
        );
    }
}

/// Проверяет обнаружение русскоязычной деонтической модальности в коде и метке свойства.
#[test]
fn detects_russian_modality_in_property_code_and_label() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let ru_snake = graph
        .add_property(
            "минимально_допустимая_ширина",
            "Параметр проёма 1",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let ru_label_max = graph
        .add_property(
            "escape_param_a",
            "Требуемый максимум протяжённости",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let ru_label_norm = graph
        .add_property(
            "lighting_param_b",
            "Нормативный минимум освещённости",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let ru_label_allow = graph
        .add_property(
            "span_param_c",
            "Максимально допустимый пролёт",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    for pid in [ru_snake, ru_label_max, ru_label_norm, ru_label_allow] {
        assert!(
            report
                .issues
                .contains(&TBoxIssue::error(TBoxIssueKind::ModalityInPropertyName(
                    pid
                )))
        );
    }
}

/// Проверяет отсутствие ложных срабатываний на физических свойствах (`min_outdoor_temperature`, `max_wind_load`, `clear_width`).
#[test]
fn physical_min_max_property_names_have_zero_false_positives() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    // `clear_width` уже присутствует в `StandardProps`; добавляем физические экстремумы и пограничные имена.
    assert!(graph.property_by_code("clear_width").is_some());

    let _min_temp = graph
        .add_property(
            "min_outdoor_temperature",
            "Минимальная наружная температура",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Temperature,
                canonical_unit: UnitOfMeasure::Celsius,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let _max_wind = graph
        .add_property(
            "max_wind_load",
            "Максимальная ветровая нагрузка",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Pressure,
                canonical_unit: UnitOfMeasure::Pascal,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let _word_boundary = graph
        .add_property(
            "admin_required_flag",
            "Флаг подтверждения администратором",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
}

/// Проверяет обнаружение омонимов без `MeasurementMethod` с нормализацией регистра и `ё -> е`.
#[test]
fn detects_homonyms_without_measurement_method_with_case_and_yo_normalization() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let meters = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Meter,
    };

    let height_one = graph
        .add_property(
            "height_v1",
            "Высота",
            meters.clone(),
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let height_two = graph
        .add_property(
            "height_v2",
            "высота",
            meters.clone(),
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let opening_with_yo = graph
        .add_property(
            "opening_yo",
            "Проём",
            meters.clone(),
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let opening_plain = graph
        .add_property(
            "opening_e",
            "Проем",
            meters,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 2);
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::HomonymWithoutMeasurementMethod(vec![height_one, height_two])
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::HomonymWithoutMeasurementMethod(vec![opening_with_yo, opening_plain])
    )));
}

/// Проверяет разрешение омонимов через `MeasurementMethod`, `JurisdictionProfile`, `deprecated` и размерность СИ.
#[test]
fn homonyms_resolved_by_measurement_method_jurisdiction_deprecated_or_quantity() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let meters = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Meter,
    };

    // 1. Разные `MeasurementMethod` (`FireHeightRuSp1` vs `FireHeightBySn20205`).
    let _fire_russia = graph
        .add_property(
            "fire_h_ru",
            "Высота",
            meters.clone(),
            Some(MeasurementMethod::FireHeightRuSp1),
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let _fire_belarus = graph
        .add_property(
            "fire_h_by",
            "Высота",
            meters.clone(),
            Some(MeasurementMethod::FireHeightBySn20205),
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    // 2. Разные `JurisdictionProfile` (`Ru` vs `By`) даже без `MeasurementMethod`.
    let _parapet_russia = graph
        .add_property(
            "parapet_h_ru",
            "Высота парапета",
            meters.clone(),
            None,
            JurisdictionProfile::Specific(Jurisdiction::Ru),
            Some(wall_id),
        )
        .unwrap();
    let _parapet_belarus = graph
        .add_property(
            "parapet_h_by",
            "Высота парапета",
            meters.clone(),
            None,
            JurisdictionProfile::Specific(Jurisdiction::By),
            Some(wall_id),
        )
        .unwrap();

    // 3. Устаревшее свойство (`deprecated = true`) не конфликтует с актуальным.
    let _active_gap = graph
        .add_property(
            "gap_new",
            "Зазор",
            meters.clone(),
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let old_gap = graph
        .add_property(
            "gap_old",
            "Зазор",
            meters.clone(),
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let mut old_def = graph.property(old_gap).unwrap().clone();
    old_def.deprecated = true;
    graph.add_property_unchecked(old_def);

    // 4. Разные физические размерности (`Length` vs `Count`).
    let _step_len = graph
        .add_property(
            "step_m",
            "Шаг",
            meters,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let _step_cnt = graph
        .add_property(
            "step_cnt",
            "Шаг",
            PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Count,
                canonical_unit: UnitOfMeasure::Piece,
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
}

/// Проверяет ошибку `InvalidRelationCardinality` при `min > max` и валидность `min == max` / `max == None`.
#[test]
fn detects_invalid_relation_cardinality_min_gt_max() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let space_id = graph.root_class_id(UpperRootKind::Space).unwrap();

    let bad_rel = graph
        .add_relation(
            "bad_card",
            "Некорректная кардинальность",
            OntologyScope::for_class(space_id),
            OntologyScope::for_class(wall_id),
            Cardinality::new(3, Some(2)),
            None,
        )
        .unwrap();
    let _exact_rel = graph
        .add_relation(
            "exact_card",
            "Точная кардинальность",
            OntologyScope::for_class(space_id),
            OntologyScope::for_class(wall_id),
            Cardinality::new(2, Some(2)),
            None,
        )
        .unwrap();
    let _unbounded_rel = graph
        .add_relation(
            "unbounded_card",
            "Неограниченная кардинальность",
            OntologyScope::for_class(space_id),
            OntologyScope::for_class(wall_id),
            Cardinality::new(5, None),
            None,
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 1);
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::InvalidRelationCardinality {
            relation_id: bad_rel,
            min: 3,
            max: Some(2),
        }
    )));
}

/// Проверяет `EmptyRelationScope`: пустой домен, вычтенный диапазон и несовместимые `required_roles`.
#[test]
fn detects_empty_relation_scope_domain_range_and_disjoint_roles() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let ext_role = graph.root_role_id(UpperRoleKind::External).unwrap();
    let int_role = graph.root_role_id(UpperRoleKind::Internal).unwrap();

    let empty_dom_rel = graph
        .add_relation(
            "empty_dom",
            "Пустой домен",
            OntologyScope::default(),
            OntologyScope::for_class(wall_id),
            Cardinality::new(0, None),
            None,
        )
        .unwrap();
    let empty_rng_rel = graph
        .add_relation(
            "empty_rng",
            "Вычтенный диапазон",
            OntologyScope::for_class(wall_id),
            OntologyScope {
                include_classes: vec![wall_id],
                exclude_classes: vec![wall_id],
                include_subclasses: true,
                required_roles: Vec::new(),
                excluded_roles: Vec::new(),
            },
            Cardinality::new(0, None),
            None,
        )
        .unwrap();
    let conflict_roles_rel = graph
        .add_relation(
            "disjoint_roles_dom",
            "Противоречивые роли домена",
            OntologyScope {
                include_classes: vec![wall_id],
                exclude_classes: Vec::new(),
                include_subclasses: true,
                required_roles: vec![ext_role, int_role],
                excluded_roles: Vec::new(),
            },
            OntologyScope::for_class(wall_id),
            Cardinality::new(0, None),
            None,
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 3);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::EmptyRelationScope {
                relation_id: empty_dom_rel,
                is_domain: true,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::EmptyRelationScope {
                relation_id: empty_rng_rel,
                is_domain: false,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::EmptyRelationScope {
                relation_id: conflict_roles_rel,
                is_domain: true,
            }))
    );
}

/// Проверяет `BrokenInverseRelation`: отсутствующая, асимметричная и несовпадающие `domain`/`range`.
#[test]
fn detects_broken_inverse_relation_all_cases() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();
    let window_id = graph.root_class_id(UpperRootKind::Window).unwrap();
    let space_id = graph.root_class_id(UpperRootKind::Space).unwrap();

    // 1. Ссылка на отсутствующую обратную связь.
    let rel_missing_inv = RelationId(10);
    let ghost_inv = RelationId(999);
    graph.add_relation_unchecked(RelationDefinition {
        id: rel_missing_inv,
        code: "missing_inv".to_owned(),
        label_ru: "Отсутствующая обратная".to_owned(),
        domain_scope: OntologyScope::for_class(wall_id),
        range_scope: OntologyScope::for_class(door_id),
        cardinality: Cardinality::new(0, None),
        inverse: Some(ghost_inv),
        edge_properties: Vec::new(),
        external_uris: Vec::new(),
    });

    // 2. Асимметричная ссылка (`asym_fwd -> asym_back`, но `asym_back.inverse == None`).
    let asym_back = graph
        .add_relation(
            "asym_back",
            "Обратная без ссылки",
            OntologyScope::for_class(door_id),
            OntologyScope::for_class(wall_id),
            Cardinality::new(0, None),
            None,
        )
        .unwrap();
    let asym_fwd = graph
        .add_relation(
            "asym_fwd",
            "Односторонняя прямая",
            OntologyScope::for_class(wall_id),
            OntologyScope::for_class(door_id),
            Cardinality::new(0, None),
            Some(asym_back),
        )
        .unwrap();

    // 3. Несовпадающие области (`Wall -> Door` vs `Window -> Wall`).
    let mismatch_first = RelationId(20);
    let mismatch_second = RelationId(21);
    graph.add_relation_unchecked(RelationDefinition {
        id: mismatch_first,
        code: "mismatch_first".to_owned(),
        label_ru: "Несовпадающие области 1".to_owned(),
        domain_scope: OntologyScope::for_class(wall_id),
        range_scope: OntologyScope::for_class(door_id),
        cardinality: Cardinality::new(0, None),
        inverse: Some(mismatch_second),
        edge_properties: Vec::new(),
        external_uris: Vec::new(),
    });
    graph.add_relation_unchecked(RelationDefinition {
        id: mismatch_second,
        code: "mismatch_second".to_owned(),
        label_ru: "Несовпадающие области 2".to_owned(),
        domain_scope: OntologyScope::for_class(window_id),
        range_scope: OntologyScope::for_class(wall_id),
        cardinality: Cardinality::new(0, None),
        inverse: Some(mismatch_first),
        edge_properties: Vec::new(),
        external_uris: Vec::new(),
    });

    // 4. Корректная симметричная пара (`Space -> Wall` / `Wall -> Space`) не должна вызывать ошибок.
    let ok_fwd = RelationId(30);
    let ok_inv = RelationId(31);
    graph.add_relation_unchecked(RelationDefinition {
        id: ok_fwd,
        code: "ok_fwd".to_owned(),
        label_ru: "Корректная прямая".to_owned(),
        domain_scope: OntologyScope::for_class(space_id),
        range_scope: OntologyScope::for_class(wall_id),
        cardinality: Cardinality::new(1, None),
        inverse: Some(ok_inv),
        edge_properties: Vec::new(),
        external_uris: Vec::new(),
    });
    graph.add_relation_unchecked(RelationDefinition {
        id: ok_inv,
        code: "ok_inv".to_owned(),
        label_ru: "Корректная обратная".to_owned(),
        domain_scope: OntologyScope::for_class(wall_id),
        range_scope: OntologyScope::for_class(space_id),
        cardinality: Cardinality::new(0, Some(2)),
        inverse: Some(ok_fwd),
        edge_properties: Vec::new(),
        external_uris: Vec::new(),
    });

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 4);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::BrokenInverseRelation {
                relation_id: rel_missing_inv,
                inverse_id: ghost_inv,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::BrokenInverseRelation {
                relation_id: asym_fwd,
                inverse_id: asym_back,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::BrokenInverseRelation {
                relation_id: mismatch_first,
                inverse_id: mismatch_second,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::BrokenInverseRelation {
                relation_id: mismatch_second,
                inverse_id: mismatch_first,
            }))
    );
}

/// Проверяет ошибку `UnknownRelationEdgeProperty` при несуществующем свойстве ребра связи.
#[test]
fn detects_unknown_relation_edge_property() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let missing_prop = PropId(555_555);
    let rel_id = RelationId(42);
    graph.add_relation_unchecked(RelationDefinition {
        id: rel_id,
        code: "rel_bad_edge_prop".to_owned(),
        label_ru: "Связь с битым атрибутом ребра".to_owned(),
        domain_scope: OntologyScope::for_class(wall_id),
        range_scope: OntologyScope::for_class(wall_id),
        cardinality: Cardinality::new(0, None),
        inverse: None,
        edge_properties: vec![missing_prop],
        external_uris: Vec::new(),
    });

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 1);
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownRelationEdgeProperty {
            relation_id: rel_id,
            missing_prop,
        }
    )));
}

/// Проверяет `RoleApplicableToEmptyScope` для пустого списка классов, вычитания и конфликта ролей.
#[test]
fn detects_role_applicable_to_empty_scope_all_cases() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let ext_role = graph.root_role_id(UpperRoleKind::External).unwrap();

    let role_empty = graph
        .add_role(
            "EmptyRole",
            "Пустая роль",
            Vec::new(),
            OntologyScope::default(),
        )
        .unwrap();
    let role_excluded = graph
        .add_role(
            "ExcludedRole",
            "Исключённая роль",
            Vec::new(),
            OntologyScope {
                include_classes: vec![wall_id],
                exclude_classes: vec![wall_id],
                include_subclasses: true,
                required_roles: Vec::new(),
                excluded_roles: Vec::new(),
            },
        )
        .unwrap();
    let role_self_contradict = graph
        .add_role(
            "ContradictRole",
            "Противоречивая по ролям",
            Vec::new(),
            OntologyScope {
                include_classes: vec![wall_id],
                exclude_classes: Vec::new(),
                include_subclasses: true,
                required_roles: vec![ext_role],
                excluded_roles: vec![ext_role],
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);

    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 3);
    for role_id in [role_empty, role_excluded, role_self_contradict] {
        assert!(report.issues.contains(&TBoxIssue::error(
            TBoxIssueKind::RoleApplicableToEmptyScope(role_id)
        )));
    }
}

// ============================================================================
// 6. Экспорт и импорт OWL 2 (Turtle / JSON-LD) и SKOS
// ============================================================================

/// Проверяет базовую структуру `export_owl_turtle`: префиксы, классы, иерархию, `disjointWith`, `equivalentClass`, `@ru`, `exactMatch`.
#[test]
fn export_owl_turtle_prefixes_classes_axioms_and_cyrillic() {
    let graph = support::build_rich_valid_graph();
    let turtle = export_owl_turtle(&graph, "https://example.org/normacore#");

    assert!(turtle.contains("@prefix owl: <http://www.w3.org/2002/07/owl#> ."));
    assert!(turtle.contains("@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> ."));
    assert!(turtle.contains("@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> ."));
    assert!(turtle.contains("@prefix skos: <http://www.w3.org/2004/02/skos/core#> ."));
    assert!(turtle.contains("@prefix xsd: <http://www.w3.org/2001/XMLSchema#> ."));
    assert!(turtle.contains("@prefix nc: <https://example.org/normacore#> ."));
    assert!(turtle.contains("<https://example.org/normacore> a owl:Ontology ."));

    assert!(turtle.contains("nc:Wall a owl:Class ;"));
    assert!(turtle.contains("rdfs:label \"Стена\"@ru ;"));
    assert!(turtle.contains("rdfs:subClassOf nc:EnvelopeElement ;"));
    assert!(turtle.contains("owl:disjointWith "));
    assert!(turtle.contains("nc:SwingDoor a owl:Class ;"));
    assert!(turtle.contains("owl:equivalentClass nc:HingedDoorAlias"));
    assert!(turtle.contains("owl:disjointWith nc:SlidingDoor"));
    assert!(turtle.contains("skos:exactMatch <https://identifier.buildingsmart.org/uri/buildingsmart/ifc/4.3/class/IfcWall>, <https://normacore.org/ext/ksi/wall_brick>"));
}

/// Проверяет экранирование спецсимволов в строковых литералах `Turtle 1.1` и нормализацию `base_iri`.
#[test]
fn export_owl_turtle_escapes_strings_and_normalizes_base_iri() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let _escaped_cls = support::add_semantic_class(
        &mut graph,
        "EscapedWall",
        "Стена \"EI-60\" \\ слой\nстрока2\r\tтаб\x07",
        UpperRootKind::Wall,
        wall_id,
    );

    // 1. `base_iri` без `#` в конце автоматически дополняется `#`.
    let turtle_no_hash = export_owl_turtle(&graph, "https://example.org/onto");
    assert!(turtle_no_hash.contains("@prefix nc: <https://example.org/onto#> ."));
    assert!(turtle_no_hash.contains("<https://example.org/onto> a owl:Ontology ."));
    assert!(
        turtle_no_hash
            .contains(r#"rdfs:label "Стена \"EI-60\" \\ слой\nстрока2\r\tтаб\u0007"@ru ;"#)
    );

    // 2. Пустой `base_iri` подставляет канонический URI `NormaCore`.
    let turtle_default = export_owl_turtle(&graph, "   ");
    assert!(turtle_default.contains("@prefix nc: <https://normacore.org/ontology#> ."));

    // 3. Недопустимые символы в `base_iri` кодируются percent-encoding.
    let turtle_encoded = export_owl_turtle(&graph, "https://example.org/my onto<1>");
    assert!(turtle_encoded.contains("@prefix nc: <https://example.org/my%20onto%3C1%3E#> ."));
}

/// Проверяет экспорт `owl:DatatypeProperty` (все XSD-типы) и `owl:ObjectProperty` с `owl:inverseOf`.
#[test]
fn export_owl_turtle_datatype_and_object_properties_with_inverse() {
    let mut graph = support::build_rich_valid_graph();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let _bool_prop = graph
        .add_property(
            "is_prefabricated",
            "Заводской готовности",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let turtle = export_owl_turtle(&graph, "https://normacore.org/ontology#");

    assert!(turtle.contains("nc:airborne_sound_index a owl:DatatypeProperty ;"));
    assert!(turtle.contains("rdfs:domain nc:AcousticBrickWall ;"));
    assert!(turtle.contains("rdfs:range xsd:decimal ;"));
    assert!(turtle.contains("nc:floor_index a owl:DatatypeProperty ;"));
    assert!(turtle.contains("rdfs:range xsd:integer ."));
    assert!(turtle.contains("nc:is_prefabricated a owl:DatatypeProperty ;"));
    assert!(turtle.contains("rdfs:range xsd:boolean ."));
    assert!(turtle.contains("nc:certificate_issue_date a owl:DatatypeProperty ;"));
    assert!(turtle.contains("rdfs:range xsd:date ."));
    assert!(turtle.contains("nc:layer_composition a owl:DatatypeProperty ;"));
    assert!(turtle.contains("rdfs:range xsd:string ."));

    assert!(turtle.contains("nc:bounded_by a owl:ObjectProperty ;"));
    assert!(turtle.contains("rdfs:domain nc:Space ;"));
    assert!(turtle.contains("rdfs:range nc:Wall ;"));
    assert!(turtle.contains("owl:inverseOf nc:bounds_space ;"));
    assert!(turtle.contains("nc:bounds_space a owl:ObjectProperty ;"));
    assert!(turtle.contains("owl:inverseOf nc:bounded_by ."));
}

/// Проверяет исключение `Deleted` сущностей и безопасный fallback для невалидных `PN_LOCAL` кодов.
#[test]
fn export_owl_turtle_excludes_deleted_and_sanitizes_invalid_pn_local() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let doomed_cls = support::add_semantic_class(
        &mut graph,
        "DoomedDeletedClass",
        "Удалённый класс",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.soft_delete_class(doomed_cls).unwrap();

    let deleted_role = RoleId(200);
    let mut doomed_role = support::raw_role(
        deleted_role,
        "DoomedDeletedRole",
        "Удалённая роль",
        Vec::new(),
        OntologyScope::for_class(wall_id),
    );
    doomed_role.lifecycle = ClassLifecycle::Deleted;
    graph.add_role_unchecked(doomed_role);

    let cyrillic_code_cls = support::add_semantic_class(
        &mut graph,
        "Стена 1/А",
        "Стена с невалидным локальным именем",
        UpperRootKind::Wall,
        wall_id,
    );

    let turtle = export_owl_turtle(&graph, "https://normacore.org/ontology#");

    assert!(!turtle.contains("DoomedDeletedClass"));
    assert!(!turtle.contains("Удалённый класс"));
    assert!(!turtle.contains("DoomedDeletedRole"));
    assert!(!turtle.contains("Удалённая роль"));
    assert!(turtle.contains(&format!("nc:class_{} a owl:Class ;", cyrillic_code_cls.0)));
}

/// Проверяет 100% байт-в-байт детерминизм `export_owl_turtle`, включая независимость от порядка вставки.
#[test]
fn export_owl_turtle_is_byte_for_byte_deterministic() {
    let rich_graph = support::build_rich_valid_graph();
    let first_dump = export_owl_turtle(&rich_graph, "https://normacore.org/onto#");
    let second_dump = export_owl_turtle(&rich_graph, "https://normacore.org/onto#");
    assert_eq!(first_dump, second_dump);

    // Собираем два графа с одинаковыми `ClassId`, вставленными в противоположном порядке.
    let mut forward_graph = OntologyGraph::empty();
    let mut reverse_graph = OntologyGraph::empty();
    let defs = [
        support::raw_class(
            ClassId(10),
            "ClsTen",
            "Десятый",
            UpperRootKind::Wall,
            Vec::new(),
            true,
        ),
        support::raw_class(
            ClassId(2),
            "ClsTwo",
            "Второй",
            UpperRootKind::Wall,
            Vec::new(),
            true,
        ),
        support::raw_class(
            ClassId(5),
            "ClsFive",
            "Пятый",
            UpperRootKind::Wall,
            vec![ParentEdge {
                parent: ClassId(2),
                is_primary: true,
            }],
            true,
        ),
    ];
    for def in &defs {
        forward_graph.add_class_unchecked(def.clone());
    }
    for def in defs.iter().rev() {
        reverse_graph.add_class_unchecked(def.clone());
    }

    assert_eq!(
        export_owl_turtle(&forward_graph, "https://normacore.org/onto#"),
        export_owl_turtle(&reverse_graph, "https://normacore.org/onto#")
    );
}

/// Проверяет экспорт `SKOS`: `ConceptScheme`, `Concept`, `broader`, `topConceptOf`, `@ru`, исключение `Deleted` и детерминизм.
#[test]
fn export_skos_turtle_structure_top_concepts_and_determinism() {
    let mut graph = support::build_rich_valid_graph();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let doomed_cls = support::add_semantic_class(
        &mut graph,
        "DeletedSkosConcept",
        "Удалённый концепт",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.soft_delete_class(doomed_cls).unwrap();

    let skos_first = export_skos_turtle(&graph, "https://normacore.org/skos#");
    let skos_second = export_skos_turtle(&graph, "https://normacore.org/skos#");

    assert_eq!(skos_first, skos_second);
    assert!(skos_first.contains("@prefix skos: <http://www.w3.org/2004/02/skos/core#> ."));
    assert!(skos_first.contains("nc:NormaCoreScheme a skos:ConceptScheme ;"));
    assert!(skos_first.contains("skos:prefLabel \"Онтология NormaCore\"@ru ."));
    assert!(skos_first.contains("nc:PhysicalEntity a skos:Concept ;"));
    assert!(skos_first.contains("skos:topConceptOf nc:NormaCoreScheme"));
    assert!(skos_first.contains("nc:Wall a skos:Concept ;"));
    assert!(skos_first.contains("skos:inScheme nc:NormaCoreScheme ;"));
    assert!(skos_first.contains("skos:prefLabel \"Стена\"@ru ;"));
    assert!(skos_first.contains("skos:notation \"Wall\" ;"));
    assert!(skos_first.contains("skos:broader nc:EnvelopeElement"));
    assert!(skos_first.contains("nc:FireWallType1 a skos:Concept ;"));
    assert!(skos_first.contains("skos:broader nc:FireBarrier"));
    assert!(!skos_first.contains("DeletedSkosConcept"));
}

/// Проверяет полный lossless round-trip `export_owl_jsonld` -> `import_owl_jsonld` -> `export_owl_jsonld` на богатом графе.
#[test]
fn export_import_owl_jsonld_lossless_round_trip_on_rich_graph() {
    let original = support::build_rich_valid_graph();
    let original_report = TBoxValidator::validate(&original);
    assert!(original_report.is_valid);

    let exported_first = export_owl_jsonld(&original, "https://normacore.org/test#");
    let imported =
        import_owl_jsonld(&exported_first).expect("импорт валидного JSON-LD обязан успевать");
    let exported_second = export_owl_jsonld(&imported, "https://normacore.org/test#");

    // 1. Повторный экспорт байт-в-байт / структурно равен исходному JSON-LD.
    assert_eq!(exported_first, exported_second);

    // 2. Валидатор даёт идентичный отчёт.
    let imported_report = TBoxValidator::validate(&imported);
    assert_eq!(original_report.is_valid, imported_report.is_valid);
    assert_eq!(original_report.stats, imported_report.stats);
    assert_eq!(original_report.issues, imported_report.issues);

    // 3. Восстановлены все замороженные корни Upper Ontology, базовые роли и `StandardProps`.
    for &root_kind in UpperRootKind::all() {
        assert_eq!(
            imported.root_class_id(root_kind),
            original.root_class_id(root_kind)
        );
    }
    for &role_kind in UpperRoleKind::all() {
        assert_eq!(
            imported.root_role_id(role_kind),
            original.root_role_id(role_kind)
        );
    }
    assert_eq!(imported.standard_props(), original.standard_props());
    assert!(imported.standard_props().is_some());

    // 4. Сохранены `primary_parent`, `effective_properties`, `MeasurementMethod`, `Cardinality` и `inverse`.
    let orig_wall = original.class_by_code("AcousticBrickWall").unwrap();
    let imp_wall = imported.class_by_code("AcousticBrickWall").unwrap();
    assert_eq!(orig_wall.primary_parent(), imp_wall.primary_parent());
    let mut orig_own_sorted = orig_wall.own_properties.clone();
    orig_own_sorted.sort_by_key(|b| b.prop_id);
    assert_eq!(orig_own_sorted, imp_wall.own_properties);
    assert_eq!(
        original.effective_properties(orig_wall.id).unwrap(),
        imported.effective_properties(imp_wall.id).unwrap()
    );

    let orig_rel = original
        .relations()
        .iter()
        .find(|r| r.code == "bounded_by")
        .unwrap();
    let imp_rel = imported
        .relations()
        .iter()
        .find(|r| r.code == "bounded_by")
        .unwrap();
    assert_eq!(orig_rel, imp_rel);
}

/// Проверяет импорт внешнего `JSON-LD` без `nc:id` (автогенерация ID) и с простой строкой `rdfs:label`.
#[test]
fn import_owl_jsonld_accepts_plain_labels_and_autogenerated_ids() {
    let payload = json!({
        "@context": { "nc": "https://example.org/ext#" },
        "@graph": [
            {
                "@id": "nc:root_wall",
                "@type": "owl:Class",
                "nc:code": "Wall",
                "rdfs:label": "Стена",
                "nc:root": "WALL",
                "nc:mutability": "FROZEN_ROOT"
            },
            {
                "@id": "nc:brick_wall",
                "@type": "owl:Class",
                "nc:code": "BrickWall",
                "rdfs:label": "Кирпичная стена",
                "nc:root": "WALL",
                "nc:hasAttachedRules": true,
                "rdfs:subClassOf": ["nc:root_wall"],
                "nc:primaryParent": "nc:root_wall"
            }
        ]
    });

    let imported = import_owl_jsonld(&payload).expect("упрощённый JSON-LD обязан импортироваться");
    let wall = imported.class_by_code("Wall").unwrap();
    let brick = imported.class_by_code("BrickWall").unwrap();
    let report = TBoxValidator::validate(&imported);

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
    assert_eq!(imported.root_class_id(UpperRootKind::Wall), Some(wall.id));
    assert_eq!(brick.label_ru, "Кирпичная стена");
    assert_eq!(brick.primary_parent(), Some(wall.id));
}

/// Проверяет отклонение невалидного корня и отсутствующего/некорректного `@graph` при импорте `JSON-LD`.
#[test]
fn import_owl_jsonld_rejects_invalid_root_and_missing_graph() {
    assert_eq!(
        import_owl_jsonld(&Value::Null).unwrap_err(),
        ExportError::InvalidRoot
    );
    assert_eq!(
        import_owl_jsonld(&json!([])).unwrap_err(),
        ExportError::InvalidRoot
    );
    assert_eq!(
        import_owl_jsonld(&json!("str")).unwrap_err(),
        ExportError::InvalidRoot
    );

    assert_eq!(
        import_owl_jsonld(&json!({})).unwrap_err(),
        ExportError::MissingGraph
    );
    assert_eq!(
        import_owl_jsonld(&json!({ "@graph": "not-an-array" })).unwrap_err(),
        ExportError::MissingGraph
    );
}

/// Проверяет отклонение некорректного узла `@graph` и пустого `@id`.
#[test]
fn import_owl_jsonld_rejects_invalid_node_and_empty_id() {
    let unknown_type = json!({
        "@graph": [
            { "@id": "nc:x", "@type": "owl:UnknownType", "nc:code": "X", "rdfs:label": "X" }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&unknown_type),
        Err(ExportError::InvalidNode { index: 0, .. })
    ));

    let empty_id = json!({
        "@graph": [
            {
                "@id": "   ",
                "@type": "owl:Class",
                "nc:code": "EmptyId",
                "rdfs:label": "Пустой ID",
                "nc:root": "WALL"
            }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&empty_id),
        Err(ExportError::InvalidField { field: "@id", .. })
    ));
}

/// Проверяет отклонение битых ссылок и кросс-категориальных ссылок `@id` при импорте `JSON-LD`.
#[test]
fn import_owl_jsonld_rejects_broken_and_cross_category_references() {
    // 1. Битая ссылка в `rdfs:subClassOf`.
    let missing_parent = json!({
        "@graph": [
            {
                "@id": "nc:class/1",
                "@type": "owl:Class",
                "nc:id": 1,
                "nc:code": "OrphanCls",
                "rdfs:label": "Класс с битым родителем",
                "nc:root": "WALL",
                "rdfs:subClassOf": ["nc:class/999"]
            }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&missing_parent),
        Err(ExportError::InvalidReference {
            field: "rdfs:subClassOf",
            ..
        })
    ));

    // 2. Битая ссылка в `nc:ownProperties`.
    let missing_prop = json!({
        "@graph": [
            {
                "@id": "nc:class/1",
                "@type": "owl:Class",
                "nc:id": 1,
                "nc:code": "ClsBadProp",
                "rdfs:label": "Класс с битым свойством",
                "nc:root": "WALL",
                "nc:ownProperties": [{ "property": "nc:prop/777", "required": true }]
            }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&missing_prop),
        Err(ExportError::InvalidReference {
            field: "nc:ownProperties",
            ..
        })
    ));

    // 3. Кросс-категориальная ссылка: класс указывает на `@id` роли в `rdfs:subClassOf`.
    let cross_kind = json!({
        "@graph": [
            {
                "@id": "nc:role/1",
                "@type": "nc:Role",
                "nc:id": 1,
                "nc:code": "External",
                "rdfs:label": "Наружный",
                "nc:applicableTo": {}
            },
            {
                "@id": "nc:class/1",
                "@type": "owl:Class",
                "nc:id": 1,
                "nc:code": "BadInheritRole",
                "rdfs:label": "Наследует роль",
                "nc:root": "WALL",
                "rdfs:subClassOf": ["nc:role/1"]
            }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&cross_kind),
        Err(ExportError::InvalidReference {
            field: "rdfs:subClassOf",
            ..
        })
    ));

    // 4. Битая обратная связь `owl:inverseOf`.
    let missing_inverse = json!({
        "@graph": [
            {
                "@id": "nc:rel/1",
                "@type": "owl:ObjectProperty",
                "nc:id": 1,
                "nc:code": "rel_one",
                "rdfs:label": "Связь",
                "nc:domainScope": {},
                "nc:rangeScope": {},
                "nc:cardinality": { "min": 0, "max": null },
                "owl:inverseOf": "nc:rel/404"
            }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&missing_inverse),
        Err(ExportError::InvalidReference {
            field: "owl:inverseOf",
            ..
        })
    ));
}

/// Проверяет отклонение дубликатов `@id` и числовых `nc:id` при импорте `JSON-LD`.
#[test]
fn import_owl_jsonld_rejects_duplicate_iri_and_raw_ids() {
    let dup_iri = json!({
        "@graph": [
            { "@id": "nc:class/1", "@type": "owl:Class", "nc:id": 1, "nc:code": "A", "rdfs:label": "A", "nc:root": "WALL" },
            { "@id": "nc:class/1", "@type": "owl:Class", "nc:id": 2, "nc:code": "B", "rdfs:label": "B", "nc:root": "WALL" }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&dup_iri),
        Err(ExportError::DuplicateId(_))
    ));

    let dup_raw_id = json!({
        "@graph": [
            { "@id": "nc:class/a", "@type": "owl:Class", "nc:id": 7, "nc:code": "A", "rdfs:label": "A", "nc:root": "WALL" },
            { "@id": "nc:class/b", "@type": "owl:Class", "nc:id": 7, "nc:code": "B", "rdfs:label": "B", "nc:root": "WALL" }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&dup_raw_id),
        Err(ExportError::DuplicateId(_))
    ));
}

/// Проверяет отклонение дубликатов `nc:code` отдельно в каждой категории (`class`, `role`, `property`, `relation`).
#[test]
fn import_owl_jsonld_rejects_duplicate_codes_in_all_categories() {
    let dup_class = json!({
        "@graph": [
            { "@id": "nc:class/1", "@type": "owl:Class", "nc:id": 1, "nc:code": "SameCode", "rdfs:label": "A", "nc:root": "WALL" },
            { "@id": "nc:class/2", "@type": "owl:Class", "nc:id": 2, "nc:code": "SameCode", "rdfs:label": "B", "nc:root": "WALL" }
        ]
    });
    assert_eq!(
        import_owl_jsonld(&dup_class).unwrap_err(),
        ExportError::DuplicateCode {
            kind: "class",
            code: "SameCode".to_owned(),
        }
    );

    let dup_role = json!({
        "@graph": [
            { "@id": "nc:role/1", "@type": "nc:Role", "nc:id": 1, "nc:code": "SameRole", "rdfs:label": "A", "nc:applicableTo": {} },
            { "@id": "nc:role/2", "@type": "nc:Role", "nc:id": 2, "nc:code": "SameRole", "rdfs:label": "B", "nc:applicableTo": {} }
        ]
    });
    assert_eq!(
        import_owl_jsonld(&dup_role).unwrap_err(),
        ExportError::DuplicateCode {
            kind: "role",
            code: "SameRole".to_owned(),
        }
    );

    let dup_prop = json!({
        "@graph": [
            { "@id": "nc:prop/1", "@type": "owl:DatatypeProperty", "nc:id": 1, "nc:code": "same_prop", "rdfs:label": "A", "nc:valueType": "scalar_int" },
            { "@id": "nc:prop/2", "@type": "owl:DatatypeProperty", "nc:id": 2, "nc:code": "same_prop", "rdfs:label": "B", "nc:valueType": "scalar_int" }
        ]
    });
    assert_eq!(
        import_owl_jsonld(&dup_prop).unwrap_err(),
        ExportError::DuplicateCode {
            kind: "property",
            code: "same_prop".to_owned(),
        }
    );

    let dup_rel = json!({
        "@graph": [
            { "@id": "nc:rel/1", "@type": "owl:ObjectProperty", "nc:id": 1, "nc:code": "same_rel", "rdfs:label": "A", "nc:domainScope": {}, "nc:rangeScope": {}, "nc:cardinality": { "min": 0, "max": null } },
            { "@id": "nc:rel/2", "@type": "owl:ObjectProperty", "nc:id": 2, "nc:code": "same_rel", "rdfs:label": "B", "nc:domainScope": {}, "nc:rangeScope": {}, "nc:cardinality": { "min": 0, "max": null } }
        ]
    });
    assert_eq!(
        import_owl_jsonld(&dup_rel).unwrap_err(),
        ExportError::DuplicateCode {
            kind: "relation",
            code: "same_rel".to_owned(),
        }
    );
}

/// Проверяет защиту от OOM на разреженных огромных идентификаторах (`ClassId(u32::MAX - 5)`) при импорте, валидации и экспорте.
#[test]
fn sparse_huge_ids_u32_max_import_validate_and_export_without_oom() {
    let huge_class_raw = u32::MAX - 5;
    let huge_role_raw = u32::MAX - 3;
    let huge_prop_raw = u32::MAX - 2;
    let huge_rel_raw = u32::MAX - 1;

    let payload = json!({
        "@context": { "nc": "https://normacore.org/sparse#" },
        "@graph": [
            {
                "@id": "nc:class/4",
                "@type": "owl:Class",
                "nc:id": 4,
                "nc:code": "PhysicalEntity",
                "rdfs:label": { "@value": "Физическая сущность", "@language": "ru" },
                "nc:root": "PHYSICAL_ENTITY",
                "nc:mutability": "FROZEN_ROOT",
                "nc:abstract": true
            },
            {
                "@id": format!("nc:class/{huge_class_raw}"),
                "@type": "owl:Class",
                "nc:id": huge_class_raw,
                "nc:code": "HugeSparseWall",
                "rdfs:label": { "@value": "Разреженная стена", "@language": "ru" },
                "nc:root": "WALL",
                "nc:hasAttachedRules": true,
                "rdfs:subClassOf": ["nc:class/4"],
                "nc:primaryParent": "nc:class/4",
                "nc:ownProperties": [{ "property": format!("nc:prop/{huge_prop_raw}"), "required": true }]
            },
            {
                "@id": format!("nc:role/{huge_role_raw}"),
                "@type": "nc:Role",
                "nc:id": huge_role_raw,
                "nc:code": "HugeSparseRole",
                "rdfs:label": { "@value": "Разреженная роль", "@language": "ru" },
                "nc:applicableTo": {
                    "includeClasses": [format!("nc:class/{huge_class_raw}")],
                    "includeSubclasses": true
                }
            },
            {
                "@id": format!("nc:prop/{huge_prop_raw}"),
                "@type": "owl:DatatypeProperty",
                "nc:id": huge_prop_raw,
                "nc:code": "sparse_thickness",
                "rdfs:label": { "@value": "Разреженная толщина", "@language": "ru" },
                "nc:valueType": {
                    "scalar_quantity": {
                        "quantity": "LENGTH",
                        "canonical_unit": "METER"
                    }
                },
                "nc:ownerClass": format!("nc:class/{huge_class_raw}")
            },
            {
                "@id": format!("nc:rel/{huge_rel_raw}"),
                "@type": "owl:ObjectProperty",
                "nc:id": huge_rel_raw,
                "nc:code": "sparse_touches",
                "rdfs:label": { "@value": "Касается", "@language": "ru" },
                "nc:domainScope": { "includeClasses": [format!("nc:class/{huge_class_raw}")], "includeSubclasses": true },
                "nc:rangeScope": { "includeClasses": [format!("nc:class/{huge_class_raw}")], "includeSubclasses": true },
                "nc:cardinality": { "min": 0, "max": null }
            }
        ]
    });

    let imported =
        import_owl_jsonld(&payload).expect("импорт разреженных huge ID не должен вызывать OOM");
    let report = TBoxValidator::validate(&imported);
    let closure = report
        .closure
        .as_ref()
        .expect("замыкание обязано построиться без OOM");

    assert!(report.is_valid);
    assert_eq!(report.issues.len(), 0);
    assert_eq!(report.stats.active_classes, 2);
    assert!(closure.is_subclass_of(ClassId(huge_class_raw), ClassId(4)));

    let turtle = export_owl_turtle(&imported, "https://normacore.org/sparse#");
    let skos = export_skos_turtle(&imported, "https://normacore.org/sparse#");
    let round_trip_json = export_owl_jsonld(&imported, "https://normacore.org/sparse#");
    let reimported = import_owl_jsonld(&round_trip_json).unwrap();

    assert!(turtle.contains("nc:HugeSparseWall a owl:Class ;"));
    assert!(skos.contains("nc:HugeSparseWall a skos:Concept ;"));
    assert!(reimported.class(ClassId(huge_class_raw)).is_some());
    assert!(reimported.role(RoleId(huge_role_raw)).is_some());
    assert!(reimported.property(PropId(huge_prop_raw)).is_some());
    assert!(reimported.relation(RelationId(huge_rel_raw)).is_some());
}

// ============================================================================
// 7. Стресс-тесты масштаба 100 000 классов (< 200 мс в release)
// ============================================================================

/// Стресс-тест: валидация чистого `T-Box` графа ровно на 100 000 активных классов укладывается в бюджет.
#[test]
fn validate_100k_classes_under_budget() {
    let (graph, _, _) = support::build_synthetic_tbox_100k();
    assert_eq!(graph.classes().len(), support::STRESS_CLASS_COUNT);

    let started = Instant::now();
    let report = TBoxValidator::validate(&graph);
    let elapsed = started.elapsed();

    assert!(report.is_valid);
    assert_eq!(report.stats.active_classes, support::STRESS_CLASS_COUNT);
    assert_eq!(report.stats.error_count, 0);
    assert_eq!(report.stats.warning_count, 0);
    assert_eq!(report.stats.unsatisfiable_classes, 0);
    assert_eq!(report.stats.redundant_edges, 0);
    assert!(report.closure.is_some());

    #[cfg(not(debug_assertions))]
    assert!(
        elapsed.as_millis() < 200,
        "валидация 100K классов заняла {elapsed:?} > 200 мс"
    );
    #[cfg(debug_assertions)]
    assert!(
        elapsed.as_millis() < 5_000,
        "debug-валидация 100K классов заняла {elapsed:?} >= 5000 мс"
    );
}

/// Стресс-тест: на 100 000-классовом графе с 1 внедрённым конфликтом `DisjointWith` валидатор
/// выделяет ровно 1 корневой конфликт с валидным минимальным объяснением и укладывается в бюджет.
#[test]
fn validate_100k_classes_with_injected_disjoint_conflict() {
    let (mut graph, wall_leaf, door_node) = support::build_synthetic_tbox_100k();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();

    // Внедряем единственный глубокий конфликт между ветками `Wall` и `Door`.
    graph.add_parent_edge(wall_leaf, door_node, false).unwrap();

    let started = Instant::now();
    let report = TBoxValidator::validate(&graph);
    let elapsed = started.elapsed();

    let explanations = support::extract_disjoint_explanations(&report.issues);

    assert!(!report.is_valid);
    assert!(report.closure.is_some());
    assert_eq!(report.stats.active_classes, support::STRESS_CLASS_COUNT);
    assert_eq!(report.stats.error_count, 1);
    assert_eq!(report.stats.warning_count, 0);
    assert_eq!(report.stats.unsatisfiable_classes, 1);
    assert_eq!(explanations.len(), 1);
    let expl = explanations[0];
    assert_eq!(expl.class_id, wall_leaf);
    assert_eq!(expl.disjoint_a, wall_id);
    assert_eq!(expl.disjoint_b, door_id);
    assert!(support::is_valid_class_path(
        &graph,
        &expl.path_to_a,
        wall_leaf,
        wall_id
    ));
    assert!(support::is_valid_class_path(
        &graph,
        &expl.path_to_b,
        wall_leaf,
        door_id
    ));

    #[cfg(not(debug_assertions))]
    assert!(
        elapsed.as_millis() < 200,
        "валидация 100K классов с конфликтом заняла {elapsed:?} > 200 мс"
    );
    #[cfg(debug_assertions)]
    assert!(
        elapsed.as_millis() < 5_000,
        "debug-валидация 100K классов с конфликтом заняла {elapsed:?} >= 5000 мс"
    );
}

// ============================================================================
// 8. Превентивные security/correctness тесты: инвертированные диапазоны, слои и DoS-лимиты
// ============================================================================

/// Проверяет обнаружение инвертированного `PropertyValue::Range { min > max }`,
/// неположительной толщины `MaterialLayers` и невалидных единиц `override_type_constraint`.
#[test]
fn detects_invalid_property_default_values_and_override_units() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let thickness_prop = graph.standard_props().unwrap().thickness;
    let length_prop = graph.standard_props().unwrap().length;
    let area_prop = graph.standard_props().unwrap().area;

    let bad_cls = support::add_semantic_class(
        &mut graph,
        "BadDefaultsWall",
        "Стена с битыми значениями по умолчанию",
        UpperRootKind::Wall,
        wall_id,
    );
    // 1. Инвертированный диапазон `min > max`.
    graph
        .bind_class_property(
            bad_cls,
            ClassPropertyBinding {
                prop_id: thickness_prop,
                required: false,
                default_value: Some(PropertyValue::Range {
                    min: support::rat(50, 1),
                    max: support::rat(10, 1),
                }),
                override_type_constraint: None,
            },
        )
        .unwrap();
    // 2. Неположительная толщина слоя материала.
    graph
        .bind_class_property(
            bad_cls,
            ClassPropertyBinding {
                prop_id: length_prop,
                required: false,
                default_value: Some(PropertyValue::MaterialLayers(vec![MaterialLayer {
                    material_code: "ZERO_LAYER".to_owned(),
                    thickness_mm: support::rat(0, 1),
                    combustibility_group: None,
                    thermal_conductivity: None,
                }])),
                override_type_constraint: None,
            },
        )
        .unwrap();
    // 3. Несовместимые единицы в `override_type_constraint`.
    graph
        .bind_class_property(
            bad_cls,
            ClassPropertyBinding {
                prop_id: area_prop,
                required: false,
                default_value: None,
                override_type_constraint: Some(PropertyType::ScalarQuantity {
                    quantity: PhysicalQuantity::Area,
                    canonical_unit: UnitOfMeasure::Second,
                }),
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    assert!(!report.is_valid);
    assert_eq!(report.stats.error_count, 3);
    for prop_id in [thickness_prop, length_prop, area_prop] {
        assert!(report.issues.contains(&TBoxIssue::error(
            TBoxIssueKind::InvalidPropertyDefaultValue {
                class_id: bad_cls,
                prop_id,
            }
        )));
    }
}

/// Проверяет безопасность `import_owl_jsonld`: пустой `nc:code`, `nc:id = u32::MAX` + автогенерация ID.
#[test]
fn import_owl_jsonld_handles_u32_max_with_autogen_and_rejects_empty_code() {
    let empty_code = json!({
        "@graph": [
            {
                "@id": "nc:class/1",
                "@type": "owl:Class",
                "nc:code": "   ",
                "rdfs:label": "Пустой код",
                "nc:root": "WALL"
            }
        ]
    });
    assert!(matches!(
        import_owl_jsonld(&empty_code),
        Err(ExportError::InvalidField {
            field: "nc:code",
            ..
        })
    ));

    // Явный `nc:id = u32::MAX` + узел без `nc:id` не должен зависать или переполняться.
    let edge_ids = json!({
        "@graph": [
            {
                "@id": "nc:class/max",
                "@type": "owl:Class",
                "nc:id": u32::MAX,
                "nc:code": "MaxWall",
                "rdfs:label": "Предельная стена",
                "nc:root": "WALL",
                "nc:mutability": "FROZEN_ROOT"
            },
            {
                "@id": "nc:class/auto",
                "@type": "owl:Class",
                "nc:code": "AutoWall",
                "rdfs:label": "Автостена",
                "nc:root": "WALL",
                "nc:hasAttachedRules": true,
                "rdfs:subClassOf": ["nc:class/max"],
                "nc:primaryParent": "nc:class/max"
            }
        ]
    });
    let imported = import_owl_jsonld(&edge_ids).expect("u32::MAX + автогенерация обязаны работать");
    assert!(imported.class(ClassId(u32::MAX)).is_some());
    assert!(imported.class_by_code("AutoWall").is_some());
    assert!(TBoxValidator::validate(&imported).is_valid);
}

// ============================================================================
// 9. Регрессионные тесты Волны 2 (эквивалентность, diamond, OWL 2 / JSON-LD, DoS)
// ============================================================================

/// Проверяет, что при двух эквивалентных родителях (`A ≡ B`) избыточным помечается
/// ровно одно ребро (приоритет `is_primary`, затем минимальный `ClassId`), а не оба.
#[test]
fn redundant_parent_edges_with_equivalent_parents_keeps_canonical_edge() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let eq_a = support::add_semantic_class(
        &mut graph,
        "EqParA",
        "Эквив A",
        UpperRootKind::Wall,
        wall_id,
    );
    let eq_b = support::add_semantic_class(
        &mut graph,
        "EqParB",
        "Эквив B",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_equivalent_classes(eq_a, eq_b).unwrap();

    // Кейс 1: `eq_b` основной (`is_primary = true`), `eq_a` дополнительный -> избыточен только `(child_pri, eq_a)`.
    let child_pri = support::add_semantic_class(
        &mut graph,
        "ChildPriB",
        "Потомок с primary B",
        UpperRootKind::Wall,
        eq_b,
    );
    graph.add_parent_edge(child_pri, eq_a, false).unwrap();

    // Кейс 2: оба не-primary (`eq_a.0 < eq_b.0`) + отдельный primary-родитель -> избыточен только `(child_nonpri, eq_b)`.
    let facet = support::add_semantic_class(
        &mut graph,
        "IndepFacet",
        "Фасет",
        UpperRootKind::Wall,
        wall_id,
    );
    let child_nonpri = support::add_semantic_class(
        &mut graph,
        "ChildNonPri",
        "Потомок с двумя non-primary",
        UpperRootKind::Wall,
        facet,
    );
    graph.add_parent_edge(child_nonpri, eq_a, false).unwrap();
    graph.add_parent_edge(child_nonpri, eq_b, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    let closure = report.closure.as_ref().unwrap();
    let redundant = TBoxValidator::redundant_parent_edges(&graph, closure);

    assert!(report.is_valid);
    assert_eq!(redundant, vec![(child_pri, eq_a), (child_nonpri, eq_b)]);
    assert_eq!(report.stats.redundant_edges, 2);
}

/// Проверяет, что при асимметричном `equivalent_to` (`A.equivalent_to = [B]`) трасс `DisjointExplanation`
/// использует обратный индекс `incoming_equivalents`, не создавая фиктивного прямого ребра `[B, Wall]`,
/// а алиас потомка конфликта (`SubWD ≡ AliasSubWD`) не дублируется как второй корень конфликта.
#[test]
fn disjoint_explanation_handles_asymmetric_equiv_and_descendant_alias() {
    // Часть 1: односторонний `A.equivalent_to = [B]`, `A -> Wall`, `B -> Door`.
    let mut asym = OntologyGraph::with_upper_ontology();
    let wall_id = asym.root_class_id(UpperRootKind::Wall).unwrap();
    let door_id = asym.root_class_id(UpperRootKind::Door).unwrap();
    let cls_a =
        support::add_semantic_class(&mut asym, "AsymEqA", "Асим А", UpperRootKind::Wall, wall_id);
    let cls_b =
        support::add_semantic_class(&mut asym, "AsymEqB", "Асим Б", UpperRootKind::Door, door_id);
    let mut def_a = asym.class(cls_a).unwrap().clone();
    def_a.equivalent_to.push(cls_b);
    asym.add_class_unchecked(def_a);

    let asym_report = TBoxValidator::validate(&asym);
    let asym_expls = support::extract_disjoint_explanations(&asym_report.issues);
    let b_expl = asym_expls
        .iter()
        .find(|e| e.class_id == cls_b)
        .expect("для cls_b обязано быть объяснение конфликта");
    // Путь от `cls_b` к `wall_id` обязан идти через `cls_a` (`[cls_b, cls_a, wall_id]`), а не фиктивно `[cls_b, wall_id]`.
    assert_eq!(b_expl.path_to_a, vec![cls_b, cls_a, wall_id]);
    assert_eq!(b_expl.path_to_b, vec![cls_b, door_id]);

    // Часть 2: `WallDoor` -> `SubWD` ≡ `AliasSubWD` (у `AliasSubWD` прямой родитель только `Wall`).
    let mut alias_g = OntologyGraph::with_upper_ontology();
    let w = alias_g.root_class_id(UpperRootKind::Wall).unwrap();
    let d = alias_g.root_class_id(UpperRootKind::Door).unwrap();
    let wd =
        support::add_semantic_class(&mut alias_g, "WD_Root", "Корень WD", UpperRootKind::Wall, w);
    alias_g.add_parent_edge(wd, d, false).unwrap();
    let sub_wd =
        support::add_semantic_class(&mut alias_g, "SubWD", "Потомок WD", UpperRootKind::Wall, wd);
    let alias_sub = support::add_semantic_class(
        &mut alias_g,
        "AliasSubWD",
        "Алиас потомка",
        UpperRootKind::Wall,
        w,
    );
    alias_g.add_equivalent_classes(sub_wd, alias_sub).unwrap();

    let alias_report = TBoxValidator::validate(&alias_g);
    let alias_expls = support::extract_disjoint_explanations(&alias_report.issues);
    assert_eq!(alias_report.stats.unsatisfiable_classes, 1);
    assert_eq!(alias_expls.len(), 1);
    assert_eq!(alias_expls[0].class_id, wd);
}

/// Проверяет, что обычный цикл `A -> B -> A` при наличии посторонней пары `X ≡ Y`
/// не дублируется ложной ошибкой `EquivalenceInheritanceCycle`.
#[test]
fn plain_inheritance_cycle_not_duplicated_as_equivalence_cycle() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let eq_x = support::add_semantic_class(
        &mut graph,
        "UnrelEqX",
        "Несвязанный X",
        UpperRootKind::Wall,
        wall_id,
    );
    let eq_y = support::add_semantic_class(
        &mut graph,
        "UnrelEqY",
        "Несвязанный Y",
        UpperRootKind::Wall,
        wall_id,
    );
    graph.add_equivalent_classes(eq_x, eq_y).unwrap();

    let cyc_a = support::add_semantic_class(
        &mut graph,
        "PlainCycA",
        "Цикл A",
        UpperRootKind::Wall,
        wall_id,
    );
    let cyc_b = support::add_semantic_class(
        &mut graph,
        "PlainCycB",
        "Цикл B",
        UpperRootKind::Wall,
        cyc_a,
    );
    graph
        .add_parent_edge_unchecked(
            cyc_a,
            ParentEdge {
                parent: cyc_b,
                is_primary: false,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .iter()
            .any(|i| matches!(i.kind, TBoxIssueKind::InheritanceCycle(_)))
    );
    assert!(
        !report
            .issues
            .iter()
            .any(|i| matches!(i.kind, TBoxIssueKind::EquivalenceInheritanceCycle(_)))
    );
}

/// Проверяет обнаружение `DiamondPropertyConflict`, висячих ссылок (`role.parents`, `owner_class`,
/// `disjoint_with`), несовместимости типов `default_value`/`override_type_constraint` и новой модальности.
#[test]
fn pitfall_gate_detects_diamond_dangling_refs_type_mismatch_and_extra_modality() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let thickness = graph.standard_props().unwrap().thickness;

    // 1. Diamond-конфликт значений по умолчанию на двух несравнимых предках.
    let left_w = support::add_semantic_class(
        &mut graph,
        "DiamLeft",
        "Левая ветка",
        UpperRootKind::Wall,
        wall_id,
    );
    let right_w = support::add_semantic_class(
        &mut graph,
        "DiamRight",
        "Правая ветка",
        UpperRootKind::Wall,
        wall_id,
    );
    graph
        .bind_class_property(
            left_w,
            ClassPropertyBinding {
                prop_id: thickness,
                required: false,
                default_value: Some(PropertyValue::Rational(support::rat(120, 1000))),
                override_type_constraint: None,
            },
        )
        .unwrap();
    graph
        .bind_class_property(
            right_w,
            ClassPropertyBinding {
                prop_id: thickness,
                required: false,
                default_value: Some(PropertyValue::Rational(support::rat(250, 1000))),
                override_type_constraint: None,
            },
        )
        .unwrap();
    let diam_child =
        support::add_semantic_class(&mut graph, "DiamJoin", "Ромб", UpperRootKind::Wall, left_w);
    graph.add_parent_edge(diam_child, right_w, false).unwrap();

    // 2. Висячие ссылки: `owner_class`, `class.disjoint_with`, `role.parents`, `role.disjoint_with`.
    let ghost_cls = ClassId(900_001);
    let ghost_role = RoleId(900_002);
    let bad_owner_prop = PropId(900_003);
    graph.add_property_unchecked(normacore_core::PropertyDefinition {
        id: bad_owner_prop,
        code: "min_allowed_gap".to_owned(),
        label_ru: "Предельно допустимый зазор".to_owned(),
        value_type: PropertyType::ScalarEnum {
            allowed_values: vec!["A".to_owned(), "B".to_owned()],
        },
        measurement_method: None,
        jurisdiction_profile: JurisdictionProfile::Global,
        owner_class: Some(ghost_cls),
        is_derived: false,
        external_uris: Vec::new(),
        deprecated: false,
    });
    let mut bad_cls_def = graph.class(left_w).unwrap().clone();
    bad_cls_def.disjoint_with.push(ghost_cls);
    graph.add_class_unchecked(bad_cls_def);

    let bad_role_id = RoleId(900_004);
    let mut bad_role = support::raw_role(
        bad_role_id,
        "RoleWithDangling",
        "Роль с висячими ссылками",
        vec![ghost_role],
        OntologyScope::for_class(wall_id),
    );
    bad_role.disjoint_with.push(ghost_role);
    graph.add_role_unchecked(bad_role);

    // 3. Несовместимость `default_value` (Bool на Length, Enum вне allowed_values) и `override_type_constraint` (смена quantity).
    let type_mismatch_cls = support::add_semantic_class(
        &mut graph,
        "TypeMismatchCls",
        "Несовместимые типы",
        UpperRootKind::Wall,
        wall_id,
    );
    graph
        .bind_class_property(
            type_mismatch_cls,
            ClassPropertyBinding {
                prop_id: thickness,
                required: false,
                default_value: Some(PropertyValue::Bool(true)),
                override_type_constraint: Some(PropertyType::ScalarQuantity {
                    quantity: PhysicalQuantity::Time,
                    canonical_unit: UnitOfMeasure::Second,
                }),
            },
        )
        .unwrap();
    graph
        .bind_class_property(
            type_mismatch_cls,
            ClassPropertyBinding {
                prop_id: bad_owner_prop,
                required: false,
                default_value: Some(PropertyValue::Enum("Z_INVALID".to_owned())),
                override_type_constraint: None,
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    assert!(!report.is_valid);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::DiamondPropertyConflict {
                class_id: diam_child,
                prop_id: thickness,
            }))
    );
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownPropertyOwnerClass {
            prop_id: bad_owner_prop,
            missing_class: ghost_cls,
        }
    )));
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::ModalityInPropertyName(
                bad_owner_prop
            )))
    );
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownDisjointClassReference {
            class_id: left_w,
            missing_target: ghost_cls,
        }
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownRoleParentReference {
            role_id: bad_role_id,
            missing_parent: ghost_role,
        }
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownDisjointRoleReference {
            role_id: bad_role_id,
            missing_target: ghost_role,
        }
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::InvalidPropertyDefaultValue {
            class_id: type_mismatch_cls,
            prop_id: thickness,
        }
    )));
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::InvalidPropertyDefaultValue {
            class_id: type_mismatch_cls,
            prop_id: bad_owner_prop,
        }
    )));
}

/// Проверяет семантику W3C OWL 2 (`owl:unionOf`) для множественных `domain`/`range`,
/// строгую санитизацию `IRIREF` (`U+007F`, C1, сырой `%`, `#v1`, `"#"`, `"\x00"`),
/// а также `@type: @id` в `@context` `JSON-LD`.
#[test]
fn export_owl_union_of_strict_iriref_and_jsonld_typed_context() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let slab_id = graph.root_class_id(UpperRootKind::Slab).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();
    let window_id = graph.root_class_id(UpperRootKind::Window).unwrap();

    // Связь с 2 непересекающимися классами в домене и 2 в кодомене.
    let rel_id = graph
        .add_relation(
            "hosts_opening",
            "Содержит проём",
            OntologyScope::for_classes([wall_id, slab_id]),
            OntologyScope::for_classes([door_id, window_id]),
            Cardinality::new(0, None),
            None,
        )
        .unwrap();
    let mut rel_def = graph.relation(rel_id).unwrap().clone();
    rel_def
        .external_uris
        .push("https://example.org/100%20ok/100%/bad%ZZ/ctrl\x7f\u{0085}end".to_owned());
    graph.add_relation_unchecked(rel_def);

    let turtle = export_owl_turtle(&graph, "https://example.org/onto#v1");
    assert!(turtle.contains("@prefix nc: <https://example.org/onto#> ."));
    assert!(!turtle.contains("#v1#"));
    assert!(turtle.contains("rdfs:domain [ a owl:Class ; owl:unionOf ( nc:Wall nc:Slab ) ] ;"));
    assert!(turtle.contains("rdfs:range [ a owl:Class ; owl:unionOf ( nc:Door nc:Window ) ] ;"));
    assert!(turtle.contains(
        "skos:exactMatch <https://example.org/100%20ok/100%25/bad%25ZZ/ctrl%7F%C2%85end> ."
    ));

    // Невалидные `base_iri` обязаны откатываться к `DEFAULT_BASE_IRI`.
    for bad_iri in ["#", "\x00", "no-scheme", "123:bad"] {
        let t = export_owl_turtle(&graph, bad_iri);
        assert!(t.contains("@prefix nc: <https://normacore.org/ontology#> ."));
    }

    // Проверка `@type: @id` в `@context` JSON-LD.
    let jld = export_owl_jsonld(&graph, "https://example.org/onto#");
    let ctx = jld.get("@context").and_then(Value::as_object).unwrap();
    for term in [
        "rdfs:subClassOf",
        "owl:disjointWith",
        "owl:equivalentClass",
        "owl:inverseOf",
        "skos:exactMatch",
        "nc:primaryParent",
        "nc:ownerClass",
        "nc:edgeProperties",
    ] {
        assert_eq!(
            ctx.get(term),
            Some(&json!({ "@type": "@id" })),
            "терм {term}"
        );
    }
}

/// Проверяет 2-проходную регистрацию `nc:id` (смешанные явные/опущенные), защиту от
/// атаки `RoaringBitmap` бакетами (`TooManySparseIdBuckets`), фильтрацию `Deleted` корней
/// и усечение длинных строк в `ExportError`.
#[test]
fn import_owl_jsonld_mixed_ids_sparse_buckets_deleted_root_and_snippet_truncation() {
    // 1. Узел без `nc:id` стоит РАНЬШЕ узла с явным `"nc:id": 0` — не должно быть ложного `DuplicateId`.
    let mixed = json!({
        "@graph": [
            {
                "@id": "nc:class/auto_first",
                "@type": "owl:Class",
                "nc:code": "AutoFirst",
                "rdfs:label": "Первый авто",
                "nc:root": "WALL",
                "nc:hasAttachedRules": true,
                "rdfs:subClassOf": ["nc:class/explicit_zero"],
                "nc:primaryParent": "nc:class/explicit_zero"
            },
            {
                "@id": "nc:class/explicit_zero",
                "@type": "owl:Class",
                "nc:id": 0,
                "nc:code": "Wall",
                "rdfs:label": "Стена",
                "nc:root": "WALL",
                "nc:mutability": "FROZEN_ROOT"
            },
            {
                "@id": "nc:class/deleted_root",
                "@type": "owl:Class",
                "nc:id": 99,
                "nc:code": "Door",
                "rdfs:label": "Удалённый корень",
                "nc:root": "DOOR",
                "nc:mutability": "FROZEN_ROOT",
                "nc:lifecycle": "DELETED"
            }
        ]
    });
    let g = import_owl_jsonld(&mixed).expect("смешанный порядок nc:id обязан импортироваться");
    assert_eq!(g.class_by_code("Wall").unwrap().id, ClassId(0));
    assert_ne!(g.class_by_code("AutoFirst").unwrap().id, ClassId(0));
    assert_eq!(g.root_class_id(UpperRootKind::Wall), Some(ClassId(0)));
    assert_eq!(g.root_class_id(UpperRootKind::Door), None);

    // 2. Атака 65 различными 16-битными бакетами `i << 16` -> `TooManySparseIdBuckets`.
    let sparse_nodes: Vec<Value> = (0u32..65u32)
        .map(|i| {
            json!({
                "@id": format!("nc:class/sparse_{i}"),
                "@type": "owl:Class",
                "nc:id": i << 16,
                "nc:code": format!("Sparse_{i}"),
                "rdfs:label": "Разреженный",
                "nc:root": "WALL"
            })
        })
        .collect();
    assert!(matches!(
        import_owl_jsonld(&json!({ "@graph": sparse_nodes })),
        Err(ExportError::TooManySparseIdBuckets { kind: "class", .. })
    ));

    // 3. Усечение и санитизация `\n` в длинном `@id` внутри `ExportError`.
    let huge_id = format!("nc:bad\n{}", "x".repeat(200));
    let err = import_owl_jsonld(&json!({
        "@graph": [
            { "@id": huge_id, "@type": "owl:Class", "nc:code": "A", "rdfs:label": "A", "nc:root": "WALL" },
            { "@id": huge_id, "@type": "owl:Class", "nc:code": "B", "rdfs:label": "B", "nc:root": "WALL" }
        ]
    }))
    .unwrap_err();
    match err {
        ExportError::DuplicateId(msg) => {
            assert!(msg.len() <= 70, "сообщение должно быть усечено: {msg}");
            assert!(
                !msg.contains('\n'),
                "управляющие символы должны быть заменены"
            );
        }
        other => panic!("ожидался DuplicateId, получено: {other:?}"),
    }
}

// ============================================================================
// 10. Регрессионные тесты Волны 3 (O(K) > 16 родителей, Fail-Closed diamond,
//     unit-refinement, closed-record Struct, scope refs, JSON-LD вложенный @context)
// ============================================================================

/// Проверяет $O(K)$-ветку `collect_redundant_parents` (`parents.len() > 16`):
/// дубликат ребра, пара эквивалентных родителей и транзитивно-избыточный предок.
#[test]
fn redundant_parents_over_linear_threshold_16_handles_dups_equiv_and_transitive() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let mut facets = Vec::with_capacity(20);
    for i in 0..20usize {
        let parent = if i == 3 { facets[2] } else { wall_id };
        facets.push(support::add_semantic_class(
            &mut graph,
            &format!("FacetOver16_{i}"),
            &format!("Фасет {i}"),
            UpperRootKind::Wall,
            parent,
        ));
    }
    // Делаем `facets[0] ≡ facets[1]` (а `facets[2]` уже прямой предок `facets[3]`).
    graph.add_equivalent_classes(facets[0], facets[1]).unwrap();

    let big_child = support::add_semantic_class(
        &mut graph,
        "ChildWith22Parents",
        "Класс с 22 родителями",
        UpperRootKind::Wall,
        facets[1], // `facets[1]` — is_primary, поэтому `facets[0]` (меньший ID) обязан стать избыточным.
    );
    for &f in &facets {
        if f != facets[1] {
            graph.add_parent_edge(big_child, f, false).unwrap();
        }
    }
    // Добавляем дубликат `facets[4]` и избыточный корень `wall_id`.
    graph
        .add_parent_edge_unchecked(
            big_child,
            ParentEdge {
                parent: facets[4],
                is_primary: false,
            },
        )
        .unwrap();
    graph.add_parent_edge(big_child, wall_id, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    let closure = report.closure.as_ref().unwrap();
    let redundant = TBoxValidator::redundant_parent_edges(&graph, closure);
    let mut expected = vec![
        (big_child, wall_id),
        (big_child, facets[0]),
        (big_child, facets[2]),
    ];
    expected.sort_unstable();

    assert!(report.is_valid);
    assert_eq!(redundant, expected);
    assert_eq!(report.stats.redundant_edges, 3);
    assert!(
        report
            .issues
            .contains(&TBoxIssue::warning(TBoxIssueKind::DuplicateParentEdge {
                child: big_child,
                parent: facets[4],
            }))
    );
}

/// Проверяет Fail-Closed полноту `check_diamond_conflicts`:
/// 1) 4 100 разрешённых ромбов по `P1` НЕ маскируют реальный конфликт на 4 101-м классе или по `P2`;
/// 2) 2 одновременно конфликтующих свойства на одном классе и каскадный `SubChild` находятся без маскирования.
#[test]
fn diamond_conflicts_fail_closed_over_4100_resolved_and_multi_prop_cascade() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let p1 = graph.standard_props().unwrap().thickness;
    let p2 = graph.standard_props().unwrap().length;

    let mix_a =
        support::add_semantic_class(&mut graph, "MixA", "Миксин A", UpperRootKind::Wall, wall_id);
    let mix_b =
        support::add_semantic_class(&mut graph, "MixB", "Миксин B", UpperRootKind::Wall, wall_id);
    let mix_c =
        support::add_semantic_class(&mut graph, "MixC", "Миксин C", UpperRootKind::Wall, wall_id);
    let bind = |g: &mut OntologyGraph, cid: ClassId, prop_id: PropId, v: i128| {
        g.bind_class_property(
            cid,
            ClassPropertyBinding {
                prop_id,
                required: false,
                default_value: Some(PropertyValue::Rational(support::rat(v, 1000))),
                override_type_constraint: None,
            },
        )
        .unwrap();
    };
    bind(&mut graph, mix_a, p1, 100);
    bind(&mut graph, mix_a, p2, 1000);
    bind(&mut graph, mix_b, p1, 200);
    bind(&mut graph, mix_c, p2, 2000);

    // 4 100 классов законно переопределяют `p1` (свыше прежнего порога `4_096`).
    let base_id = graph.classes().iter().map(|c| c.id.0).max().unwrap_or(0) + 1;
    for i in 0..4_100u32 {
        let cid = ClassId(base_id + i);
        let mut def = support::raw_class(
            cid,
            &format!("ResolvedDiamond_{i}"),
            "Разрешённый ромб",
            UpperRootKind::Wall,
            vec![
                ParentEdge {
                    parent: mix_a,
                    is_primary: true,
                },
                ParentEdge {
                    parent: mix_b,
                    is_primary: false,
                },
            ],
            true,
        );
        def.own_properties.push(ClassPropertyBinding {
            prop_id: p1,
            required: false,
            default_value: Some(PropertyValue::Rational(support::rat(300, 1000))),
            override_type_constraint: None,
        });
        graph.add_class_unchecked(def);
    }

    // Каскад: `child` конфликтует по `p1`, а `sub_child(child, mix_c)` добавляет корневой конфликт по `p2`.
    let child = support::add_semantic_class(
        &mut graph,
        "CascadeChild",
        "Каскад 1",
        UpperRootKind::Wall,
        mix_a,
    );
    graph.add_parent_edge(child, mix_b, false).unwrap();
    let sub_child = support::add_semantic_class(
        &mut graph,
        "CascadeSub",
        "Каскад 2",
        UpperRootKind::Wall,
        child,
    );
    graph.add_parent_edge(sub_child, mix_c, false).unwrap();

    // Класс с 2 одновременно конфликтующими свойствами (`p1` и `p2`).
    let both_bad = support::add_semantic_class(
        &mut graph,
        "DualConflict",
        "Двойной ромб",
        UpperRootKind::Wall,
        mix_a,
    );
    graph.add_parent_edge(both_bad, mix_b, false).unwrap();
    graph.add_parent_edge(both_bad, mix_c, false).unwrap();

    let report = TBoxValidator::validate(&graph);
    assert!(!report.is_valid);
    let diamonds: Vec<(ClassId, PropId)> = report
        .issues
        .iter()
        .filter_map(|i| match i.kind {
            TBoxIssueKind::DiamondPropertyConflict { class_id, prop_id } => {
                Some((class_id, prop_id))
            }
            _ => None,
        })
        .collect();
    // `sub_child` НЕ дублирует унаследованный `p1`, но честно ловит свой корневой `p2`!
    assert_eq!(
        diamonds,
        vec![(child, p1), (sub_child, p2), (both_bad, p1), (both_bad, p2),]
    );
}

/// Проверяет строгую проверку `canonical_unit` в `is_type_refinement`, closed-record `Struct`,
/// висячие ссылки внутри `OntologyScope` и согласованные русские формы модальности.
#[test]
fn pitfall_gate_checks_unit_refinement_closed_struct_scope_refs_and_ru_modality() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let thickness = graph.standard_props().unwrap().thickness;

    let struct_prop = graph
        .add_property(
            "wall_profile",
            "Профиль стены",
            PropertyType::Struct {
                fields: vec![StructFieldDef {
                    name: "layers".to_owned(),
                    field_type: PropertyType::ScalarInt,
                    required: true,
                }],
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let bad_cls = support::add_semantic_class(
        &mut graph,
        "StrictTypingWall",
        "Стена строгой типизации",
        UpperRootKind::Wall,
        wall_id,
    );
    // 1. Попытка подмены `canonical_unit` (`Meter` -> `Millimeter`) при той же `PhysicalQuantity::Length`.
    graph
        .bind_class_property(
            bad_cls,
            ClassPropertyBinding {
                prop_id: thickness,
                required: false,
                default_value: Some(PropertyValue::Rational(support::rat(250, 1))),
                override_type_constraint: Some(PropertyType::ScalarQuantity {
                    quantity: PhysicalQuantity::Length,
                    canonical_unit: UnitOfMeasure::Millimeter,
                }),
            },
        )
        .unwrap();
    // 2. Лишний (неизвестный) ключ в `PropertyValue::Struct` должен отклоняться.
    let mut bad_struct = BTreeMap::new();
    bad_struct.insert("layers".to_owned(), PropertyValue::Int(2));
    bad_struct.insert("typo_extra".to_owned(), PropertyValue::Bool(true));
    graph
        .bind_class_property(
            bad_cls,
            ClassPropertyBinding {
                prop_id: struct_prop,
                required: false,
                default_value: Some(PropertyValue::Struct(bad_struct)),
                override_type_constraint: None,
            },
        )
        .unwrap();

    // 3. Висячие ссылки внутри `OntologyScope` связи и роли.
    let ghost_cls = ClassId(800_001);
    let ghost_role = RoleId(800_002);
    let rel_id = graph
        .add_relation(
            "rel_bad_scope_refs",
            "Связь с висячим scope",
            OntologyScope {
                include_classes: vec![wall_id],
                exclude_classes: vec![ghost_cls],
                include_subclasses: true,
                required_roles: Vec::new(),
                excluded_roles: vec![ghost_role],
            },
            OntologyScope::for_class(wall_id),
            Cardinality::new(0, None),
            None,
        )
        .unwrap();
    let role_id = graph
        .add_role(
            "RoleBadScopeRefs",
            "Роль с висячим scope",
            Vec::new(),
            OntologyScope {
                include_classes: vec![wall_id, ghost_cls],
                exclude_classes: Vec::new(),
                include_subclasses: true,
                required_roles: Vec::new(),
                excluded_roles: vec![ghost_role],
            },
        )
        .unwrap();

    // 4. Согласованные русские формы модальности (ж.р.).
    let modal_fem = graph
        .add_property(
            "corridor_param_1",
            "Требуемая минимальная ширина коридора",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let modal_norm_fem = graph
        .add_property(
            "corridor_param_2",
            "Нормативная максимальная длина тупика",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    assert!(!report.is_valid);
    for prop_id in [thickness, struct_prop] {
        assert!(report.issues.contains(&TBoxIssue::error(
            TBoxIssueKind::InvalidPropertyDefaultValue {
                class_id: bad_cls,
                prop_id,
            }
        )));
    }
    assert!(report.issues.contains(&TBoxIssue::error(
        TBoxIssueKind::UnknownRelationScopeClass {
            relation_id: rel_id,
            is_domain: true,
            missing_class: ghost_cls,
        }
    )));
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnknownRelationScopeRole {
                relation_id: rel_id,
                is_domain: true,
                missing_role: ghost_role,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnknownRoleScopeClass {
                role_id,
                missing_class: ghost_cls,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::UnknownRoleScopeRole {
                role_id,
                missing_role: ghost_role,
            }))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::ModalityInPropertyName(
                modal_fem
            )))
    );
    assert!(
        report
            .issues
            .contains(&TBoxIssue::error(TBoxIssueKind::ModalityInPropertyName(
                modal_norm_fem
            )))
    );
}

/// Проверяет вложенные определения `@context` JSON-LD (`property`, `includeClasses` и др.),
/// санитизацию `ExportError::InvalidNode.message` и экранирование C1-управляющих в `Turtle`.
#[test]
fn export_nested_jsonld_context_invalid_node_sanitization_and_c1_turtle_escape() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let _c1_cls = support::add_semantic_class(
        &mut graph,
        "C1ControlWall",
        "Метка\u{009B}31mCSI",
        UpperRootKind::Wall,
        wall_id,
    );

    let turtle = export_owl_turtle(&graph, "https://normacore.org/onto#");
    assert!(turtle.contains(r#"rdfs:label "Метка\u009B31mCSI"@ru ;"#));

    let jld = export_owl_jsonld(&graph, "https://normacore.org/onto#");
    let ctx = jld.get("@context").and_then(Value::as_object).unwrap();
    assert_eq!(ctx.get("@version"), Some(&json!(1.1)));
    for (k, iri) in [
        ("property", "nc:property"),
        ("includeClasses", "nc:includeClasses"),
        ("excludeClasses", "nc:excludeClasses"),
        ("requiredRoles", "nc:requiredRoles"),
        ("excludedRoles", "nc:excludedRoles"),
    ] {
        assert_eq!(ctx.get(k), Some(&json!({ "@id": iri, "@type": "@id" })));
    }
    for (k, iri) in [
        ("defaultValue", "nc:defaultValue"),
        ("overrideTypeConstraint", "nc:overrideTypeConstraint"),
        ("nc:valueType", "nc:valueType"),
        ("nc:cardinality", "nc:cardinality"),
    ] {
        assert_eq!(ctx.get(k), Some(&json!({ "@id": iri, "@type": "@json" })));
    }
    assert_eq!(ctx.get("required"), Some(&json!("nc:required")));
    assert_eq!(
        ctx.get("includeSubclasses"),
        Some(&json!("nc:includeSubclasses"))
    );

    // Мегабайтный `@type` с `\n` и ANSI ESC обязан быть усечён и очищен в `InvalidNode.message`.
    let evil_type = format!("owl:Bad\n\x1b[31m{}", "A".repeat(1000));
    let err = import_owl_jsonld(&json!({
        "@graph": [
            { "@id": "nc:x", "@type": evil_type, "nc:code": "X", "rdfs:label": "X" }
        ]
    }))
    .unwrap_err();
    match err {
        ExportError::InvalidNode { index: 0, message } => {
            assert!(
                message.len() <= 260,
                "сообщение должно быть усечено: len={}",
                message.len()
            );
            assert!(!message.contains('\n') && !message.contains('\x1b'));
        }
        other => panic!("ожидался InvalidNode, получено: {other:?}"),
    }
}

/// Стресс-регрессия против 3 алгоритмических `CPU` `DoS` векторов:
/// 1) `Root(p=2) -> M_0..M_499(p=1) -> Hub -> J_0..J_4999(Hub, M_0)` (валидный граф без ромбов);
/// 2) `Array<ScalarEnum(20_000)>` с 5 000 элементами в `default_value` (`TypeCache`);
/// 3) Цепь из 3 000 ролей + 3 000 ролей с `required_roles` (`role_disjoint_forbidden`).
#[test]
fn anti_dos_diamond_hub_large_enum_array_and_deep_role_chain_stay_linear() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let thickness = graph.standard_props().unwrap().thickness;
    let base_cls = graph.classes().iter().map(|c| c.id.0).max().unwrap_or(0) + 1;

    // 1. Валидный хаб-граф без конфликтов: `Root(2) -> M_0..M_499(1) -> Hub -> J_0..J_4999(Hub, M_0)`.
    let root_id = ClassId(base_cls);
    let mut root_def = support::raw_class(
        root_id,
        "DosRoot",
        "Корень",
        UpperRootKind::Wall,
        vec![ParentEdge {
            parent: wall_id,
            is_primary: true,
        }],
        true,
    );
    root_def.own_properties.push(ClassPropertyBinding {
        prop_id: thickness,
        required: false,
        default_value: Some(PropertyValue::Rational(support::rat(200, 1000))),
        override_type_constraint: None,
    });
    graph.add_class_unchecked(root_def);

    let mut mids = Vec::with_capacity(500);
    for i in 0..500u32 {
        let cid = ClassId(base_cls + 1 + i);
        let mut def = support::raw_class(
            cid,
            &format!("DosMid_{i}"),
            "Средний",
            UpperRootKind::Wall,
            vec![ParentEdge {
                parent: root_id,
                is_primary: true,
            }],
            true,
        );
        def.own_properties.push(ClassPropertyBinding {
            prop_id: thickness,
            required: false,
            default_value: Some(PropertyValue::Rational(support::rat(100, 1000))),
            override_type_constraint: None,
        });
        graph.add_class_unchecked(def);
        mids.push(cid);
    }
    let hub_id = ClassId(base_cls + 501);
    let hub_parents: Vec<ParentEdge> = mids[1..]
        .iter()
        .enumerate()
        .map(|(idx, &p)| ParentEdge {
            parent: p,
            is_primary: idx == 0,
        })
        .collect();
    graph.add_class_unchecked(support::raw_class(
        hub_id,
        "DosHub",
        "Хаб",
        UpperRootKind::Wall,
        hub_parents,
        true,
    ));
    for i in 0..5_000u32 {
        let cid = ClassId(base_cls + 502 + i);
        graph.add_class_unchecked(support::raw_class(
            cid,
            &format!("DosJoin_{i}"),
            "Точка слияния",
            UpperRootKind::Wall,
            vec![
                ParentEdge {
                    parent: hub_id,
                    is_primary: true,
                },
                ParentEdge {
                    parent: mids[0],
                    is_primary: false,
                },
            ],
            true,
        ));
    }

    // 2. Большой `Array<ScalarEnum(20_000)>` с 5 000 значениями `Enum("v_19999")`.
    let allowed: Vec<String> = (0..20_000usize).map(|i| format!("v_{i}")).collect();
    let big_enum_prop = graph
        .add_property(
            "big_enum_list",
            "Большой список перечислений",
            PropertyType::Array {
                item_type: Box::new(PropertyType::ScalarEnum {
                    allowed_values: allowed,
                }),
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    let enum_vals: Vec<PropertyValue> = (0..5_000usize)
        .map(|_| PropertyValue::Enum("v_19999".to_owned()))
        .collect();
    graph
        .bind_class_property(
            hub_id,
            ClassPropertyBinding {
                prop_id: big_enum_prop,
                required: false,
                default_value: Some(PropertyValue::Array(enum_vals)),
                override_type_constraint: None,
            },
        )
        .unwrap();

    // 3. Цепь из 3 000 ролей + 3 000 ролей с `required_roles = [last_role]`.
    let base_role = graph.roles().iter().map(|r| r.id.0).max().unwrap_or(0) + 1;
    let wall_scope = OntologyScope::for_class(wall_id);
    for i in 0..3_000u32 {
        let rid = RoleId(base_role + i);
        let parents = if i == 0 {
            Vec::new()
        } else {
            vec![RoleId(base_role + i - 1)]
        };
        graph.add_role_unchecked(support::raw_role(
            rid,
            &format!("ChainRole_{i}"),
            "Цепочка ролей",
            parents,
            wall_scope.clone(),
        ));
    }
    let deep_role = RoleId(base_role + 2_999);
    let deep_scope = OntologyScope {
        include_classes: vec![wall_id],
        exclude_classes: Vec::new(),
        include_subclasses: true,
        required_roles: vec![deep_role],
        excluded_roles: Vec::new(),
    };
    for i in 0..3_000u32 {
        let rid = RoleId(base_role + 3_000 + i);
        graph.add_role_unchecked(support::raw_role(
            rid,
            &format!("CheckRole_{i}"),
            "Проверяемая роль",
            Vec::new(),
            deep_scope.clone(),
        ));
    }

    let started = Instant::now();
    let report = TBoxValidator::validate(&graph);
    let elapsed = started.elapsed();

    assert!(report.is_valid);
    assert_eq!(report.stats.error_count, 0);
    assert!(
        elapsed.as_secs() < 5,
        "анти-DoS сценарий должен выполняться линейно, а занял {elapsed:?}"
    );
}

/// Проверяет Fail-Closed отклонение дублирующихся имён полей в `PropertyType::Struct`
/// (как в базовом типе, так и в сужении `override_type_constraint`) и отсутствие
/// `"null"^^rdf:JSON` полей (`skip_serializing_if`) при экспорте `JSON-LD 1.1`.
#[test]
fn struct_duplicate_fields_rejected_fail_closed_and_jsonld_skips_none_json_fields() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    // 1. Базовый тип `Struct` с дублирующимся именем поля `x` (второй дубль `required: true`).
    let dup_base_prop = graph
        .add_property(
            "dup_base_struct",
            "Структура с дублем поля",
            PropertyType::Struct {
                fields: vec![
                    StructFieldDef {
                        name: "x".to_owned(),
                        field_type: PropertyType::ScalarInt,
                        required: false,
                    },
                    StructFieldDef {
                        name: "x".to_owned(),
                        field_type: PropertyType::ScalarInt,
                        required: true,
                    },
                ],
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();
    // 2. Чистый базовый `Struct`, но `override_type_constraint` содержит дубль поля `x`.
    let clean_base_prop = graph
        .add_property(
            "clean_base_struct",
            "Чистая структура",
            PropertyType::Struct {
                fields: vec![StructFieldDef {
                    name: "x".to_owned(),
                    field_type: PropertyType::ScalarInt,
                    required: true,
                }],
            },
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .unwrap();

    let cls = support::add_semantic_class(
        &mut graph,
        "DupStructWall",
        "Стена с дублями Struct",
        UpperRootKind::Wall,
        wall_id,
    );
    graph
        .bind_class_property(
            cls,
            ClassPropertyBinding {
                prop_id: dup_base_prop,
                required: false,
                default_value: Some(PropertyValue::Struct(BTreeMap::new())),
                override_type_constraint: None,
            },
        )
        .unwrap();
    graph
        .bind_class_property(
            cls,
            ClassPropertyBinding {
                prop_id: clean_base_prop,
                required: false,
                default_value: None,
                override_type_constraint: Some(PropertyType::Struct {
                    fields: vec![
                        StructFieldDef {
                            name: "x".to_owned(),
                            field_type: PropertyType::ScalarInt,
                            required: true,
                        },
                        StructFieldDef {
                            name: "x".to_owned(),
                            field_type: PropertyType::ScalarString,
                            required: false,
                        },
                    ],
                }),
            },
        )
        .unwrap();

    let report = TBoxValidator::validate(&graph);
    assert!(!report.is_valid);
    for prop_id in [dup_base_prop, clean_base_prop] {
        assert!(report.issues.contains(&TBoxIssue::error(
            TBoxIssueKind::InvalidPropertyDefaultValue {
                class_id: cls,
                prop_id,
            }
        )));
    }

    // 3. В экспортированном `JSON-LD` опциональные `@json`-поля при `None` опускаются (нет `null`).
    let jld = export_owl_jsonld(&graph, "https://normacore.org/onto#");
    let nodes = jld.get("@graph").and_then(Value::as_array).unwrap();
    let prop_node = nodes
        .iter()
        .find(|n| n.get("nc:code") == Some(&json!("clean_base_struct")))
        .unwrap();
    assert!(prop_node.get("nc:measurementMethod").is_none());
    let cls_node = nodes
        .iter()
        .find(|n| n.get("nc:code") == Some(&json!("DupStructWall")))
        .unwrap();
    let own = cls_node
        .get("nc:ownProperties")
        .and_then(Value::as_array)
        .unwrap();
    for b in own {
        if let Some(v) = b.get("defaultValue") {
            assert!(!v.is_null());
        }
        if let Some(v) = b.get("overrideTypeConstraint") {
            assert!(!v.is_null());
        }
    }
}
