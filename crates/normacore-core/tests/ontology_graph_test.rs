//! Комплексные unit- и `proptest`-тесты графа онтологии `OntologyGraph`, замыкания
//! `OntologyClosure`, контекста `ProjectContextData`/`SiteContextData` и двухслойной библиотеки
//! аксиом `AxiomLibrary` (`C_hard` и `C_plausible`).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use proptest::prelude::*;
use roaring::RoaringBitmap;
use schemars::schema_for;
use serde_json::Value;

use normacore_core::axioms::{
    AxiomCmpOp, AxiomEvalStatus, AxiomExpr, AxiomLayer, AxiomLibrary, InstanceSnapshot,
    OntologyAxiom, RationalBound,
};
use normacore_core::{
    Cardinality, ClassDefinition, ClassId, ClassLifecycle, ClassMutability, ClassPropertyBinding,
    ClimateParameterClass, ExactRational, FireResistanceRating, Jurisdiction, JurisdictionProfile,
    LifecycleScope, MaterialLayer, MeasurementMethod, NeighborBuildingInfo, NormDate,
    OntologyClosure, OntologyError, OntologyGraph, OntologyScope, ParentEdge, PhysicalQuantity,
    ProjectContextData, PropId, PropertyDefinition, PropertyType, PropertyValue,
    RelationDefinition, RelationId, RoleDefinition, RoleId, RootCategory, SiteContextData,
    StandardProps, StructFieldDef, SubstantiationKind, SubstantiationRef, UnitOfMeasure,
    UpperRoleKind, UpperRootKind,
};

/// Вспомогательные конструкторы и детерминированный генератор DAG для тестов.
#[cfg(test)]
mod support {
    use super::*;

    /// Создаёт валидное `ExactRational` из числителя и знаменателя.
    pub fn rat(num: i128, den: i128) -> ExactRational {
        ExactRational::new(num, den).expect("тестовый знаменатель обязан быть ненулевым")
    }

    /// Создаёт простейший снимок экземпляра `InstanceSnapshot` с заданным классом, ролями и свойствами.
    pub fn snapshot(
        class_id: ClassId,
        roles: Vec<RoleId>,
        props: impl IntoIterator<Item = (PropId, PropertyValue)>,
    ) -> InstanceSnapshot {
        InstanceSnapshot {
            class_id,
            roles,
            properties: props.into_iter().collect(),
        }
    }

    /// Простой детерминированный PRNG (`xorshift64*`) для генерации случайных DAG в `proptest`.
    pub struct SplitRng(u64);

    impl SplitRng {
        /// Инициализирует генератор ненулевым состоянием.
        pub const fn new(seed: u64) -> Self {
            Self(if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            })
        }

        /// Возвращает следующее псевдослучайное `u64`.
        pub fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// Возвращает число в диапазоне `0..upper` (при `upper > 0`).
        pub fn next_usize(&mut self, upper: usize) -> usize {
            let upper_u64 = u64::try_from(upper).expect("upper помещается в u64");
            usize::try_from(self.next_u64() % upper_u64).expect("остаток помещается в usize")
        }
    }

    /// Строит пустой расширяемый `ClassDefinition` с указанным `ClassId` и списком родителей.
    pub fn raw_class(id: ClassId, code: String, parents: Vec<ParentEdge>) -> ClassDefinition {
        ClassDefinition {
            id,
            code: code.clone(),
            label_ru: code,
            root: UpperRootKind::PhysicalEntity,
            parents,
            own_properties: Vec::new(),
            disjoint_with: Vec::new(),
            equivalent_to: Vec::new(),
            external_uris: Vec::new(),
            mutability: ClassMutability::Extensible,
            lifecycle: ClassLifecycle::Active,
            is_abstract: false,
            has_attached_rules: false,
        }
    }

    /// Строит случайный ациклический граф с `n` вершинами, разреженными перестановочными `ClassId`
    /// и эталонной матрицей достижимости `reach[u][v]` (`u` является подклассом `v`).
    pub fn build_random_dag(
        n: usize,
        edge_permille: u32,
        seed: u64,
    ) -> (OntologyGraph, Vec<ClassId>, Vec<Vec<bool>>) {
        let mut rng = SplitRng::new(seed);
        let mut slots: Vec<u32> = (0..n)
            .map(|i| u32::try_from(i).expect("n помещается в u32"))
            .collect();
        // Перемешивание Фишера — Йетса, чтобы порядок ID не совпадал с топологическим порядком.
        for i in (1..n).rev() {
            let j = rng.next_usize(i + 1);
            slots.swap(i, j);
        }
        let ids: Vec<ClassId> = slots.into_iter().map(|s| ClassId(100 + s * 7)).collect();

        let mut graph = OntologyGraph::empty();
        let mut reach = vec![vec![false; n]; n];
        for u in 0..n {
            reach[u][u] = true;
            let mut parents = Vec::new();
            for p in 0..u {
                if u32::try_from(rng.next_u64() % 1_000).expect("остаток < 1000") < edge_permille
                {
                    let is_primary = parents.is_empty();
                    parents.push(ParentEdge {
                        parent: ids[p],
                        is_primary,
                    });
                    let (before_u, from_u) = reach.split_at_mut(u);
                    for (dst, &src) in from_u[0].iter_mut().zip(before_u[p].iter()).take(p + 1) {
                        if src {
                            *dst = true;
                        }
                    }
                }
            }
            graph.add_class_unchecked(raw_class(ids[u], format!("dag_cls_{u}"), parents));
        }
        (graph, ids, reach)
    }

    /// Проверяет, что JSON Schema для типа `T` сериализуется в объект с ожидаемыми полями.
    pub fn assert_schema_has_properties<T: schemars::JsonSchema>(expected_fields: &[&str]) {
        let schema = schema_for!(T);
        let val = serde_json::to_value(&schema).expect("сериализация схемы не должна падать");
        let props = val
            .get("properties")
            .and_then(Value::as_object)
            .expect("схема структуры обязана содержать объект properties");
        for &field in expected_fields {
            assert!(
                props.contains_key(field),
                "в JSON Schema отсутствует обязательное поле `{field}`"
            );
        }
    }
}

use support::{SplitRng, assert_schema_has_properties, build_random_dag, rat, raw_class, snapshot};

// =================================================================================================
// 1. Upper Ontology: 42 корня, 10 ролей, 11 StandardProps, DisjointWith, FrozenRoot
// =================================================================================================

/// Проверяет наличие всех 42 замороженных корней Upper Ontology, их метаданных и иерархии.
#[test]
fn upper_ontology_has_all_42_roots_with_valid_metadata() {
    let all_roots = UpperRootKind::all();
    assert_eq!(all_roots.len(), 42);

    let graph = OntologyGraph::with_upper_ontology();
    assert_eq!(graph.classes().len(), 42);

    let mut seen_codes = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut categories = HashSet::new();

    for &root in all_roots {
        assert!(
            seen_codes.insert(root.code()),
            "дублирующийся код корня {}",
            root.code()
        );
        assert_ne!(root.label_ru().len(), 0);
        categories.insert(root.category());

        let id = graph
            .root_class_id(root)
            .expect("каждый корень обязан иметь ClassId в графе");
        assert!(seen_ids.insert(id));

        let cls = graph.class(id).expect("класс корня обязан существовать");
        assert_eq!(cls.code, root.code());
        assert_eq!(cls.label_ru, root.label_ru());
        assert_eq!(cls.root, root);
        assert_eq!(cls.mutability, ClassMutability::FrozenRoot);
        assert_eq!(cls.lifecycle, ClassLifecycle::Active);
        assert!(cls.is_frozen());
        assert!(!cls.is_deleted());
        assert_eq!(cls.is_abstract, root.is_abstract());

        let expected_parent = root.parent().map(|p| {
            graph
                .root_class_id(p)
                .expect("родитель корня обязан быть в графе")
        });
        assert_eq!(cls.primary_parent(), expected_parent);
    }

    assert!(categories.contains(&RootCategory::Context));
    assert!(categories.contains(&RootCategory::Artifact));
    assert!(categories.contains(&RootCategory::PhysicalMacro));
    assert!(categories.contains(&RootCategory::PhysicalElement));
    assert!(categories.contains(&RootCategory::Material));
}

/// Проверяет все 10 замороженных нормативных ролей и несовместимость `External` / `Internal`.
#[test]
fn upper_ontology_has_all_10_roles_and_disjoint_external_internal() {
    let all_roles = UpperRoleKind::all();
    assert_eq!(all_roles.len(), 10);

    let graph = OntologyGraph::with_upper_ontology();
    assert_eq!(graph.roles().len(), 10);

    let mut seen_codes = HashSet::new();
    for &role_kind in all_roles {
        assert!(seen_codes.insert(role_kind.code()));
        assert_ne!(role_kind.label_ru().len(), 0);
        let id = graph
            .root_role_id(role_kind)
            .expect("роль обязана быть зарегистрирована");
        let def = graph
            .role(id)
            .expect("определение роли обязано существовать");
        assert_eq!(def.code, role_kind.code());
        assert!(def.is_frozen());
        assert!(!def.is_deleted());
        assert_ne!(def.applicable_to.include_classes.len(), 0);
    }

    let closure = graph.build_closure().expect("Upper Ontology ациклична");
    let ext = graph.root_role_id(UpperRoleKind::External).unwrap();
    let int = graph.root_role_id(UpperRoleKind::Internal).unwrap();
    let lb = graph.root_role_id(UpperRoleKind::LoadBearing).unwrap();
    assert!(closure.are_roles_disjoint(ext, int));
    assert!(closure.are_roles_disjoint(int, ext));
    assert!(!closure.are_roles_disjoint(ext, lb));
    assert_eq!(UpperRoleKind::default_disjoint_pairs().len(), 1);
}

/// Проверяет все 11 стандартных свойств `StandardProps`, валидность единиц СИ и `MeasurementMethod`.
#[test]
fn upper_ontology_standard_props_all_11_valid_units_and_methods() {
    let graph = OntologyGraph::with_upper_ontology();
    let sp = graph
        .standard_props()
        .expect("Upper Ontology обязана инициализировать StandardProps");
    assert_eq!(graph.properties().len(), 11);

    let all_prop_ids = [
        sp.area,
        sp.net_area,
        sp.gross_area,
        sp.ceiling_height,
        sp.clear_width,
        sp.opening_width,
        sp.thickness,
        sp.floor_index,
        sp.fire_height,
        sp.length,
        sp.slope,
    ];
    let unique: HashSet<PropId> = all_prop_ids.into_iter().collect();
    assert_eq!(unique.len(), 11);

    for pid in all_prop_ids {
        let def = graph
            .property(pid)
            .expect("стандартное свойство обязано быть в графе");
        assert!(
            def.value_type.has_valid_units(),
            "у свойства {} несовместимые единицы СИ",
            def.code
        );
        assert_eq!(def.jurisdiction_profile, JurisdictionProfile::Global);
        assert!(!def.deprecated);
    }

    assert_eq!(
        graph.property(sp.clear_width).unwrap().measurement_method,
        Some(MeasurementMethod::ClearOpeningWidth)
    );
    assert_eq!(
        graph.property(sp.opening_width).unwrap().measurement_method,
        Some(MeasurementMethod::StructuralOpeningWidth)
    );
    assert_eq!(
        graph.property(sp.net_area).unwrap().measurement_method,
        Some(MeasurementMethod::NetInternalArea)
    );
    assert_eq!(
        graph.property(sp.area).unwrap().measurement_method,
        Some(MeasurementMethod::TotalArea)
    );
    assert_eq!(
        graph.property(sp.fire_height).unwrap().measurement_method,
        Some(MeasurementMethod::FireHeightBySn20205)
    );
    assert_eq!(
        graph.property(sp.floor_index).unwrap().measurement_method,
        None
    );

    // Проверка `PropertyType::has_valid_units` на валидных и невалидных составных типах.
    let valid_dimless = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Dimensionless,
        canonical_unit: UnitOfMeasure::Percent,
    };
    assert!(valid_dimless.has_valid_units());

    let bad_scalar = PropertyType::ScalarQuantity {
        quantity: PhysicalQuantity::Length,
        canonical_unit: UnitOfMeasure::Second,
    };
    assert!(!bad_scalar.has_valid_units());

    let bad_nested = PropertyType::Struct {
        fields: vec![StructFieldDef {
            name: "bad_arr".to_owned(),
            field_type: PropertyType::Array {
                item_type: Box::new(PropertyType::Range {
                    quantity: PhysicalQuantity::Area,
                    canonical_unit: UnitOfMeasure::Meter,
                }),
            },
            required: true,
        }],
    };
    assert!(!bad_nested.has_valid_units());
}

/// Проверяет встроенные пары `DisjointWith` и их наследование подклассами в `OntologyClosure`.
#[test]
fn upper_ontology_default_disjoint_pairs_enforced_in_closure() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let stairwell = graph.root_class_id(UpperRootKind::Stairwell).unwrap();

    let fire_wall = graph
        .add_class(
            "FireWall",
            "Противопожарная стена",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .unwrap();
    let fire_door = graph
        .add_class(
            "FireDoor",
            "Противопожарная дверь",
            UpperRootKind::Door,
            Some(door),
            false,
        )
        .unwrap();

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    assert_eq!(
        closure.disjoint_class_pairs().len(),
        UpperRootKind::default_disjoint_pairs().len()
    );

    for &(lr, rr) in UpperRootKind::default_disjoint_pairs() {
        let li = graph.root_class_id(lr).unwrap();
        let ri = graph.root_class_id(rr).unwrap();
        assert!(closure.are_classes_disjoint(li, ri));
        assert!(closure.are_classes_disjoint(ri, li));
    }

    // Подклассы непересекающихся корней наследуют непересекаемость.
    assert!(closure.are_classes_disjoint(fire_wall, fire_door));
    assert!(closure.are_classes_disjoint(fire_door, wall));
    // Прямой потомок и родитель совместимы.
    assert!(!closure.are_classes_disjoint(space, stairwell));
    assert!(!closure.are_classes_disjoint(wall, fire_wall));
}

/// Проверяет запрет мягкого удаления и перепривязки родителей для всех 42 `FrozenRoot`.
#[test]
fn upper_ontology_frozen_root_cannot_be_deleted_or_reparented() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let zone = graph.root_class_id(UpperRootKind::Zone).unwrap();

    for &root in UpperRootKind::all() {
        let id = graph.root_class_id(root).unwrap();
        assert_eq!(
            graph.soft_delete_class(id),
            Err(OntologyError::FrozenRootMutation(id))
        );
    }

    assert_eq!(
        graph.add_parent_edge(space, zone, false),
        Err(OntologyError::FrozenRootMutation(space))
    );
    assert_eq!(
        graph.soft_delete_class(ClassId(999_999)),
        Err(OntologyError::UnknownClass(ClassId(999_999)))
    );
}

/// Проверяет отклонение дубликатов кодов, неизвестных ссылок и второго `is_primary`-родителя.
#[test]
fn ontology_graph_duplicate_codes_and_unknown_references_rejected() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let slab = graph.root_class_id(UpperRootKind::Slab).unwrap();

    assert_eq!(
        graph.add_class(
            "Wall",
            "Дубль стены",
            UpperRootKind::Wall,
            Some(wall),
            false
        ),
        Err(OntologyError::DuplicateClassCode("Wall".to_owned()))
    );
    assert_eq!(
        graph.add_class(
            "Bad",
            "Битый родитель",
            UpperRootKind::Wall,
            Some(ClassId(777)),
            false
        ),
        Err(OntologyError::UnknownClass(ClassId(777)))
    );
    assert_eq!(
        graph.add_role(
            "External",
            "Дубль роли",
            Vec::new(),
            OntologyScope::for_class(wall)
        ),
        Err(OntologyError::DuplicateRoleCode("External".to_owned()))
    );
    assert_eq!(
        graph.add_role(
            "BadRole",
            "Битый родитель",
            vec![RoleId(777)],
            OntologyScope::for_class(wall)
        ),
        Err(OntologyError::UnknownRole(RoleId(777)))
    );
    assert_eq!(
        graph.add_property(
            "area",
            "Дубль площади",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(wall),
        ),
        Err(OntologyError::DuplicatePropertyCode("area".to_owned()))
    );
    assert_eq!(
        graph.add_property(
            "custom_prop",
            "Битый владелец",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(ClassId(777)),
        ),
        Err(OntologyError::UnknownClass(ClassId(777)))
    );

    let custom = graph
        .add_class(
            "CustomPanel",
            "Панель",
            UpperRootKind::Wall,
            Some(wall),
            false,
        )
        .unwrap();
    assert_eq!(
        graph.add_parent_edge(custom, slab, true),
        Err(OntologyError::MultiplePrimaryParents(custom))
    );
    // Не-primary ребро добавляется без ошибки, а повторное добавление идемпотентно.
    assert_eq!(graph.add_parent_edge(custom, slab, false), Ok(()));
    assert_eq!(graph.add_parent_edge(custom, slab, false), Ok(()));
    assert_eq!(graph.class(custom).unwrap().parents.len(), 2);
}

/// Проверяет регистрацию связей `RelationDefinition`, `Cardinality::is_valid` и дубликаты кодов.
#[test]
fn ontology_graph_relations_cardinality_and_lookup() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();

    assert!(Cardinality::new(0, None).is_valid());
    assert!(Cardinality::new(1, Some(1)).is_valid());
    assert!(Cardinality::new(1, Some(4)).is_valid());
    assert!(!Cardinality::new(5, Some(2)).is_valid());

    assert_eq!(
        graph.add_relation(
            "broken",
            "Битая обратная связь",
            OntologyScope::for_class(space),
            OntologyScope::for_class(wall),
            Cardinality::new(0, None),
            Some(RelationId(99)),
        ),
        Err(OntologyError::UnknownRelation(RelationId(99)))
    );

    let rel_id = graph
        .add_relation(
            "bounded_by",
            "Ограничено конструкцией",
            OntologyScope::for_class(space),
            OntologyScope::for_class(wall),
            Cardinality::new(1, None),
            None,
        )
        .unwrap();
    let inv_id = graph
        .add_relation(
            "bounds",
            "Ограничивает помещение",
            OntologyScope::for_class(wall),
            OntologyScope::for_class(space),
            Cardinality::new(0, Some(2)),
            Some(rel_id),
        )
        .unwrap();

    assert_eq!(graph.relations().len(), 2);
    assert_eq!(graph.relation(inv_id).unwrap().inverse, Some(rel_id));
    assert_eq!(
        graph.add_relation(
            "bounded_by",
            "Дубль",
            OntologyScope::for_class(space),
            OntologyScope::for_class(wall),
            Cardinality::new(0, None),
            None,
        ),
        Err(OntologyError::DuplicateRelationCode(
            "bounded_by".to_owned()
        ))
    );
}

/// Проверяет пустой `OntologyGraph::empty()` и построение пустого замыкания.
#[test]
fn ontology_graph_empty_has_no_roots_or_standard_props() {
    let graph = OntologyGraph::empty();
    assert_eq!(graph.classes(), []);
    assert_eq!(graph.roles(), []);
    assert_eq!(graph.properties(), []);
    assert_eq!(graph.relations(), []);
    assert_eq!(graph.standard_props(), None);
    assert_eq!(graph.root_class_id(UpperRootKind::Space), None);
    assert_eq!(graph.root_role_id(UpperRoleKind::External), None);

    let closure = graph.build_closure().expect("пустой граф ацикличен");
    assert_eq!(closure.active_class_ids(), []);
    assert_eq!(closure.active_role_ids(), []);
    assert_eq!(closure.disjoint_class_pairs(), []);
    assert_eq!(closure.disjoint_role_pairs(), []);
}

/// Проверяет поиск по коду (`class_by_code`, `role_by_code`, `property_by_code`) и `upsert` со сменой кода.
#[test]
fn ontology_graph_code_lookup_and_unchecked_upsert_reindexes_code() {
    let mut graph = OntologyGraph::with_upper_ontology();
    assert_eq!(
        graph.class_by_code("Space").map(|c| c.id),
        graph.root_class_id(UpperRootKind::Space)
    );
    assert_eq!(
        graph.role_by_code("EscapeRoute").map(|r| r.id),
        graph.root_role_id(UpperRoleKind::EscapeRoute)
    );
    assert_eq!(
        graph.property_by_code("clear_width").map(|p| p.id),
        Some(graph.standard_props().unwrap().clear_width)
    );

    let cid = ClassId(500);
    graph.add_class_unchecked(raw_class(cid, "OldCode".to_owned(), Vec::new()));
    assert!(graph.class_by_code("OldCode").is_some());

    // Перезапись того же `ClassId` с новым кодом обязана убрать старый код из индекса.
    graph.add_class_unchecked(raw_class(cid, "NewCode".to_owned(), Vec::new()));
    assert!(graph.class_by_code("OldCode").is_none());
    assert_eq!(graph.class_by_code("NewCode").map(|c| c.id), Some(cid));
}

// =================================================================================================
// 2. OntologyClosure: иерархия, resolve_scope, equivalent_to, циклы, disjoint, scopes_intersect
// =================================================================================================

/// Проверяет `is_subclass_of`, `ancestors_of` и `descendants_of` на многоуровневой ветке.
#[test]
fn closure_basic_hierarchy_ancestors_descendants_and_subclass() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let phys = graph.root_class_id(UpperRootKind::PhysicalEntity).unwrap();
    let env = graph.root_class_id(UpperRootKind::EnvelopeElement).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();

    let fire_door = graph
        .add_class(
            "FireDoor",
            "Противопожарная дверь",
            UpperRootKind::Door,
            Some(door),
            false,
        )
        .unwrap();
    let smoke_door = graph
        .add_class(
            "SmokeDoor",
            "Дымогазонепроницаемая дверь",
            UpperRootKind::Door,
            Some(fire_door),
            false,
        )
        .unwrap();

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    assert!(closure.is_subclass_of(smoke_door, smoke_door));
    assert!(closure.is_subclass_of(smoke_door, fire_door));
    assert!(closure.is_subclass_of(smoke_door, door));
    assert!(closure.is_subclass_of(smoke_door, env));
    assert!(closure.is_subclass_of(smoke_door, phys));
    assert!(!closure.is_subclass_of(door, smoke_door));
    assert!(!closure.is_subclass_of(ClassId(9999), phys));

    let desc_door = closure.descendants_of(door).unwrap();
    assert!(desc_door.contains(door.0));
    assert!(desc_door.contains(fire_door.0));
    assert!(desc_door.contains(smoke_door.0));
    assert_eq!(closure.ancestors_of(ClassId(9999)), None);
    assert_eq!(closure.descendants_of(ClassId(9999)), None);
    assert_eq!(closure.role_ancestors_of(RoleId(9999)), None);
    assert_eq!(closure.role_descendants_of(RoleId(9999)), None);
}

/// Проверяет `resolve_scope` со всеми комбинациями `include_classes`, `exclude_classes` и `include_subclasses`.
#[test]
fn closure_resolve_scope_include_exclude_and_subclasses_flag() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let env = graph.root_class_id(UpperRootKind::EnvelopeElement).unwrap();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let fire_door = graph
        .add_class(
            "FireDoor",
            "Дверь EI60",
            UpperRootKind::Door,
            Some(door),
            false,
        )
        .unwrap();

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();

    // `include_subclasses = true`: включаем все ограждения, исключая `Door` (и его подкласс `FireDoor`).
    let scope_with_subs = OntologyScope {
        include_classes: vec![env],
        exclude_classes: vec![door],
        include_subclasses: true,
        required_roles: Vec::new(),
        excluded_roles: Vec::new(),
    };
    let bm = closure.resolve_scope(&scope_with_subs);
    assert!(bm.contains(env.0));
    assert!(bm.contains(wall.0));
    assert!(!bm.contains(door.0));
    assert!(!bm.contains(fire_door.0));

    // `include_subclasses = false`: включаем только точные классы без разворачивания подклассов.
    let scope_exact = OntologyScope {
        include_classes: vec![door, fire_door],
        exclude_classes: vec![door],
        include_subclasses: false,
        required_roles: Vec::new(),
        excluded_roles: Vec::new(),
    };
    let bm_exact = closure.resolve_scope(&scope_exact);
    assert!(!bm_exact.contains(door.0));
    assert!(bm_exact.contains(fire_door.0));
    assert_eq!(bm_exact.len(), 1);
}

/// Проверяет разделение предков и потомков между эквивалентными классами (`equivalent_to`).
#[test]
fn closure_equivalent_classes_share_ancestors_and_descendants() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let zone = graph.root_class_id(UpperRootKind::Zone).unwrap();

    let class_alpha = graph
        .add_class(
            "HallAlpha",
            "Холл A",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let class_beta = graph
        .add_class("HallBeta", "Холл B", UpperRootKind::Zone, Some(zone), false)
        .unwrap();
    let child_alpha = graph
        .add_class(
            "Vestibule",
            "Тамбур",
            UpperRootKind::Space,
            Some(class_alpha),
            false,
        )
        .unwrap();

    // Идемпотентная самоэквивалентность не ломает граф.
    graph
        .add_equivalent_classes(class_alpha, class_alpha)
        .unwrap();
    graph
        .add_equivalent_classes(class_alpha, class_beta)
        .unwrap();

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    assert!(closure.is_subclass_of(class_alpha, class_beta));
    assert!(closure.is_subclass_of(class_beta, class_alpha));
    assert_eq!(
        closure.ancestors_of(class_alpha),
        closure.ancestors_of(class_beta)
    );
    assert_eq!(
        closure.descendants_of(class_alpha),
        closure.descendants_of(class_beta)
    );

    // Потомок `class_alpha` наследует предков `class_beta` (`Zone`).
    assert!(closure.is_subclass_of(child_alpha, class_beta));
    assert!(closure.is_subclass_of(child_alpha, zone));
    assert!(
        closure
            .descendants_of(zone)
            .unwrap()
            .contains(child_alpha.0)
    );
}

/// Проверяет обнаружение прямых, самозамкнутых, длинных и эквивалентностных циклов (`CycleDetected`).
#[test]
fn closure_detects_direct_self_long_and_equivalence_cycles() {
    // 1. Самоцикл `A -> A`.
    let mut g_self = OntologyGraph::empty();
    let a0 = ClassId(1);
    g_self.add_class_unchecked(raw_class(
        a0,
        "SelfLoop".to_owned(),
        vec![ParentEdge {
            parent: a0,
            is_primary: true,
        }],
    ));
    assert_eq!(
        g_self.build_closure().unwrap_err(),
        OntologyError::CycleDetected(a0)
    );

    // 2. Цикл длины 3: `c1 -> c2 -> c3 -> c1`.
    let mut g_tri = OntologyGraph::empty();
    let (c1, c2, c3) = (ClassId(10), ClassId(20), ClassId(30));
    g_tri.add_class_unchecked(raw_class(
        c1,
        "A".to_owned(),
        vec![ParentEdge {
            parent: c2,
            is_primary: true,
        }],
    ));
    g_tri.add_class_unchecked(raw_class(
        c2,
        "B".to_owned(),
        vec![ParentEdge {
            parent: c3,
            is_primary: true,
        }],
    ));
    g_tri.add_class_unchecked(raw_class(
        c3,
        "C".to_owned(),
        vec![ParentEdge {
            parent: c1,
            is_primary: true,
        }],
    ));
    assert!(matches!(
        g_tri.build_closure(),
        Err(OntologyError::CycleDetected(_))
    ));

    // 3. Цикл через `equivalent_to`: `eq1 -> eq2`, `eq3 == eq1`, `eq2 -> eq3`.
    let mut g_eq = OntologyGraph::empty();
    let (eq1, eq2, eq3) = (ClassId(1), ClassId(2), ClassId(3));
    g_eq.add_class_unchecked(raw_class(
        eq1,
        "X".to_owned(),
        vec![ParentEdge {
            parent: eq2,
            is_primary: true,
        }],
    ));
    g_eq.add_class_unchecked(raw_class(
        eq2,
        "Y".to_owned(),
        vec![ParentEdge {
            parent: eq3,
            is_primary: true,
        }],
    ));
    g_eq.add_class_unchecked(raw_class(eq3, "Z".to_owned(), Vec::new()));
    g_eq.add_equivalent_classes(eq1, eq3).unwrap();
    assert!(matches!(
        g_eq.build_closure(),
        Err(OntologyError::CycleDetected(_))
    ));
}

/// Проверяет обнаружение цикла в DAG нормативных ролей.
#[test]
fn closure_detects_role_hierarchy_cycle() {
    let mut graph = OntologyGraph::empty();
    let r1 = RoleId(1);
    let r2 = RoleId(2);
    graph.add_role_unchecked(RoleDefinition {
        id: r1,
        code: "R1".to_owned(),
        label_ru: "Роль 1".to_owned(),
        parents: vec![r2],
        applicable_to: OntologyScope::default(),
        disjoint_with: Vec::new(),
        external_uris: Vec::new(),
        mutability: ClassMutability::Extensible,
        lifecycle: ClassLifecycle::Active,
    });
    graph.add_role_unchecked(RoleDefinition {
        id: r2,
        code: "R2".to_owned(),
        label_ru: "Роль 2".to_owned(),
        parents: vec![r1],
        applicable_to: OntologyScope::default(),
        disjoint_with: Vec::new(),
        external_uris: Vec::new(),
        mutability: ClassMutability::Extensible,
        lifecycle: ClassLifecycle::Active,
    });
    assert!(matches!(
        graph.build_closure(),
        Err(OntologyError::CycleDetected(_))
    ));
}

/// Проверяет транзитивное наследование `DisjointWith` для подролей и `scopes_intersect`.
#[test]
fn closure_scopes_intersect_with_roles_exclusions_and_disjoint_subroles() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let env = graph.root_class_id(UpperRootKind::EnvelopeElement).unwrap();
    let ext = graph.root_role_id(UpperRoleKind::External).unwrap();
    let int = graph.root_role_id(UpperRoleKind::Internal).unwrap();
    let lb = graph.root_role_id(UpperRoleKind::LoadBearing).unwrap();

    let facade_role = graph
        .add_role(
            "FacadeRole",
            "Фасадная",
            vec![ext],
            OntologyScope::for_class(wall),
        )
        .unwrap();
    let partition_role = graph
        .add_role(
            "PartitionRole",
            "Перегородочная",
            vec![int],
            OntologyScope::for_class(wall),
        )
        .unwrap();

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    assert!(closure.are_roles_disjoint(facade_role, partition_role));
    assert!(
        closure
            .role_ancestors_of(facade_role)
            .unwrap()
            .contains(ext.0)
    );
    assert!(
        closure
            .role_descendants_of(ext)
            .unwrap()
            .contains(facade_role.0)
    );
    assert!(!closure.are_roles_disjoint(facade_role, lb));
    assert!(!closure.are_roles_disjoint(facade_role, RoleId(8888)));

    // 1. Классы `EnvelopeElement` и `Wall` пересекаются, роли `External` и `LoadBearing` совместимы.
    let sc_env_ext = OntologyScope {
        include_classes: vec![env],
        include_subclasses: true,
        required_roles: vec![ext],
        ..OntologyScope::default()
    };
    let sc_wall_lb = OntologyScope {
        include_classes: vec![wall],
        include_subclasses: true,
        required_roles: vec![lb],
        ..OntologyScope::default()
    };
    assert!(closure.scopes_intersect(&sc_env_ext, &sc_wall_lb));

    // 2. Классы `Wall` и `Door` не пересекаются.
    assert!(!closure.scopes_intersect(
        &OntologyScope::for_class(wall),
        &OntologyScope::for_class(door),
    ));

    // 3. Несовместимые роли `External` + `Internal` (и их подроли `FacadeRole` + `PartitionRole`).
    let sc_wall_int = OntologyScope {
        include_classes: vec![wall],
        include_subclasses: true,
        required_roles: vec![int],
        ..OntologyScope::default()
    };
    assert!(!closure.scopes_intersect(&sc_env_ext, &sc_wall_int));

    let sc_facade = OntologyScope {
        include_classes: vec![wall],
        include_subclasses: true,
        required_roles: vec![facade_role],
        ..OntologyScope::default()
    };
    let sc_partition = OntologyScope {
        include_classes: vec![wall],
        include_subclasses: true,
        required_roles: vec![partition_role],
        ..OntologyScope::default()
    };
    assert!(!closure.scopes_intersect(&sc_facade, &sc_partition));

    // 4. Конфликт `required_roles` с `excluded_roles` через иерархию (`FacadeRole` -> `External`).
    let sc_no_ext = OntologyScope {
        include_classes: vec![wall],
        include_subclasses: true,
        excluded_roles: vec![ext],
        ..OntologyScope::default()
    };
    assert!(!closure.scopes_intersect(&sc_facade, &sc_no_ext));

    // 5. Неизвестная роль в `required_roles` даёт `false`.
    let sc_unknown_role = OntologyScope {
        include_classes: vec![wall],
        include_subclasses: true,
        required_roles: vec![RoleId(77_777)],
        ..OntologyScope::default()
    };
    assert!(!closure.scopes_intersect(&sc_unknown_role, &OntologyScope::for_class(wall)));
}

/// Проверяет корректную плотную индексацию при больших разреженных `ClassId` и `RoleId`.
#[test]
fn closure_handles_sparse_class_and_role_ids() {
    let mut graph = OntologyGraph::empty();
    let root_id = ClassId(10_000);
    let mid_id = ClassId(500_000);
    let leaf_id = ClassId(2_000_000);

    graph.add_class_unchecked(raw_class(root_id, "SparseRoot".to_owned(), Vec::new()));
    graph.add_class_unchecked(raw_class(
        mid_id,
        "SparseMid".to_owned(),
        vec![ParentEdge {
            parent: root_id,
            is_primary: true,
        }],
    ));
    graph.add_class_unchecked(raw_class(
        leaf_id,
        "SparseLeaf".to_owned(),
        vec![ParentEdge {
            parent: mid_id,
            is_primary: true,
        }],
    ));

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    assert_eq!(closure.active_class_ids(), &[root_id, mid_id, leaf_id]);
    assert!(closure.is_subclass_of(leaf_id, root_id));
    assert_eq!(
        closure
            .resolve_scope(&OntologyScope::for_class(root_id))
            .len(),
        3
    );
}

// =================================================================================================
// 3. Non-cascading soft_delete_class
// =================================================================================================

/// Проверяет, что `soft_delete_class` НЕ удаляет детей каскадно, а переводит их в `Orphan`.
#[test]
fn soft_delete_class_orphans_single_parent_children_without_cascade() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();

    let parent = graph
        .add_class(
            "OfficeGroup",
            "Группа офисов",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let child = graph
        .add_class(
            "OpenSpace",
            "Опенспейс",
            UpperRootKind::Space,
            Some(parent),
            false,
        )
        .unwrap();
    let grand = graph
        .add_class(
            "MeetingPod",
            "Переговорная",
            UpperRootKind::Space,
            Some(child),
            false,
        )
        .unwrap();

    let orphaned = graph.soft_delete_class(parent).unwrap();
    assert_eq!(orphaned, vec![child]);
    assert_eq!(
        graph.class(parent).unwrap().lifecycle,
        ClassLifecycle::Deleted
    );
    assert_eq!(
        graph.class(child).unwrap().lifecycle,
        ClassLifecycle::Orphan
    );
    assert_eq!(
        graph.class(grand).unwrap().lifecycle,
        ClassLifecycle::Active
    );
    assert_eq!(graph.class(child).unwrap().primary_parent(), None);
}

/// Проверяет переназначение `is_primary` минимальному активному родителю по `ClassId`.
#[test]
fn soft_delete_class_reassigns_primary_to_minimum_active_parent() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();

    let p_primary = graph
        .add_class(
            "PPrimary",
            "Родитель 1",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let p_smaller = graph
        .add_class(
            "PSmaller",
            "Родитель 2",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let p_larger = graph
        .add_class(
            "PLarger",
            "Родитель 3",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    assert!(p_smaller < p_larger);

    let child = graph
        .add_class(
            "HybridRoom",
            "Комбинированное",
            UpperRootKind::Space,
            Some(p_primary),
            false,
        )
        .unwrap();
    // Намеренно добавляем большего по ID родителя раньше меньшего.
    graph.add_parent_edge(child, p_larger, false).unwrap();
    graph.add_parent_edge(child, p_smaller, false).unwrap();

    let orphaned = graph.soft_delete_class(p_primary).unwrap();
    assert_eq!(orphaned, []);
    assert_eq!(
        graph.class(child).unwrap().lifecycle,
        ClassLifecycle::Active
    );
    assert_eq!(
        graph.class(child).unwrap().primary_parent(),
        Some(p_smaller)
    );
}

/// Проверяет сохранение текущего `is_primary` при удалении второстепенного родителя.
#[test]
fn soft_delete_class_keeps_primary_when_secondary_parent_deleted() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();

    let p_main = graph
        .add_class(
            "MainParent",
            "Главный",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let p_aux = graph
        .add_class(
            "AuxParent",
            "Вторичный",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let child = graph
        .add_class(
            "ChildRoom",
            "Дочернее",
            UpperRootKind::Space,
            Some(p_main),
            false,
        )
        .unwrap();
    graph.add_parent_edge(child, p_aux, false).unwrap();

    let orphaned = graph.soft_delete_class(p_aux).unwrap();
    assert_eq!(orphaned, []);
    assert_eq!(
        graph.class(child).unwrap().lifecycle,
        ClassLifecycle::Active
    );
    assert_eq!(graph.class(child).unwrap().primary_parent(), Some(p_main));
}

/// Проверяет восстановление статуса `Orphan -> Active` при привязке нового активного родителя.
#[test]
fn soft_delete_class_revives_orphan_when_new_active_parent_added() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let temp = graph
        .add_class(
            "TempParent",
            "Временный",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let child = graph
        .add_class(
            "OrphanedChild",
            "Сирота",
            UpperRootKind::Space,
            Some(temp),
            false,
        )
        .unwrap();

    assert_eq!(graph.soft_delete_class(temp).unwrap(), vec![child]);
    assert_eq!(
        graph.class(child).unwrap().lifecycle,
        ClassLifecycle::Orphan
    );

    graph.add_parent_edge(child, space, true).unwrap();
    assert_eq!(
        graph.class(child).unwrap().lifecycle,
        ClassLifecycle::Active
    );
    assert_eq!(graph.class(child).unwrap().primary_parent(), Some(space));
}

/// Проверяет исключение `Deleted`-классов из `OntologyClosure` и `effective_properties`.
#[test]
fn soft_delete_class_excludes_deleted_from_closure_and_effective_properties() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();

    let mid = graph
        .add_class(
            "MidSpace",
            "Промежуточный",
            UpperRootKind::Space,
            Some(space),
            false,
        )
        .unwrap();
    let leaf = graph
        .add_class("LeafSpace", "Лист", UpperRootKind::Space, Some(mid), false)
        .unwrap();
    let custom_prop = graph
        .add_property(
            "mid_tag",
            "Метка промежуточного класса",
            PropertyType::ScalarString,
            None,
            JurisdictionProfile::Global,
            Some(mid),
        )
        .unwrap();
    graph
        .class_mut(mid)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: custom_prop,
            required: true,
            default_value: Some(PropertyValue::String("mid".to_owned())),
            override_type_constraint: None,
        });

    // До удаления `leaf` наследует `mid_tag` и является подклассом `space`.
    assert!(
        graph
            .effective_properties(leaf)
            .unwrap()
            .iter()
            .any(|ip| ip.binding.prop_id == custom_prop)
    );

    let orphaned = graph.soft_delete_class(mid).unwrap();
    assert_eq!(orphaned, vec![leaf]);

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    assert!(!closure.active_class_ids().contains(&mid));
    assert_eq!(closure.ancestors_of(mid), None);
    assert_eq!(closure.descendants_of(mid), None);
    assert!(!closure.is_subclass_of(leaf, mid));
    assert!(!closure.is_subclass_of(leaf, space));

    // Для удалённого класса эффективных свойств нет, и `leaf` больше не наследует `mid_tag`.
    assert_eq!(graph.effective_properties(mid).unwrap(), []);
    assert!(
        !graph
            .effective_properties(leaf)
            .unwrap()
            .iter()
            .any(|ip| ip.binding.prop_id == custom_prop)
    );
}

/// Проверяет детерминированную сортировку возвращаемого списка `orphaned` при нескольких детях.
#[test]
fn soft_delete_class_multiple_orphans_returned_sorted() {
    let mut graph = OntologyGraph::empty();
    let parent = ClassId(10);
    let child_hi = ClassId(300);
    let child_lo = ClassId(50);
    let child_mid = ClassId(150);

    graph.add_class_unchecked(raw_class(parent, "Parent".to_owned(), Vec::new()));
    for (cid, name) in [(child_hi, "Hi"), (child_lo, "Lo"), (child_mid, "Mid")] {
        graph.add_class_unchecked(raw_class(
            cid,
            name.to_owned(),
            vec![ParentEdge {
                parent,
                is_primary: true,
            }],
        ));
    }

    let orphaned = graph.soft_delete_class(parent).unwrap();
    assert_eq!(orphaned, vec![child_lo, child_mid, child_hi]);
}

// =================================================================================================
// 4. Детерминированное diamond-наследование (effective_properties)
// =================================================================================================

/// Проверяет линейное наследование свойств и перекрытие собственным определением на дочернем классе.
#[test]
fn effective_properties_simple_chain_and_child_override() {
    let mut graph = OntologyGraph::empty();
    let base = graph
        .add_class("Base", "База", UpperRootKind::Space, None, false)
        .unwrap();
    let leaf = graph
        .add_class("Leaf", "Лист", UpperRootKind::Space, Some(base), false)
        .unwrap();
    let p_a = graph
        .add_property(
            "p_a",
            "Свойство A",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(base),
        )
        .unwrap();
    let p_b = graph
        .add_property(
            "p_b",
            "Свойство B",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(base),
        )
        .unwrap();

    graph.class_mut(base).unwrap().own_properties.extend([
        ClassPropertyBinding {
            prop_id: p_a,
            required: false,
            default_value: Some(PropertyValue::Int(10)),
            override_type_constraint: None,
        },
        ClassPropertyBinding {
            prop_id: p_b,
            required: true,
            default_value: Some(PropertyValue::Int(20)),
            override_type_constraint: None,
        },
    ]);
    graph
        .class_mut(leaf)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: p_a,
            required: true,
            default_value: Some(PropertyValue::Int(99)),
            override_type_constraint: None,
        });

    let eff = graph.effective_properties(leaf).unwrap();
    assert_eq!(eff.len(), 2);
    assert_eq!(eff[0].binding.prop_id, p_a);
    assert_eq!(eff[0].source_class, leaf);
    assert_eq!(eff[0].binding.default_value, Some(PropertyValue::Int(99)));
    assert_eq!(eff[1].binding.prop_id, p_b);
    assert_eq!(eff[1].source_class, base);
}

/// Проверяет успешное детерминированное наследование на согласованном ромбе (`Root -> L, R -> Bottom`).
#[test]
fn effective_properties_consistent_diamond_succeeds_deterministically() {
    let mut graph = OntologyGraph::empty();
    let root = graph
        .add_class("Root", "Корень", UpperRootKind::Wall, None, false)
        .unwrap();
    let left = graph
        .add_class("Left", "Левый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let right = graph
        .add_class("Right", "Правый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let bottom = graph
        .add_class("Bottom", "Низ", UpperRootKind::Wall, Some(left), false)
        .unwrap();
    graph.add_parent_edge(bottom, right, false).unwrap();

    let p_root = graph
        .add_property(
            "p_root",
            "Корневое",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(root),
        )
        .unwrap();
    let p_left = graph
        .add_property(
            "p_left",
            "Левое",
            PropertyType::ScalarBool,
            None,
            JurisdictionProfile::Global,
            Some(left),
        )
        .unwrap();
    let p_right = graph
        .add_property(
            "p_right",
            "Правое",
            PropertyType::ScalarString,
            None,
            JurisdictionProfile::Global,
            Some(right),
        )
        .unwrap();

    graph
        .class_mut(root)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: p_root,
            required: true,
            default_value: Some(PropertyValue::Int(7)),
            override_type_constraint: None,
        });
    graph
        .class_mut(left)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: p_left,
            required: false,
            default_value: Some(PropertyValue::Bool(true)),
            override_type_constraint: None,
        });
    graph
        .class_mut(right)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: p_right,
            required: false,
            default_value: Some(PropertyValue::String("ok".to_owned())),
            override_type_constraint: None,
        });

    let eff = graph.effective_properties(bottom).unwrap();
    assert_eq!(eff.len(), 3);
    assert_eq!(eff[0].binding.prop_id, p_root);
    assert_eq!(eff[0].source_class, root);
    assert_eq!(eff[1].binding.prop_id, p_left);
    assert_eq!(eff[1].source_class, left);
    assert_eq!(eff[2].binding.prop_id, p_right);
    assert_eq!(eff[2].source_class, right);
}

/// Проверяет приоритет `primary`-ветки в согласованном ромбе, когда обе ветки переопределяют свойство одинаково.
#[test]
fn effective_properties_diamond_primary_branch_wins_when_consistent() {
    let build_with_primary = |primary_is_left: bool| {
        let mut graph = OntologyGraph::empty();
        let root = graph
            .add_class("Root", "Корень", UpperRootKind::Wall, None, false)
            .unwrap();
        let left = graph
            .add_class("Left", "Левый", UpperRootKind::Wall, Some(root), false)
            .unwrap();
        let right = graph
            .add_class("Right", "Правый", UpperRootKind::Wall, Some(root), false)
            .unwrap();
        let (pri, sec) = if primary_is_left {
            (left, right)
        } else {
            (right, left)
        };
        let bottom = graph
            .add_class("Bottom", "Низ", UpperRootKind::Wall, Some(pri), false)
            .unwrap();
        graph.add_parent_edge(bottom, sec, false).unwrap();

        let prop = graph
            .add_property(
                "shared",
                "Общее",
                PropertyType::ScalarInt,
                None,
                JurisdictionProfile::Global,
                Some(root),
            )
            .unwrap();
        for (cls, req) in [(left, true), (right, false)] {
            graph
                .class_mut(cls)
                .unwrap()
                .own_properties
                .push(ClassPropertyBinding {
                    prop_id: prop,
                    required: req,
                    default_value: Some(PropertyValue::Int(42)),
                    override_type_constraint: None,
                });
        }
        (graph, left, right, bottom)
    };

    let (g1, l1, _, b1) = build_with_primary(true);
    let eff1 = g1.effective_properties(b1).unwrap();
    assert_eq!(eff1.len(), 1);
    assert_eq!(eff1[0].source_class, l1);
    assert!(eff1[0].binding.required);

    let (g2, _, r2, b2) = build_with_primary(false);
    let eff2 = g2.effective_properties(b2).unwrap();
    assert_eq!(eff2.len(), 1);
    assert_eq!(eff2[0].source_class, r2);
    assert!(!eff2[0].binding.required);
}

/// Проверяет обнаружение `DiamondPropertyConflict` при разных `default_value` в ветках ромба.
#[test]
fn effective_properties_diamond_conflict_on_default_value() {
    let mut graph = OntologyGraph::empty();
    let root = graph
        .add_class("Root", "Корень", UpperRootKind::Wall, None, false)
        .unwrap();
    let left = graph
        .add_class("Left", "Левый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let right = graph
        .add_class("Right", "Правый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let bottom = graph
        .add_class("Bottom", "Низ", UpperRootKind::Wall, Some(left), false)
        .unwrap();
    graph.add_parent_edge(bottom, right, false).unwrap();

    let prop = graph
        .add_property(
            "fire_limit",
            "Огнестойкость",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(root),
        )
        .unwrap();
    graph
        .class_mut(left)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: true,
            default_value: Some(PropertyValue::Int(45)),
            override_type_constraint: None,
        });
    graph
        .class_mut(right)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: true,
            default_value: Some(PropertyValue::Int(60)),
            override_type_constraint: None,
        });

    assert_eq!(
        graph.effective_properties(bottom),
        Err(OntologyError::DiamondPropertyConflict {
            class_id: bottom,
            prop_id: prop,
            left_source: left,
            right_source: right,
        })
    );
}

/// Проверяет обнаружение `DiamondPropertyConflict` при разных `override_type_constraint`.
#[test]
fn effective_properties_diamond_conflict_on_override_type_constraint() {
    let mut graph = OntologyGraph::empty();
    let root = graph
        .add_class("Root", "Корень", UpperRootKind::Wall, None, false)
        .unwrap();
    let left = graph
        .add_class("Left", "Левый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let right = graph
        .add_class("Right", "Правый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let bottom = graph
        .add_class("Bottom", "Низ", UpperRootKind::Wall, Some(left), false)
        .unwrap();
    graph.add_parent_edge(bottom, right, false).unwrap();

    let prop = graph
        .add_property(
            "hazard",
            "Класс опасности",
            PropertyType::ScalarString,
            None,
            JurisdictionProfile::Global,
            Some(root),
        )
        .unwrap();
    graph
        .class_mut(left)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: false,
            default_value: None,
            override_type_constraint: Some(PropertyType::ScalarEnum {
                allowed_values: vec!["K0".to_owned(), "K1".to_owned()],
            }),
        });
    graph
        .class_mut(right)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: false,
            default_value: None,
            override_type_constraint: Some(PropertyType::ScalarEnum {
                allowed_values: vec!["K0".to_owned(), "K2".to_owned()],
            }),
        });

    assert_eq!(
        graph.effective_properties(bottom),
        Err(OntologyError::DiamondPropertyConflict {
            class_id: bottom,
            prop_id: prop,
            left_source: left,
            right_source: right,
        })
    );
}

/// Проверяет разрешение `DiamondPropertyConflict` собственным переопределением на дочернем классе.
#[test]
fn effective_properties_diamond_conflict_resolved_by_child_override() {
    let mut graph = OntologyGraph::empty();
    let root = graph
        .add_class("Root", "Корень", UpperRootKind::Wall, None, false)
        .unwrap();
    let left = graph
        .add_class("Left", "Левый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let right = graph
        .add_class("Right", "Правый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let bottom = graph
        .add_class("Bottom", "Низ", UpperRootKind::Wall, Some(left), false)
        .unwrap();
    graph.add_parent_edge(bottom, right, false).unwrap();

    let prop = graph
        .add_property(
            "val",
            "Значение",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(root),
        )
        .unwrap();
    for (cls, v) in [(left, 1), (right, 2)] {
        graph
            .class_mut(cls)
            .unwrap()
            .own_properties
            .push(ClassPropertyBinding {
                prop_id: prop,
                required: false,
                default_value: Some(PropertyValue::Int(v)),
                override_type_constraint: None,
            });
    }
    assert!(matches!(
        graph.effective_properties(bottom),
        Err(OntologyError::DiamondPropertyConflict { .. })
    ));

    // Явное собственное переопределение на `bottom` снимает конфликт.
    graph
        .class_mut(bottom)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: true,
            default_value: Some(PropertyValue::Int(3)),
            override_type_constraint: None,
        });
    let eff = graph.effective_properties(bottom).unwrap();
    assert_eq!(eff.len(), 1);
    assert_eq!(eff[0].source_class, bottom);
    assert_eq!(eff[0].binding.default_value, Some(PropertyValue::Int(3)));
}

/// Проверяет, что потомок доминирует над предком без ложного конфликта, а ошибки неизвестного класса/цикла ловятся.
#[test]
fn effective_properties_subclass_dominates_ancestor_and_error_cases() {
    let mut graph = OntologyGraph::empty();
    let root = graph
        .add_class("Root", "Корень", UpperRootKind::Wall, None, false)
        .unwrap();
    let left = graph
        .add_class("Left", "Левый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let right = graph
        .add_class("Right", "Правый", UpperRootKind::Wall, Some(root), false)
        .unwrap();
    let bottom = graph
        .add_class("Bottom", "Низ", UpperRootKind::Wall, Some(left), false)
        .unwrap();
    graph.add_parent_edge(bottom, right, false).unwrap();

    let prop = graph
        .add_property(
            "grade",
            "Марка",
            PropertyType::ScalarInt,
            None,
            JurisdictionProfile::Global,
            Some(root),
        )
        .unwrap();
    // `root` задаёт `1`, `left` (подкласс `root`) переопределяет на `2`, `right` не переопределяет.
    graph
        .class_mut(root)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: false,
            default_value: Some(PropertyValue::Int(1)),
            override_type_constraint: None,
        });
    graph
        .class_mut(left)
        .unwrap()
        .own_properties
        .push(ClassPropertyBinding {
            prop_id: prop,
            required: false,
            default_value: Some(PropertyValue::Int(2)),
            override_type_constraint: None,
        });

    let eff = graph.effective_properties(bottom).unwrap();
    assert_eq!(eff.len(), 1);
    assert_eq!(eff[0].source_class, left);
    assert_eq!(eff[0].binding.default_value, Some(PropertyValue::Int(2)));

    // Неизвестный класс -> `UnknownClass`.
    assert_eq!(
        graph.effective_properties(ClassId(99_999)),
        Err(OntologyError::UnknownClass(ClassId(99_999)))
    );

    // Цикл в графе -> `CycleDetected`.
    graph
        .add_parent_edge_unchecked(
            root,
            ParentEdge {
                parent: bottom,
                is_primary: false,
            },
        )
        .unwrap();
    assert!(matches!(
        graph.effective_properties(bottom),
        Err(OntologyError::CycleDetected(_))
    ));
}

// =================================================================================================
// 5. ProjectContextData, SiteContextData, FireResistanceRating, MaterialLayer, schemars
// =================================================================================================

/// Проверяет `ProjectContextData`, метод `has_substantiation` и `serde_json` round-trip.
#[test]
fn project_context_data_has_substantiation_and_serde_roundtrip() {
    let art_risk = SubstantiationRef {
        artifact_id: "RISK-2026-01".to_owned(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "ФЗ-123 ст. 6".to_owned(),
        issued_on: Some(NormDate::new(2026, 3, 15).unwrap()),
    };
    let art_stu = SubstantiationRef {
        artifact_id: "STU-2026-07".to_owned(),
        kind: SubstantiationKind::SpecialTechnicalConditions,
        basis_clause: "ФЗ-384 ст. 15".to_owned(),
        issued_on: None,
    };
    let ctx = ProjectContextData {
        jurisdiction: Jurisdiction::By,
        climate_region: "IIБ".to_owned(),
        climate_param_class: ClimateParameterClass::ClassB,
        latitude_deg: rat(539, 10),
        wind_region: "I".to_owned(),
        snow_region: "II".to_owned(),
        seismic_intensity: 5,
        design_stage: "А".to_owned(),
        lifecycle_scope: LifecycleScope::NewBuild,
        regulatory_baseline_date: NormDate::new(2026, 1, 1).unwrap(),
        substantiations: vec![art_risk, art_stu],
    };

    assert!(ctx.has_substantiation("RISK-2026-01"));
    assert!(ctx.has_substantiation("STU-2026-07"));
    assert!(!ctx.has_substantiation("MISSING-99"));

    let json = serde_json::to_string(&ctx).unwrap();
    let decoded: ProjectContextData = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, ctx);

    // Проверяем round-trip всех вариантов юрисдикций, этапов и классов климата.
    for j in [Jurisdiction::By, Jurisdiction::Ru, Jurisdiction::Eaeu] {
        let s = serde_json::to_string(&j).unwrap();
        assert_eq!(serde_json::from_str::<Jurisdiction>(&s).unwrap(), j);
    }
    for lc in [
        LifecycleScope::NewBuild,
        LifecycleScope::Reconstruction,
        LifecycleScope::Overhaul,
    ] {
        let s = serde_json::to_string(&lc).unwrap();
        assert_eq!(serde_json::from_str::<LifecycleScope>(&s).unwrap(), lc);
    }
    for cc in [ClimateParameterClass::ClassA, ClimateParameterClass::ClassB] {
        let s = serde_json::to_string(&cc).unwrap();
        assert_eq!(
            serde_json::from_str::<ClimateParameterClass>(&s).unwrap(),
            cc
        );
    }
}

/// Проверяет `SiteContextData`, `min_neighbor_distance` и `serde_json` round-trip.
#[test]
fn site_context_data_min_neighbor_distance_and_serde_roundtrip() {
    let empty_site = SiteContextData {
        site_id: "SITE-EMPTY".to_owned(),
        neighbors: Vec::new(),
        has_fire_lanes: true,
        has_shading_buildings: false,
    };
    assert_eq!(empty_site.min_neighbor_distance(), None);

    let site = SiteContextData {
        site_id: "SITE-01".to_owned(),
        neighbors: vec![
            NeighborBuildingInfo {
                building_id: "B-NORTH".to_owned(),
                fire_resistance_degree: "II".to_owned(),
                fire_hazard_class: "С0".to_owned(),
                height_m: rat(275, 10),
                distance_m: rat(15, 2),
            },
            NeighborBuildingInfo {
                building_id: "B-EAST".to_owned(),
                fire_resistance_degree: "III".to_owned(),
                fire_hazard_class: "С1".to_owned(),
                height_m: ExactRational::from_i64(18),
                distance_m: rat(29, 4),
            },
            NeighborBuildingInfo {
                building_id: "B-SOUTH".to_owned(),
                fire_resistance_degree: "I".to_owned(),
                fire_hazard_class: "С0".to_owned(),
                height_m: ExactRational::from_i64(45),
                distance_m: ExactRational::from_i64(12),
            },
        ],
        has_fire_lanes: true,
        has_shading_buildings: true,
    };

    assert_eq!(site.min_neighbor_distance(), Some(&rat(29, 4)));

    let json = serde_json::to_string(&site).unwrap();
    let decoded: SiteContextData = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, site);
}

/// Проверяет `FireResistanceRating::is_empty`, порядок и `serde_json` round-trip.
#[test]
fn fire_resistance_rating_is_empty_and_serde() {
    let empty = FireResistanceRating::default();
    let empty_flag = empty.is_empty();
    assert!(empty_flag);

    let ratings = [
        FireResistanceRating {
            r: Some(60),
            ..FireResistanceRating::default()
        },
        FireResistanceRating {
            e: Some(45),
            ..FireResistanceRating::default()
        },
        FireResistanceRating {
            i: Some(30),
            ..FireResistanceRating::default()
        },
        FireResistanceRating {
            w: Some(15),
            ..FireResistanceRating::default()
        },
        FireResistanceRating {
            s: Some(60),
            ..FireResistanceRating::default()
        },
        FireResistanceRating {
            r: Some(90),
            e: Some(90),
            i: Some(90),
            w: None,
            s: Some(60),
        },
    ];
    for rating in ratings {
        let filled_flag = !rating.is_empty();
        assert!(filled_flag);
        let val = PropertyValue::FireRating(rating);
        let json = serde_json::to_string(&val).unwrap();
        assert_eq!(serde_json::from_str::<PropertyValue>(&json).unwrap(), val);
    }
}

/// Проверяет `MaterialLayer` и составные варианты `PropertyValue` в `serde_json` round-trip.
#[test]
fn material_layer_and_composite_property_values_serde_roundtrip() {
    let layers = vec![
        MaterialLayer {
            material_code: "CONCRETE_B25".to_owned(),
            thickness_mm: ExactRational::from_i64(200),
            combustibility_group: Some("НГ".to_owned()),
            thermal_conductivity: Some(rat(169, 100)),
        },
        MaterialLayer {
            material_code: "MINERAL_WOOL".to_owned(),
            thickness_mm: rat(125, 1),
            combustibility_group: Some("НГ".to_owned()),
            thermal_conductivity: Some(rat(41, 1000)),
        },
        MaterialLayer {
            material_code: "PLASTER".to_owned(),
            thickness_mm: rat(25, 2),
            combustibility_group: None,
            thermal_conductivity: None,
        },
    ];
    let mut struct_map = BTreeMap::new();
    struct_map.insert("layers".to_owned(), PropertyValue::MaterialLayers(layers));
    struct_map.insert(
        "range".to_owned(),
        PropertyValue::Range {
            min: rat(1, 2),
            max: rat(5, 2),
        },
    );
    struct_map.insert(
        "checked_on".to_owned(),
        PropertyValue::Date(NormDate::new(2026, 6, 1).unwrap()),
    );
    struct_map.insert(
        "flags".to_owned(),
        PropertyValue::Array(vec![
            PropertyValue::Bool(true),
            PropertyValue::Enum("A1".to_owned()),
        ]),
    );
    let composite = PropertyValue::Struct(struct_map);

    let json = serde_json::to_string(&composite).unwrap();
    let decoded: PropertyValue = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, composite);
}

/// Проверяет генерацию JSON Schema (`schemars`) для всех контекстных и T-Box типов.
#[test]
fn schemars_generates_valid_schemas_for_context_and_ontology_types() {
    assert_schema_has_properties::<ProjectContextData>(&[
        "jurisdiction",
        "climate_region",
        "climate_param_class",
        "latitude_deg",
        "lifecycle_scope",
        "regulatory_baseline_date",
        "substantiations",
    ]);
    assert_schema_has_properties::<SiteContextData>(&[
        "site_id",
        "neighbors",
        "has_fire_lanes",
        "has_shading_buildings",
    ]);
    assert_schema_has_properties::<FireResistanceRating>(&["r", "e", "i", "w", "s"]);
    assert_schema_has_properties::<MaterialLayer>(&[
        "material_code",
        "thickness_mm",
        "combustibility_group",
        "thermal_conductivity",
    ]);
    assert_schema_has_properties::<ClassDefinition>(&[
        "id",
        "code",
        "root",
        "parents",
        "own_properties",
        "mutability",
        "lifecycle",
    ]);
    assert_schema_has_properties::<RoleDefinition>(&[
        "id",
        "code",
        "parents",
        "applicable_to",
        "disjoint_with",
    ]);
    assert_schema_has_properties::<PropertyDefinition>(&[
        "id",
        "code",
        "value_type",
        "measurement_method",
        "jurisdiction_profile",
    ]);
    assert_schema_has_properties::<RelationDefinition>(&[
        "id",
        "code",
        "domain_scope",
        "range_scope",
        "cardinality",
    ]);
    assert_schema_has_properties::<StandardProps>(&[
        "area",
        "net_area",
        "gross_area",
        "ceiling_height",
        "clear_width",
        "opening_width",
        "thickness",
        "floor_index",
        "fire_height",
        "length",
        "slope",
    ]);
}

// =================================================================================================
// 6. AxiomLibrary (C_hard / C_plausible), Kleene K_3, serde_json и schemars
// =================================================================================================

/// Проверяет состав `with_standard_building_axioms`, фильтрацию по слоям и `axioms_for_class`.
#[test]
fn axiom_library_standard_building_axioms_layers_and_scope_filtering() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);

    let hard = lib.axioms_by_layer(AxiomLayer::Hard);
    let plausible = lib.axioms_by_layer(AxiomLayer::Plausible);
    assert_ne!(hard.len(), 0);
    assert_ne!(plausible.len(), 0);
    assert_eq!(hard.len() + plausible.len(), lib.axioms().len());

    let mut seen_ids = HashSet::new();
    for ax in lib.axioms() {
        assert!(
            seen_ids.insert(ax.id.as_str()),
            "дубликат ID аксиомы {}",
            ax.id
        );
        assert_ne!(ax.description_ru.len(), 0);
    }

    let space_id = graph.root_class_id(UpperRootKind::Space).unwrap();
    let door_id = graph.root_class_id(UpperRootKind::Door).unwrap();
    let window_id = graph.root_class_id(UpperRootKind::Window).unwrap();
    let wall_id = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let space_hard_ids: HashSet<&str> = lib
        .axioms_for_class(space_id, AxiomLayer::Hard, &closure)
        .into_iter()
        .map(|a| a.id.as_str())
        .collect();
    assert!(space_hard_ids.contains("hard.space.area_pos"));
    assert!(space_hard_ids.contains("hard.space.net_le_gross"));
    assert!(space_hard_ids.contains("hard.physical.length_pos"));
    assert!(!space_hard_ids.contains("hard.opening.clear_width_pos"));
    assert!(!space_hard_ids.contains("hard.envelope.thickness_pos"));

    let door_hard_ids: HashSet<&str> = lib
        .axioms_for_class(door_id, AxiomLayer::Hard, &closure)
        .into_iter()
        .map(|a| a.id.as_str())
        .collect();
    assert!(door_hard_ids.contains("hard.opening.clear_width_pos"));
    assert!(door_hard_ids.contains("hard.opening.clear_le_opening"));
    assert!(door_hard_ids.contains("hard.envelope.thickness_pos"));
    assert!(door_hard_ids.contains("hard.physical.length_pos"));

    let window_plausible_ids: HashSet<&str> = lib
        .axioms_for_class(window_id, AxiomLayer::Plausible, &closure)
        .into_iter()
        .map(|a| a.id.as_str())
        .collect();
    assert!(window_plausible_ids.contains("plausible.opening.clear_width_range"));
    assert!(window_plausible_ids.contains("plausible.opening.opening_width_range"));
    assert!(window_plausible_ids.contains("plausible.envelope.thickness_range"));

    let wall_plausible_ids: HashSet<&str> = lib
        .axioms_for_class(wall_id, AxiomLayer::Plausible, &closure)
        .into_iter()
        .map(|a| a.id.as_str())
        .collect();
    assert!(wall_plausible_ids.contains("plausible.envelope.thickness_range"));
    assert!(!wall_plausible_ids.contains("plausible.opening.clear_width_range"));

    // Пустой граф без `StandardProps` безопасно даёт пустую библиотеку.
    let empty_lib = AxiomLibrary::with_standard_building_axioms(&OntologyGraph::empty());
    assert_eq!(empty_lib.axioms(), []);
}

/// Проверяет, что реалистичные `Space`, `Door` и `Wall` проходят оба слоя (`C_hard` и `C_plausible`).
#[test]
fn axiom_library_valid_space_door_wall_pass_hard_and_plausible() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let sp = graph.standard_props().unwrap();

    let int_role = graph.root_role_id(UpperRoleKind::Internal).unwrap();
    let ext_role = graph.root_role_id(UpperRoleKind::External).unwrap();
    let lb_role = graph.root_role_id(UpperRoleKind::LoadBearing).unwrap();

    let room = snapshot(
        graph.root_class_id(UpperRootKind::Space).unwrap(),
        vec![int_role],
        [
            (sp.area, PropertyValue::Rational(rat(49, 2))),
            (sp.net_area, PropertyValue::Rational(rat(22, 1))),
            (sp.gross_area, PropertyValue::Rational(rat(49, 2))),
            (sp.ceiling_height, PropertyValue::Rational(rat(285, 100))),
            (sp.floor_index, PropertyValue::Int(3)),
            (sp.length, PropertyValue::Rational(rat(6, 1))),
        ],
    );
    let door = snapshot(
        graph.root_class_id(UpperRootKind::Door).unwrap(),
        vec![int_role],
        [
            (sp.clear_width, PropertyValue::Rational(rat(9, 10))),
            (sp.opening_width, PropertyValue::Rational(rat(1, 1))),
            (sp.thickness, PropertyValue::Rational(rat(6, 100))),
            (sp.length, PropertyValue::Rational(rat(21, 10))),
        ],
    );
    let wall = snapshot(
        graph.root_class_id(UpperRootKind::Wall).unwrap(),
        vec![ext_role, lb_role],
        [
            (sp.thickness, PropertyValue::Rational(rat(1, 4))),
            (sp.length, PropertyValue::Rational(rat(17, 2))),
        ],
    );

    for obj in [&room, &door, &wall] {
        assert!(lib.is_hard_consistent(obj, &closure));
        assert!(lib.is_plausible(obj, &closure));
        let hard_res = lib.evaluate_layer(AxiomLayer::Hard, obj, &closure);
        let plaus_res = lib.evaluate_layer(AxiomLayer::Plausible, obj, &closure);
        assert_ne!(hard_res.len(), 0);
        assert_ne!(plaus_res.len(), 0);
        assert!(
            hard_res
                .iter()
                .all(|&(_, st)| st == AxiomEvalStatus::Satisfied)
        );
        assert!(
            plaus_res
                .iter()
                .all(|&(_, st)| st == AxiomEvalStatus::Satisfied)
        );
    }
}

/// Проверяет отклонение физических невозможностей `Space` в слое `C_hard`.
#[test]
fn axiom_library_hard_violations_for_space() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let sp = graph.standard_props().unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();

    let bad_cases = [
        // Отрицательная площадь (`area = -1`).
        snapshot(
            space,
            Vec::new(),
            [(sp.area, PropertyValue::Rational(rat(-1, 1)))],
        ),
        // Нулевая площадь (`area = 0`, строгая граница `> 0`).
        snapshot(
            space,
            Vec::new(),
            [(sp.area, PropertyValue::Rational(ExactRational::zero()))],
        ),
        // `net_area > gross_area`.
        snapshot(
            space,
            Vec::new(),
            [
                (sp.net_area, PropertyValue::Rational(rat(30, 1))),
                (sp.gross_area, PropertyValue::Rational(rat(25, 1))),
            ],
        ),
        // Неположительная высота в свету (`ceiling_height = 0`).
        snapshot(
            space,
            Vec::new(),
            [(
                sp.ceiling_height,
                PropertyValue::Rational(ExactRational::zero()),
            )],
        ),
    ];

    for bad in &bad_cases {
        assert!(!lib.is_hard_consistent(bad, &closure));
        assert!(!lib.is_plausible(bad, &closure));
    }
}

/// Проверяет отклонение физических невозможностей `Door`/`Window`/`Wall` и несовместимых ролей в `C_hard`.
#[test]
fn axiom_library_hard_violations_for_openings_walls_and_disjoint_roles() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let sp = graph.standard_props().unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let window = graph.root_class_id(UpperRootKind::Window).unwrap();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let ext = graph.root_role_id(UpperRoleKind::External).unwrap();
    let int = graph.root_role_id(UpperRoleKind::Internal).unwrap();

    let bad_cases = [
        // `clear_width > opening_width` на двери.
        snapshot(
            door,
            Vec::new(),
            [
                (sp.clear_width, PropertyValue::Rational(rat(12, 10))),
                (sp.opening_width, PropertyValue::Rational(rat(10, 10))),
            ],
        ),
        // Нулевая ширина проёма окна.
        snapshot(
            window,
            Vec::new(),
            [(
                sp.opening_width,
                PropertyValue::Rational(ExactRational::zero()),
            )],
        ),
        // Нулевая толщина стены.
        snapshot(
            wall,
            Vec::new(),
            [(sp.thickness, PropertyValue::Rational(ExactRational::zero()))],
        ),
        // Отрицательная длина стены.
        snapshot(
            wall,
            Vec::new(),
            [(sp.length, PropertyValue::Rational(rat(-5, 1)))],
        ),
        // Несовместимые роли `External` и `Internal` одновременно.
        snapshot(
            wall,
            vec![ext, int],
            [(sp.thickness, PropertyValue::Rational(rat(1, 5)))],
        ),
    ];

    for bad in &bad_cases {
        assert!(!lib.is_hard_consistent(bad, &closure));
        assert!(!lib.is_plausible(bad, &closure));
    }
}

/// Проверяет, что вырожденные Z3-модели проходят `C_hard`, но отсекаются слоем `C_plausible`.
#[test]
fn axiom_library_plausible_rejects_degenerate_z3_models() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let sp = graph.standard_props().unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let degenerate = [
        snapshot(
            space,
            Vec::new(),
            [(sp.area, PropertyValue::Rational(rat(1, 100)))],
        ),
        snapshot(
            space,
            Vec::new(),
            [(sp.area, PropertyValue::Rational(rat(200_000, 1)))],
        ),
        snapshot(
            space,
            Vec::new(),
            [(sp.ceiling_height, PropertyValue::Rational(rat(200, 1)))],
        ),
        snapshot(
            space,
            Vec::new(),
            [(sp.ceiling_height, PropertyValue::Rational(rat(12, 10)))],
        ),
        snapshot(
            space,
            Vec::new(),
            [(sp.floor_index, PropertyValue::Int(500))],
        ),
        snapshot(
            space,
            Vec::new(),
            [(sp.floor_index, PropertyValue::Int(-15))],
        ),
        snapshot(
            door,
            Vec::new(),
            [
                (sp.clear_width, PropertyValue::Rational(rat(1, 10))),
                (sp.opening_width, PropertyValue::Rational(rat(2, 10))),
            ],
        ),
        snapshot(
            wall,
            Vec::new(),
            [(sp.thickness, PropertyValue::Rational(rat(1, 1000)))],
        ),
        snapshot(
            wall,
            Vec::new(),
            [(sp.thickness, PropertyValue::Rational(rat(10, 1)))],
        ),
    ];

    for obj in &degenerate {
        assert!(
            lib.is_hard_consistent(obj, &closure),
            "вырожденная модель физически допустима и должна проходить C_hard"
        );
        assert!(
            !lib.is_plausible(obj, &closure),
            "вырожденная модель обязана отсекаться слоем C_plausible"
        );
    }
}

/// Проверяет включённые граничные значения диапазонов `C_plausible` (inclusive endpoints).
#[test]
fn axiom_library_plausible_inclusive_endpoints_accepted() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let sp = graph.standard_props().unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();

    let boundaries = [
        snapshot(
            space,
            Vec::new(),
            [
                (sp.area, PropertyValue::Rational(rat(1, 2))),
                (sp.ceiling_height, PropertyValue::Rational(rat(9, 5))),
                (sp.floor_index, PropertyValue::Int(-10)),
            ],
        ),
        snapshot(
            space,
            Vec::new(),
            [
                (sp.area, PropertyValue::Rational(rat(100_000, 1))),
                (sp.ceiling_height, PropertyValue::Rational(rat(30, 1))),
                (sp.floor_index, PropertyValue::Int(150)),
            ],
        ),
        snapshot(
            door,
            Vec::new(),
            [
                (sp.clear_width, PropertyValue::Rational(rat(3, 10))),
                (sp.opening_width, PropertyValue::Rational(rat(3, 10))),
            ],
        ),
        snapshot(
            door,
            Vec::new(),
            [
                (sp.clear_width, PropertyValue::Rational(rat(20, 1))),
                (sp.opening_width, PropertyValue::Rational(rat(25, 1))),
            ],
        ),
        snapshot(
            wall,
            Vec::new(),
            [(sp.thickness, PropertyValue::Rational(rat(1, 200)))],
        ),
        snapshot(
            wall,
            Vec::new(),
            [(sp.thickness, PropertyValue::Rational(rat(5, 1)))],
        ),
    ];

    for obj in &boundaries {
        assert!(lib.is_hard_consistent(obj, &closure));
        assert!(lib.is_plausible(obj, &closure));
    }
}

/// Проверяет, что отсутствующие свойства дают `MissingProperty` и не считаются нарушением.
#[test]
fn axiom_library_missing_properties_preserve_consistency() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();

    let empty_room = snapshot(space, Vec::new(), []);
    assert!(lib.is_hard_consistent(&empty_room, &closure));
    assert!(lib.is_plausible(&empty_room, &closure));

    let plausible_evals = lib.evaluate_layer(AxiomLayer::Plausible, &empty_room, &closure);
    assert_eq!(plausible_evals.len(), 3);
    assert!(
        plausible_evals
            .iter()
            .all(|&(_, st)| st == AxiomEvalStatus::MissingProperty)
    );
}

/// Проверяет возврат `None` из `evaluate_axiom`, когда экземпляр вне `scope` (класс или роли).
#[test]
fn axiom_library_evaluate_axiom_respects_scope_classes_and_roles() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph.root_class_id(UpperRootKind::Wall).unwrap();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let ext = graph.root_role_id(UpperRoleKind::External).unwrap();
    let fire = graph.root_role_id(UpperRoleKind::FireBarrier).unwrap();
    let sub_ext = graph
        .add_role(
            "CurtainWallRole",
            "Навесной фасад",
            vec![ext],
            OntologyScope::for_class(wall),
        )
        .unwrap();
    let sp = graph.standard_props().unwrap();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();

    let axiom = OntologyAxiom {
        id: "custom.ext_wall_thick".to_owned(),
        layer: AxiomLayer::Hard,
        scope: OntologyScope {
            include_classes: vec![wall],
            exclude_classes: Vec::new(),
            include_subclasses: true,
            required_roles: vec![ext],
            excluded_roles: vec![fire],
        },
        expr: AxiomExpr::PropBound {
            prop: sp.thickness,
            min: Some(RationalBound::inclusive(rat(1, 5))),
            max: None,
        },
        description_ru: "Наружная не-пожарная стена >= 0.2 м.".to_owned(),
    };

    // Другой класс (`Door`) -> `None`.
    let door_obj = snapshot(
        door,
        vec![ext],
        [(sp.thickness, PropertyValue::Rational(rat(1, 10)))],
    );
    assert_eq!(
        AxiomLibrary::evaluate_axiom(&axiom, &door_obj, &closure),
        None
    );

    // Нет требуемой роли `External` -> `None`.
    let plain_wall = snapshot(
        wall,
        Vec::new(),
        [(sp.thickness, PropertyValue::Rational(rat(1, 10)))],
    );
    assert_eq!(
        AxiomLibrary::evaluate_axiom(&axiom, &plain_wall, &closure),
        None
    );

    // Есть исключённая роль `FireBarrier` -> `None`.
    let fire_wall = snapshot(
        wall,
        vec![ext, fire],
        [(sp.thickness, PropertyValue::Rational(rat(1, 10)))],
    );
    assert_eq!(
        AxiomLibrary::evaluate_axiom(&axiom, &fire_wall, &closure),
        None
    );

    // Подроль `CurtainWallRole` удовлетворяет `required_roles: [External]` -> `Some(Violated)`.
    let sub_wall = snapshot(
        wall,
        vec![sub_ext],
        [(sp.thickness, PropertyValue::Rational(rat(1, 10)))],
    );
    assert_eq!(
        AxiomLibrary::evaluate_axiom(&axiom, &sub_wall, &closure),
        Some(AxiomEvalStatus::Violated)
    );
}

/// Проверяет выявление невыполнимого гибридного класса через `AxiomExpr::DisjointClasses`.
#[test]
fn axiom_library_disjoint_classes_detects_unsatisfiable_hybrid() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let door = graph.root_class_id(UpperRootKind::Door).unwrap();
    let window = graph.root_class_id(UpperRootKind::Window).unwrap();

    let hybrid = graph
        .add_class(
            "DoorWindow",
            "Гибрид двери и окна",
            UpperRootKind::Door,
            Some(door),
            false,
        )
        .unwrap();
    graph.add_parent_edge(hybrid, window, false).unwrap();

    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let inst = snapshot(hybrid, Vec::new(), []);

    assert_eq!(
        AxiomLibrary::evaluate_expr(&AxiomExpr::DisjointClasses(door, window), &inst, &closure),
        AxiomEvalStatus::Violated
    );
    assert!(!lib.is_hard_consistent(&inst, &closure));
}

/// Проверяет все 6 операторов `AxiomCmpOp`, границы `RationalBound` и обработку разных типов `PropertyValue`.
#[test]
fn axiom_library_comparison_operators_bounds_and_value_types() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let (p1, p2, p3) = (PropId(100), PropId(101), PropId(102));

    let inst = snapshot(
        space,
        Vec::new(),
        [
            (p1, PropertyValue::Rational(rat(3, 2))),
            (p2, PropertyValue::Int(2)),
            (p3, PropertyValue::Rational(rat(3, 2))),
        ],
    );

    // 3/2 < 2 (`Rational` vs `Int`).
    let ops_lt = [
        (AxiomCmpOp::Eq, AxiomEvalStatus::Violated),
        (AxiomCmpOp::Ne, AxiomEvalStatus::Satisfied),
        (AxiomCmpOp::Lt, AxiomEvalStatus::Satisfied),
        (AxiomCmpOp::Le, AxiomEvalStatus::Satisfied),
        (AxiomCmpOp::Gt, AxiomEvalStatus::Violated),
        (AxiomCmpOp::Ge, AxiomEvalStatus::Violated),
    ];
    for (op, expected) in ops_lt {
        let expr = AxiomExpr::PropComparison {
            left: p1,
            op,
            right: p2,
        };
        assert_eq!(
            AxiomLibrary::evaluate_expr(&expr, &inst, &closure),
            expected
        );
    }

    // 3/2 == 3/2.
    let ops_eq = [
        (AxiomCmpOp::Eq, AxiomEvalStatus::Satisfied),
        (AxiomCmpOp::Ne, AxiomEvalStatus::Violated),
        (AxiomCmpOp::Lt, AxiomEvalStatus::Violated),
        (AxiomCmpOp::Le, AxiomEvalStatus::Satisfied),
        (AxiomCmpOp::Gt, AxiomEvalStatus::Violated),
        (AxiomCmpOp::Ge, AxiomEvalStatus::Satisfied),
    ];
    for (op, expected) in ops_eq {
        let expr = AxiomExpr::PropComparison {
            left: p1,
            op,
            right: p3,
        };
        assert_eq!(
            AxiomLibrary::evaluate_expr(&expr, &inst, &closure),
            expected
        );
    }

    // Строгие и нестрогие границы `RationalBound` на точной точке `3/2`.
    let b_inc = RationalBound::inclusive(rat(3, 2));
    let b_exc = RationalBound::exclusive(rat(3, 2));
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropBound {
                prop: p1,
                min: Some(b_inc.clone()),
                max: Some(b_inc)
            },
            &inst,
            &closure,
        ),
        AxiomEvalStatus::Satisfied
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropBound {
                prop: p1,
                min: Some(b_exc.clone()),
                max: None
            },
            &inst,
            &closure,
        ),
        AxiomEvalStatus::Violated
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropBound {
                prop: p1,
                min: None,
                max: Some(b_exc)
            },
            &inst,
            &closure,
        ),
        AxiomEvalStatus::Violated
    );

    // Сравнение дат, булевых, строк и несовместимых типов.
    let typed = snapshot(
        space,
        Vec::new(),
        [
            (
                PropId(1),
                PropertyValue::Date(NormDate::new(2025, 1, 1).unwrap()),
            ),
            (
                PropId(2),
                PropertyValue::Date(NormDate::new(2026, 1, 1).unwrap()),
            ),
            (PropId(3), PropertyValue::Bool(true)),
            (PropId(4), PropertyValue::Bool(false)),
            (PropId(5), PropertyValue::String("A".to_owned())),
            (PropId(6), PropertyValue::Enum("A".to_owned())),
        ],
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropComparison {
                left: PropId(1),
                op: AxiomCmpOp::Lt,
                right: PropId(2)
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::Satisfied
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropComparison {
                left: PropId(3),
                op: AxiomCmpOp::Ne,
                right: PropId(4)
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::Satisfied
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropComparison {
                left: PropId(5),
                op: AxiomCmpOp::Eq,
                right: PropId(6)
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::Satisfied
    );
    // Несовместимые типы (`Date` vs `Bool`) -> `Violated`; нечисловой тип в `PropBound`/`IntBound` -> `Violated`.
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropComparison {
                left: PropId(1),
                op: AxiomCmpOp::Eq,
                right: PropId(3)
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::Violated
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropBound {
                prop: PropId(5),
                min: None,
                max: None
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::Violated
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::IntBound {
                prop: PropId(5),
                min: Some(0),
                max: Some(10)
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::Violated
    );
    // Отсутствующее свойство в `PropComparison` -> `MissingProperty`.
    assert_eq!(
        AxiomLibrary::evaluate_expr(
            &AxiomExpr::PropComparison {
                left: PropId(1),
                op: AxiomCmpOp::Eq,
                right: PropId(999)
            },
            &typed,
            &closure,
        ),
        AxiomEvalStatus::MissingProperty
    );
}

/// Проверяет полную таблицу истинности строгой трёхзначной логики Клини `K_3` (`Not`, `And`, `Or`, `Implies`).
#[test]
fn axiom_library_k3_complete_truth_table() {
    use AxiomEvalStatus::{MissingProperty as M, Satisfied as S, Violated as V};

    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let (p_ok, p_bad, p_miss) = (PropId(1), PropId(2), PropId(3));

    let inst = snapshot(
        space,
        Vec::new(),
        [
            (p_ok, PropertyValue::Int(10)),
            (p_bad, PropertyValue::Int(-10)),
        ],
    );
    let expr_for = |st: AxiomEvalStatus| match st {
        S => AxiomExpr::IntBound {
            prop: p_ok,
            min: Some(0),
            max: None,
        },
        V => AxiomExpr::IntBound {
            prop: p_bad,
            min: Some(0),
            max: None,
        },
        M => AxiomExpr::IntBound {
            prop: p_miss,
            min: Some(0),
            max: None,
        },
    };

    // Проверка базовых атомов и `Not`.
    for (st, expected_not) in [(S, V), (V, S), (M, M)] {
        assert_eq!(
            AxiomLibrary::evaluate_expr(&expr_for(st), &inst, &closure),
            st
        );
        assert_eq!(
            AxiomLibrary::evaluate_expr(&AxiomExpr::Not(Box::new(expr_for(st))), &inst, &closure),
            expected_not
        );
    }

    // Пустые списки `And([]) == Satisfied`, `Or([]) == Violated`.
    assert_eq!(
        AxiomLibrary::evaluate_expr(&AxiomExpr::And(Vec::new()), &inst, &closure),
        S
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(&AxiomExpr::Or(Vec::new()), &inst, &closure),
        V
    );

    // Полная 3x3 таблица `And`.
    let and_table = [
        (S, S, S),
        (S, V, V),
        (S, M, M),
        (V, S, V),
        (V, V, V),
        (V, M, V),
        (M, S, M),
        (M, V, V),
        (M, M, M),
    ];
    for (a, b, expected) in and_table {
        let expr = AxiomExpr::And(vec![expr_for(a), expr_for(b)]);
        assert_eq!(
            AxiomLibrary::evaluate_expr(&expr, &inst, &closure),
            expected,
            "And({a:?}, {b:?})"
        );
    }

    // Полная 3x3 таблица `Or`.
    let or_table = [
        (S, S, S),
        (S, V, S),
        (S, M, S),
        (V, S, S),
        (V, V, V),
        (V, M, M),
        (M, S, S),
        (M, V, M),
        (M, M, M),
    ];
    for (a, b, expected) in or_table {
        let expr = AxiomExpr::Or(vec![expr_for(a), expr_for(b)]);
        assert_eq!(
            AxiomLibrary::evaluate_expr(&expr, &inst, &closure),
            expected,
            "Or({a:?}, {b:?})"
        );
    }

    // Полная 3x3 таблица `Implies(a, b)` и тождество `Implies(a, b) == Or(Not(a), b)`.
    let implies_table = [
        (S, S, S),
        (S, V, V),
        (S, M, M),
        (V, S, S),
        (V, V, S),
        (V, M, S),
        (M, S, S),
        (M, V, M),
        (M, M, M),
    ];
    for (a, b, expected) in implies_table {
        let imp = AxiomExpr::Implies {
            condition: Box::new(expr_for(a)),
            consequence: Box::new(expr_for(b)),
        };
        let desugared = AxiomExpr::Or(vec![AxiomExpr::Not(Box::new(expr_for(a))), expr_for(b)]);
        let imp_val = AxiomLibrary::evaluate_expr(&imp, &inst, &closure);
        let or_val = AxiomLibrary::evaluate_expr(&desugared, &inst, &closure);
        assert_eq!(imp_val, expected, "Implies({a:?}, {b:?})");
        assert_eq!(imp_val, or_val, "Implies({a:?}, {b:?}) != Or(Not(a), b)");
    }
}

/// Проверяет составную доменную импликацию с `InClass`, `HasRole`, `PropBound` и `IntBound`.
#[test]
fn axiom_library_custom_implies_with_in_class_and_has_role() {
    let graph = OntologyGraph::with_upper_ontology();
    let closure = OntologyClosure::build_from_graph(&graph).unwrap();
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let stairwell = graph.root_class_id(UpperRootKind::Stairwell).unwrap();
    let escape = graph.root_role_id(UpperRoleKind::EscapeRoute).unwrap();
    let sp = graph.standard_props().unwrap();

    // `InClass(Space) && HasRole(EscapeRoute) => clear_width >= 1.2`.
    let expr = AxiomExpr::Implies {
        condition: Box::new(AxiomExpr::And(vec![
            AxiomExpr::InClass(space),
            AxiomExpr::HasRole(escape),
        ])),
        consequence: Box::new(AxiomExpr::PropBound {
            prop: sp.clear_width,
            min: Some(RationalBound::inclusive(rat(6, 5))),
            max: None,
        }),
    };

    // Посылка ложна (нет роли `EscapeRoute`) -> `Satisfied` даже при отсутствии `clear_width`.
    let normal_space = snapshot(space, Vec::new(), []);
    assert_eq!(
        AxiomLibrary::evaluate_expr(&expr, &normal_space, &closure),
        AxiomEvalStatus::Satisfied
    );

    // `Stairwell` является подклассом `Space` + роль `EscapeRoute`: ширина 1.3 м -> `Satisfied`.
    let wide_stair = snapshot(
        stairwell,
        vec![escape],
        [(sp.clear_width, PropertyValue::Rational(rat(13, 10)))],
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(&expr, &wide_stair, &closure),
        AxiomEvalStatus::Satisfied
    );

    // Узкий эвакуационный путь (0.9 м) -> `Violated`.
    let narrow_stair = snapshot(
        stairwell,
        vec![escape],
        [(sp.clear_width, PropertyValue::Rational(rat(9, 10)))],
    );
    assert_eq!(
        AxiomLibrary::evaluate_expr(&expr, &narrow_stair, &closure),
        AxiomEvalStatus::Violated
    );

    // Роль есть, но `clear_width` отсутствует -> `MissingProperty`.
    let unknown_stair = snapshot(stairwell, vec![escape], []);
    assert_eq!(
        AxiomLibrary::evaluate_expr(&expr, &unknown_stair, &closure),
        AxiomEvalStatus::MissingProperty
    );
}

/// Проверяет `serde_json` round-trip и `schemars::schema_for!` для `AxiomLibrary` и всех типов аксиом.
#[test]
fn axiom_library_serde_json_roundtrip_and_schemars() {
    let graph = OntologyGraph::with_upper_ontology();
    let mut lib = AxiomLibrary::with_standard_building_axioms(&graph);
    let space = graph.root_class_id(UpperRootKind::Space).unwrap();
    let escape = graph.root_role_id(UpperRoleKind::EscapeRoute).unwrap();
    let sp = graph.standard_props().unwrap();

    // Добавляем кастомную аксиому, покрывающую `Implies`, `Or`, `InClass`, `HasRole`, `Not`.
    lib.add_axiom(OntologyAxiom {
        id: "custom.serde.all_variants".to_owned(),
        layer: AxiomLayer::Hard,
        scope: OntologyScope::for_class(space),
        expr: AxiomExpr::Implies {
            condition: Box::new(AxiomExpr::Or(vec![
                AxiomExpr::InClass(space),
                AxiomExpr::HasRole(escape),
            ])),
            consequence: Box::new(AxiomExpr::Not(Box::new(AxiomExpr::PropComparison {
                left: sp.net_area,
                op: AxiomCmpOp::Gt,
                right: sp.gross_area,
            }))),
        },
        description_ru: "Синтетическая аксиома для проверки всех вариантов AST.".to_owned(),
    });

    let json = serde_json::to_string(&lib).unwrap();
    let decoded: AxiomLibrary = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, lib);

    // Проверяем round-trip статусов оценки.
    for st in [
        AxiomEvalStatus::Satisfied,
        AxiomEvalStatus::Violated,
        AxiomEvalStatus::MissingProperty,
    ] {
        let s = serde_json::to_string(&st).unwrap();
        assert_eq!(serde_json::from_str::<AxiomEvalStatus>(&s).unwrap(), st);
    }

    // Генерация JSON Schema для `AxiomLibrary` и всех публичных типов модуля `axioms`.
    assert_schema_has_properties::<AxiomLibrary>(&["axioms"]);
    assert_schema_has_properties::<OntologyAxiom>(&[
        "id",
        "layer",
        "scope",
        "expr",
        "description_ru",
    ]);
    assert_schema_has_properties::<RationalBound>(&["value", "inclusive"]);

    for schema_val in [
        serde_json::to_value(schema_for!(AxiomLayer)).unwrap(),
        serde_json::to_value(schema_for!(AxiomCmpOp)).unwrap(),
        serde_json::to_value(schema_for!(AxiomExpr)).unwrap(),
        serde_json::to_value(schema_for!(AxiomEvalStatus)).unwrap(),
    ] {
        assert!(schema_val.is_object());
    }
}

// =================================================================================================
// 7. Property-based тесты (`proptest`): случайные DAG (20–80 узлов), эквивалентность, циклы, ромбы
// =================================================================================================

proptest! {
    /// Свойство: на случайном DAG из 20–80 узлов `OntologyClosure` удовлетворяет рефлексивности,
    /// транзитивности, симметрии `ancestors <-> descendants`, `is_subclass_of` и `resolve_scope`.
    #[test]
    fn prop_random_dag_20_to_80_nodes_closure_invariants(
        n in 20usize..=80usize,
        edge_permille in 40u32..=220u32,
        seed in any::<u64>(),
        include_subclasses in any::<bool>(),
    ) {
        let (graph, ids, reach) = build_random_dag(n, edge_permille, seed);
        let closure = graph
            .build_closure()
            .expect("ацикличный случайный DAG обязан строиться без ошибок");
        prop_assert_eq!(closure.active_class_ids().len(), n);

        // Проверка рефлексивности, `is_subclass_of`, точного совпадения с эталоном `reach` и симметрии.
        for (u, &src_id) in ids.iter().enumerate() {
            prop_assert!(closure.is_subclass_of(src_id, src_id));
            let anc = closure.ancestors_of(src_id).expect("активный узел обязан иметь предков");
            let desc = closure.descendants_of(src_id).expect("активный узел обязан иметь потомков");
            prop_assert!(anc.contains(src_id.0));
            prop_assert!(desc.contains(src_id.0));

            for (v, &dst_id) in ids.iter().enumerate() {
                let expected = reach[u][v];
                prop_assert_eq!(closure.is_subclass_of(src_id, dst_id), expected);
                prop_assert_eq!(anc.contains(dst_id.0), expected);
                let desc_dst = closure.descendants_of(dst_id).expect("активный узел обязан иметь потомков");
                prop_assert_eq!(desc_dst.contains(src_id.0), expected);
            }
        }

        // Проверка `resolve_scope` с произвольными `include_classes` и `exclude_classes`.
        let mut rng = SplitRng::new(seed ^ 0xA5A5_5A5A_1234_5678);
        let picked_inc: Vec<usize> = (0..4).map(|_| rng.next_usize(n)).collect();
        let dropped_exc: Vec<usize> = (0..2).map(|_| rng.next_usize(n)).collect();
        let scope = OntologyScope {
            include_classes: picked_inc.iter().map(|&i| ids[i]).collect(),
            exclude_classes: dropped_exc.iter().map(|&i| ids[i]).collect(),
            include_subclasses,
            required_roles: Vec::new(),
            excluded_roles: Vec::new(),
        };
        let resolved = closure.resolve_scope(&scope);

        let mut expected_bm = RoaringBitmap::new();
        for (u, &cls_id) in ids.iter().enumerate() {
            let included = if include_subclasses {
                picked_inc.iter().any(|&root| reach[u][root])
            } else {
                picked_inc.contains(&u)
            };
            let excluded = if include_subclasses {
                dropped_exc.iter().any(|&root| reach[u][root])
            } else {
                dropped_exc.contains(&u)
            };
            if included && !excluded {
                expected_bm.insert(cls_id.0);
            }
        }
        prop_assert_eq!(resolved, expected_bm);
    }

    /// Свойство: добавление эквивалентностей внутри одного уровня случайного DAG разделяет
    /// предков и потомков между эквивалентными узлами и сохраняет глобальную симметрию.
    #[test]
    fn prop_random_dag_with_equivalences_preserves_symmetry(
        layers in 4usize..=6usize,
        per_layer in 5usize..=8usize,
        seed in any::<u64>(),
    ) {
        let mut rng = SplitRng::new(seed);
        let total = layers * per_layer;
        let ids: Vec<ClassId> = (0..total)
            .map(|i| ClassId(u32::try_from(i + 1).expect("индекс помещается в u32")))
            .collect();

        let mut graph = OntologyGraph::empty();
        for layer in 0..layers {
            for offset in 0..per_layer {
                let u = layer * per_layer + offset;
                let mut parents = Vec::new();
                if layer > 0 {
                    let prev_count = layer * per_layer;
                    for &parent in &ids[..prev_count] {
                        if rng.next_u64() % 100 < 20 {
                            let is_primary = parents.is_empty();
                            parents.push(ParentEdge { parent, is_primary });
                        }
                    }
                }
                graph.add_class_unchecked(raw_class(ids[u], format!("eq_cls_{u}"), parents));
            }
        }

        // Объединяем по 1–2 пары узлов внутри каждого уровня (гарантированно без циклов).
        let mut eq_pairs = Vec::new();
        for layer in 0..layers {
            let base = layer * per_layer;
            let a = ids[base + rng.next_usize(per_layer)];
            let b = ids[base + rng.next_usize(per_layer)];
            if a != b {
                graph.add_equivalent_classes(a, b).unwrap();
                eq_pairs.push((a, b));
            }
        }

        let closure = graph.build_closure().expect("слоистый DAG с эквивалентностью ацикличен");
        for &(a, b) in &eq_pairs {
            prop_assert!(closure.is_subclass_of(a, b));
            prop_assert!(closure.is_subclass_of(b, a));
            prop_assert_eq!(closure.ancestors_of(a), closure.ancestors_of(b));
            prop_assert_eq!(closure.descendants_of(a), closure.descendants_of(b));
        }

        for &u in &ids {
            let anc_u = closure.ancestors_of(u).unwrap();
            for &v in &ids {
                let desc_v = closure.descendants_of(v).unwrap();
                prop_assert_eq!(anc_u.contains(v.0), desc_v.contains(u.0));
            }
        }
    }

    /// Свойство: добавление обратного ребра `ancestor -> descendant` в любой случайный DAG
    /// гарантированно вызывает `Err(OntologyError::CycleDetected(_))`.
    #[test]
    fn prop_random_dag_back_edge_always_triggers_cycle_detected(
        n in 20usize..=50usize,
        seed in any::<u64>(),
    ) {
        let (mut graph, ids, reach) = build_random_dag(n, 140, seed);
        // Гарантируем хотя бы одно направленное ребро `ids[1] -> ids[0]`, если граф оказался пустым.
        let mut target_pair = None;
        for u in 1..n {
            for v in 0..u {
                if reach[u][v] {
                    target_pair = Some((ids[u], ids[v]));
                    break;
                }
            }
            if target_pair.is_some() {
                break;
            }
        }
        let (desc, anc) = target_pair.unwrap_or_else(|| {
            graph
                .add_parent_edge_unchecked(
                    ids[1],
                    ParentEdge { parent: ids[0], is_primary: true },
                )
                .unwrap();
            (ids[1], ids[0])
        });

        graph
            .add_parent_edge_unchecked(anc, ParentEdge { parent: desc, is_primary: false })
            .unwrap();
        prop_assert!(matches!(graph.build_closure(), Err(OntologyError::CycleDetected(_))));
    }

    /// Свойство: `effective_properties` на ромбе детерминировано при согласованных свойствах
    /// (независимо от порядка добавления вторичных родителей) и ловит конфликты `default_value`.
    #[test]
    fn prop_effective_properties_diamond_determinism_and_conflict(
        prop_count in 3usize..=8usize,
        val_left in -100i64..=100i64,
        val_right in -100i64..=100i64,
        reverse_parents in any::<bool>(),
    ) {
        let build = |rev: bool, left_v: i64, right_v: i64| {
            let mut g = OntologyGraph::empty();
            let root = g.add_class("Root", "Корень", UpperRootKind::Space, None, false).unwrap();
            let p_main = g.add_class("Main", "Основной", UpperRootKind::Space, Some(root), false).unwrap();
            let left_branch = g.add_class("BranchA", "Ветка A", UpperRootKind::Space, Some(root), false).unwrap();
            let right_branch = g.add_class("BranchB", "Ветка B", UpperRootKind::Space, Some(root), false).unwrap();
            let bottom = g.add_class("Bottom", "Низ", UpperRootKind::Space, Some(p_main), false).unwrap();
            if rev {
                g.add_parent_edge(bottom, right_branch, false).unwrap();
                g.add_parent_edge(bottom, left_branch, false).unwrap();
            } else {
                g.add_parent_edge(bottom, left_branch, false).unwrap();
                g.add_parent_edge(bottom, right_branch, false).unwrap();
            }

            let mut props = Vec::new();
            for idx in 0..prop_count {
                let pid = g
                    .add_property(
                        format!("p_{idx}"),
                        format!("Свойство {idx}"),
                        PropertyType::ScalarInt,
                        None,
                        JurisdictionProfile::Global,
                        Some(root),
                    )
                    .unwrap();
                props.push(pid);
            }
            // Свойство `0` переопределяется на обеих ветках (согласовано или конфликтно).
            g.class_mut(left_branch).unwrap().own_properties.push(ClassPropertyBinding {
                prop_id: props[0],
                required: false,
                default_value: Some(PropertyValue::Int(left_v)),
                override_type_constraint: None,
            });
            g.class_mut(right_branch).unwrap().own_properties.push(ClassPropertyBinding {
                prop_id: props[0],
                required: false,
                default_value: Some(PropertyValue::Int(right_v)),
                override_type_constraint: None,
            });
            // Остальные свойства разбросаны по `root`, `left_branch`, `right_branch`.
            for (idx, &pid) in props.iter().enumerate().skip(1) {
                let owner = match idx % 3 {
                    0 => root,
                    1 => left_branch,
                    _ => right_branch,
                };
                g.class_mut(owner).unwrap().own_properties.push(ClassPropertyBinding {
                    prop_id: pid,
                    required: false,
                    default_value: Some(PropertyValue::Int(i64::try_from(idx).unwrap())),
                    override_type_constraint: None,
                });
            }
            (g, bottom, props)
        };

        let (g_normal, b_normal, props) = build(false, val_left, val_right);
        let (g_swapped, b_swapped, _) = build(reverse_parents, val_left, val_right);

        if val_left == val_right {
            let eff_normal = g_normal.effective_properties(b_normal).expect("согласованный ромб валиден");
            let eff_swapped = g_swapped.effective_properties(b_swapped).expect("согласованный ромб валиден");
            prop_assert_eq!(eff_normal.len(), prop_count);
            // Порядок свойств всегда строго отсортирован по `PropId` и не зависит от порядка добавления родителей.
            let ids_normal: Vec<PropId> = eff_normal.iter().map(|ip| ip.binding.prop_id).collect();
            let ids_swapped: Vec<PropId> = eff_swapped.iter().map(|ip| ip.binding.prop_id).collect();
            let sorted: BTreeSet<PropId> = props.iter().copied().collect();
            let expected_ids: Vec<PropId> = sorted.into_iter().collect();
            prop_assert_eq!(&ids_normal, &expected_ids);
            prop_assert_eq!(&ids_swapped, &expected_ids);
            prop_assert_eq!(eff_normal, eff_swapped);
        } else {
            let is_conflict = matches!(
                g_normal.effective_properties(b_normal),
                Err(OntologyError::DiamondPropertyConflict { class_id, prop_id, .. })
                    if class_id == b_normal && prop_id == props[0]
            );
            prop_assert!(is_conflict);
            // После явного переопределения на `bottom` конфликт обязан исчезнуть.
            let mut g_fixed = g_normal;
            g_fixed.class_mut(b_normal).unwrap().own_properties.push(ClassPropertyBinding {
                prop_id: props[0],
                required: true,
                default_value: Some(PropertyValue::Int(0)),
                override_type_constraint: None,
            });
            let resolved = g_fixed.effective_properties(b_normal).expect("переопределение снимает конфликт");
            prop_assert_eq!(resolved[0].source_class, b_normal);
        }
    }
}
