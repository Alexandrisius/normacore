//! Criterion-бенчмарк Closed-World `T-Box` валидатора (`TBoxValidator`) и построения
//! замыкания (`OntologyClosure`) на реалистичной синтетической онтологии из 100 000 классов.
//!
//! Оценивает соблюдение бюджета производительности Волны 1 (`< 200 мс` на 100 000 классов).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use normacore_core::{
    ClassDefinition, ClassId, ClassLifecycle, ClassMutability, ClassPropertyBinding, ExactRational,
    OntologyClosure, OntologyGraph, ParentEdge, PropertyValue, TBoxValidator, UpperRootKind,
};

/// Целевое количество активных классов в синтетической онтологии бенчмарка.
const TARGET_CLASS_COUNT: usize = 100_000;

/// Десять независимых физических корней `UpperRootKind` (с встроенными `DisjointWith` парами).
const BRANCH_ROOTS: [UpperRootKind; 10] = [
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

/// Вставляет синтетический класс в `OntologyGraph` с плотным `ClassId` без паник и `unwrap`.
fn push_synthetic_class(
    graph: &mut OntologyGraph,
    next_id: &mut u32,
    root: UpperRootKind,
    parents: Vec<ParentEdge>,
    is_abstract: bool,
    has_attached_rules: bool,
) -> ClassId {
    let raw_id = *next_id;
    *next_id = raw_id.saturating_add(1);
    let class_id = ClassId(raw_id);
    graph.add_class_unchecked(ClassDefinition {
        id: class_id,
        code: format!("BenchCls_{raw_id}"),
        label_ru: format!("Синтетический класс {raw_id}"),
        root,
        parents,
        own_properties: Vec::new(),
        disjoint_with: Vec::new(),
        equivalent_to: Vec::new(),
        external_uris: Vec::new(),
        mutability: ClassMutability::Extensible,
        lifecycle: ClassLifecycle::Active,
        is_abstract,
        has_attached_rules,
    });
    class_id
}

/// Генерирует детерминированный `T-Box` граф ровно на `TARGET_CLASS_COUNT` (100 000) классов
/// поверх `OntologyGraph::with_upper_ontology()`.
///
/// Топология: 10 ветвей глубиной 5–7 с полииерархией (абстрактные фасетные миксины),
/// 52 парами `DisjointWith` (42 встроенных корня + 10 доменных) и `has_attached_rules = true`
/// на нижних уровнях и листьях, без циклов, противоречий и избыточных рёбер.
/// Возвращает `(graph, safe_equiv_candidates)` — граф и листья одной безопасной подветки `level1[2]`,
/// гарантированно не пересекающей доменные пары `DisjointWith` (`level1[0] ⊥ level1[1]`).
fn build_synthetic_tbox_100k() -> (OntologyGraph, Vec<ClassId>) {
    let mut graph = OntologyGraph::with_upper_ontology();
    let thickness_prop = graph.standard_props().map(|p| p.thickness);
    let default_thickness = ExactRational::new(200, 1000)
        .ok()
        .map(PropertyValue::Rational);
    let mut next_id = graph
        .classes()
        .iter()
        .map(|cls| cls.id.0)
        .max()
        .map_or(0, |max_id| max_id.saturating_add(1));

    // Храним узлы уровня 4 вместе с метаданными ветки для равномерного дозаполнения уровня 5.
    let mut level4_pool: Vec<(UpperRootKind, ClassId, ClassId)> = Vec::with_capacity(80_000);
    let mut safe_equiv_candidates: Vec<ClassId> = Vec::with_capacity(64);

    for root_kind in BRANCH_ROOTS {
        let Some(root_id) = graph.root_class_id(root_kind) else {
            continue;
        };

        // Уровень 1: 10 абстрактных подклассов и 4 независимых абстрактных миксина под корнем ветки.
        let mut level1_nodes = Vec::with_capacity(10);
        for _ in 0..10usize {
            let node = push_synthetic_class(
                &mut graph,
                &mut next_id,
                root_kind,
                vec![ParentEdge {
                    parent: root_id,
                    is_primary: true,
                }],
                true,
                false,
            );
            level1_nodes.push(node);
        }

        let mut mixin_nodes = Vec::with_capacity(4);
        for m_idx in 0..4usize {
            let mixin = push_synthetic_class(
                &mut graph,
                &mut next_id,
                root_kind,
                vec![ParentEdge {
                    parent: root_id,
                    is_primary: true,
                }],
                true,
                false,
            );
            // Привязываем валидное свойство на первый миксин ветки, чтобы замерять `diamond_checks`/`value_checks`.
            if m_idx == 0
                && let Some(prop_id) = thickness_prop
            {
                let _ = graph.bind_class_property(
                    mixin,
                    ClassPropertyBinding {
                        prop_id,
                        required: false,
                        default_value: default_thickness.clone(),
                        override_type_constraint: None,
                    },
                );
            }
            mixin_nodes.push(mixin);
        }

        // Добавляем доменную пару `DisjointWith` между первыми двумя непересекающимися подветками.
        if let (Some(&first_branch), Some(&second_branch)) =
            (level1_nodes.first(), level1_nodes.get(1))
        {
            let _ = graph.add_disjoint_classes(first_branch, second_branch);
        }

        // Уровни 2–4: полииерархия на уровне 2 + разветвление до 8 000 узлов на ветку.
        for (l1_idx, &parent_l1) in level1_nodes.iter().enumerate() {
            for sub_idx in 0..10usize {
                let primary_mixin_idx = sub_idx % mixin_nodes.len();
                let alt_mixin_idx = (primary_mixin_idx + 1) % mixin_nodes.len();
                let mut l2_parents = Vec::with_capacity(2);
                l2_parents.push(ParentEdge {
                    parent: parent_l1,
                    is_primary: true,
                });
                if let Some(&mixin_id) = mixin_nodes.get(primary_mixin_idx) {
                    l2_parents.push(ParentEdge {
                        parent: mixin_id,
                        is_primary: false,
                    });
                }
                let node_l2 = push_synthetic_class(
                    &mut graph,
                    &mut next_id,
                    root_kind,
                    l2_parents,
                    false,
                    false,
                );

                let alt_mixin = mixin_nodes.get(alt_mixin_idx).copied().unwrap_or(root_id);
                for _ in 0..10usize {
                    let node_l3 = push_synthetic_class(
                        &mut graph,
                        &mut next_id,
                        root_kind,
                        vec![ParentEdge {
                            parent: node_l2,
                            is_primary: true,
                        }],
                        false,
                        false,
                    );
                    for _ in 0..8usize {
                        let node_l4 = push_synthetic_class(
                            &mut graph,
                            &mut next_id,
                            root_kind,
                            vec![ParentEdge {
                                parent: node_l3,
                                is_primary: true,
                            }],
                            false,
                            true,
                        );
                        if root_kind == UpperRootKind::Wall
                            && l1_idx == 2
                            && safe_equiv_candidates.len() < 40
                        {
                            safe_equiv_candidates.push(node_l4);
                        }
                        level4_pool.push((root_kind, node_l4, alt_mixin));
                    }
                }
            }
        }
    }

    // Уровень 5: добираем ровно до `TARGET_CLASS_COUNT` классов с дополнительным миксин-родителем.
    for (idx, &(root_kind, parent_l4, alt_mixin)) in level4_pool.iter().enumerate() {
        if graph.classes().len() >= TARGET_CLASS_COUNT {
            break;
        }
        let leaf = push_synthetic_class(
            &mut graph,
            &mut next_id,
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
        // Периодически задаём собственное свойство на листьях для реалистичной нагрузки.
        if idx % 20 == 0
            && let Some(prop_id) = thickness_prop
        {
            let _ = graph.bind_class_property(
                leaf,
                ClassPropertyBinding {
                    prop_id,
                    required: false,
                    default_value: default_thickness.clone(),
                    override_type_constraint: None,
                },
            );
        }
    }

    (graph, safe_equiv_candidates)
}

/// Замеряет полную валидацию `TBoxValidator::validate` (чистый граф и граф с `equivalent_to`)
/// и построение `OntologyClosure` на 100 000 классах.
fn bench_tbox_validator_100k(criterion: &mut Criterion) {
    let (graph, safe_equiv_candidates) = build_synthetic_tbox_100k();
    let mut graph_with_equiv = graph.clone();
    // Пары `equivalent_to` берутся строго внутри одной безопасной подветки `Wall::level1[2]`.
    for &[left, right] in safe_equiv_candidates.as_chunks::<2>().0 {
        let _ = graph_with_equiv.add_equivalent_classes(left, right);
    }
    // Проверяем валидность обоих графов до замеров без паник.
    if !TBoxValidator::validate(&graph).is_valid
        || !TBoxValidator::validate(&graph_with_equiv).is_valid
    {
        return;
    }

    let mut group = criterion.benchmark_group("tbox_validator");
    group.sample_size(10);

    group.bench_function("tbox_validate_100k_classes", |bencher| {
        bencher.iter(|| black_box(TBoxValidator::validate(black_box(&graph))));
    });

    group.bench_function("tbox_validate_100k_with_equivalents", |bencher| {
        bencher.iter(|| black_box(TBoxValidator::validate(black_box(&graph_with_equiv))));
    });

    group.bench_function("tbox_closure_100k_classes", |bencher| {
        bencher.iter(|| black_box(OntologyClosure::build_from_graph(black_box(&graph))));
    });

    group.finish();
}

criterion_group!(benches, bench_tbox_validator_100k);
criterion_main!(benches);
