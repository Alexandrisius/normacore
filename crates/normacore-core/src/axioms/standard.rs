//! Стандартная двухслойная библиотека строительных аксиом по `Upper Ontology`.
//! Определяет `AxiomLibrary::with_standard_building_axioms` и хелперы ограничений `C_hard`/`C_plausible`.

use std::num::NonZeroI128;

use crate::ids::{ClassId, PropId};
use crate::math::ExactRational;
use crate::math::rational::gcd_u128;
use crate::ontology::{OntologyGraph, OntologyScope, UpperRoleKind, UpperRootKind};

use super::{AxiomCmpOp, AxiomExpr, AxiomLayer, AxiomLibrary, OntologyAxiom, RationalBound};

/// Преобразует положительную константу в `NonZeroI128` на этапе компиляции.
const fn nz_pos(value: i128) -> NonZeroI128 {
    match NonZeroI128::new(value) {
        Some(v) => v,
        None => NonZeroI128::MAX,
    }
}

/// Ненулевой знаменатель `2` для нижней границы площади (`0.5 м²`).
const DEN_2: NonZeroI128 = nz_pos(2);
/// Ненулевой знаменатель `5` для нижней границы высоты помещения (`1.8 м`).
const DEN_5: NonZeroI128 = nz_pos(5);
/// Ненулевой знаменатель `10` для нижней границы ширины проёмов (`0.3 м`).
const DEN_10: NonZeroI128 = nz_pos(10);
/// Ненулевой знаменатель `200` для нижней границы толщины ограждений (`0.005 м`).
const DEN_200: NonZeroI128 = nz_pos(200);

/// Статическая проверка знаменателей и взаимной простоты константных дробей `C_plausible`.
const _: () = {
    assert!(DEN_2.get() == 2 && gcd_u128(1, 2) == 1);
    assert!(DEN_5.get() == 5 && gcd_u128(9, 5) == 1);
    assert!(DEN_10.get() == 10 && gcd_u128(3, 10) == 1);
    assert!(DEN_200.get() == 200 && gcd_u128(1, 200) == 1);
};

impl AxiomLibrary {
    /// Формирует стандартную двухслойную библиотеку строительных аксиом по `Upper Ontology`.
    #[must_use]
    pub fn with_standard_building_axioms(graph: &OntologyGraph) -> Self {
        use AxiomLayer::{Hard as H, Plausible as P};
        use UpperRootKind as R;

        let mut lib = Self::new();
        let Some(p) = graph.standard_props() else {
            return lib;
        };

        // Группы корневых классов и псевдонимы стандартных свойств.
        let (sp, fl): (&[R], &[R]) = (&[R::Space], &[R::Space, R::Level]);
        let op: &[R] = &[R::Opening, R::Door, R::Window];
        let (env, pe): (&[R], &[R]) = (&[R::EnvelopeElement], &[R::PhysicalEntity]);
        let (ar, na, ga, ch) = (p.area, p.net_area, p.gross_area, p.ceiling_height);
        let (cw, ow, th, ln) = (p.clear_width, p.opening_width, p.thickness, p.length);
        let floor = AxiomExpr::IntBound {
            prop: p.floor_index,
            min: Some(-10),
            max: Some(150),
        };

        // Жёсткие физические аксиомы `C_hard` (суффикс дополняется префиксом слоя).
        let hard_specs = [
            (sp, "space.area_pos", pos(ar), "Площадь > 0."),
            (sp, "space.net_area_pos", pos(na), "Чистая площадь > 0."),
            (sp, "space.gross_area_pos", pos(ga), "Общая площадь > 0."),
            (sp, "space.net_le_gross", le(na, ga), "Чистая <= общей."),
            (
                sp,
                "space.ceiling_height_pos",
                pos(ch),
                "Высота в свету > 0.",
            ),
            (
                op,
                "opening.clear_width_pos",
                pos(cw),
                "Ширина в свету > 0.",
            ),
            (
                op,
                "opening.opening_width_pos",
                pos(ow),
                "Ширина проёма > 0.",
            ),
            (
                op,
                "opening.clear_le_opening",
                le(cw, ow),
                "В свету <= проёма.",
            ),
            (env, "envelope.thickness_pos", pos(th), "Толщина > 0."),
            (pe, "physical.length_pos", pos(ln), "Длина > 0."),
        ];
        for (roots, suffix, expr, desc) in hard_specs {
            push_layered(&mut lib, graph, roots, suffix, H, expr, desc);
        }

        // Профили правдоподобия `C_plausible` для отсечения вырожденных моделей Z3.
        let plausible_specs = [
            (
                sp,
                "space.area_range",
                rng(ar, reduced_rat(1, DEN_2), 100_000),
                "Площадь [0.5, 1e5].",
            ),
            (
                sp,
                "space.ceiling_height_range",
                rng(ch, reduced_rat(9, DEN_5), 30),
                "Высота [1.8, 30].",
            ),
            (fl, "space.floor_index_range", floor, "Этаж [-10, 150]."),
            (
                op,
                "opening.clear_width_range",
                rng(cw, reduced_rat(3, DEN_10), 20),
                "В свету [0.3, 20].",
            ),
            (
                op,
                "opening.opening_width_range",
                rng(ow, reduced_rat(3, DEN_10), 25),
                "Проём [0.3, 25].",
            ),
            (
                env,
                "envelope.thickness_range",
                rng(th, reduced_rat(1, DEN_200), 5),
                "Толщ. [0.005, 5].",
            ),
        ];
        for (roots, suffix, expr, desc) in plausible_specs {
            push_layered(&mut lib, graph, roots, suffix, P, expr, desc);
        }

        // Аксиомы несовместимости нормативных ролей и непересечения корневых классов.
        push_disjoint_axioms(&mut lib, graph, pe);
        lib
    }
}

/// Строит каноническое `ExactRational` из статически проверенной сокращённой дроби `num / den`.
const fn reduced_rat(num: i128, den: NonZeroI128) -> ExactRational {
    ExactRational::from_small_reduced_unchecked(num, den)
}

/// Строит выражение строгой положительности свойства (`prop > 0`).
const fn pos(prop: PropId) -> AxiomExpr {
    AxiomExpr::PropBound {
        prop,
        min: Some(RationalBound::exclusive(ExactRational::zero())),
        max: None,
    }
}

/// Строит выражение нестрогого интервала `[lo, hi]` в `ExactRational` без скрытых фолбэков.
const fn rng(prop: PropId, lo: ExactRational, hi: i64) -> AxiomExpr {
    AxiomExpr::PropBound {
        prop,
        min: Some(RationalBound::inclusive(lo)),
        max: Some(RationalBound::inclusive(ExactRational::from_i64(hi))),
    }
}

/// Строит выражение нестрогого сравнения двух свойств одного экземпляра (`left <= right`).
const fn le(left: PropId, right: PropId) -> AxiomExpr {
    AxiomExpr::PropComparison {
        left,
        op: AxiomCmpOp::Le,
        right,
    }
}

/// Добавляет аксиому со стандартным префиксом слоя (`hard.` / `plausible.`) при наличии корней.
fn push_layered(
    lib: &mut AxiomLibrary,
    graph: &OntologyGraph,
    roots: &[UpperRootKind],
    suffix: &str,
    layer: AxiomLayer,
    expr: AxiomExpr,
    desc: &str,
) {
    let prefix = match layer {
        AxiomLayer::Hard => "hard",
        AxiomLayer::Plausible => "plausible",
    };
    let ids: Vec<ClassId> = roots
        .iter()
        .filter_map(|&r| graph.root_class_id(r))
        .collect();
    if !ids.is_empty() {
        lib.add_axiom(OntologyAxiom {
            id: format!("{prefix}.{suffix}"),
            layer,
            scope: OntologyScope::for_classes(ids),
            expr,
            description_ru: desc.to_owned(),
        });
    }
}

/// Добавляет жёсткие аксиомы взаимного исключения ролей и непересечения корневых классов.
fn push_disjoint_axioms(
    lib: &mut AxiomLibrary,
    graph: &OntologyGraph,
    role_scope: &[UpperRootKind],
) {
    for &(lr, rr) in UpperRoleKind::default_disjoint_pairs() {
        if let (Some(li), Some(ri)) = (graph.root_role_id(lr), graph.root_role_id(rr)) {
            let expr = AxiomExpr::Not(Box::new(AxiomExpr::And(vec![
                AxiomExpr::HasRole(li),
                AxiomExpr::HasRole(ri),
            ])));
            let suffix = format!("disjoint_role.{}.{}", lr.code(), rr.code());
            let desc = format!("Роли {} и {} несовместимы.", lr.code(), rr.code());
            push_layered(
                lib,
                graph,
                role_scope,
                &suffix,
                AxiomLayer::Hard,
                expr,
                &desc,
            );
        }
    }
    for &(lr, rr) in UpperRootKind::default_disjoint_pairs() {
        if let (Some(li), Some(ri)) = (graph.root_class_id(lr), graph.root_class_id(rr)) {
            let suffix = format!("disjoint.{}.{}", lr.code(), rr.code());
            let desc = format!("Классы {} и {} не пересекаются.", lr.code(), rr.code());
            let expr = AxiomExpr::DisjointClasses(li, ri);
            push_layered(
                lib,
                graph,
                &[lr, rr],
                &suffix,
                AxiomLayer::Hard,
                expr,
                &desc,
            );
        }
    }
}
