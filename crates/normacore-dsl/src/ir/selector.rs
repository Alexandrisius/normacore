//! Индексированный селектор `RuleSelector` и атомарные предикаты для sound bitmap-pushdown.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::hash::BuildHasher;

use normacore_core::{
    ExactRational, OntologyGraph, OntologyScope, PhysicalQuantity as Pq, PropId,
    PropertyType as Pt, convert_exact,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::ir::rule::DerivedPropertyDef;
use crate::ir::scope::{RegulatoryScope, opt_scope, validated_ir};
use crate::ir::types::{
    IrValidationError as IrErr, LiteralValue as Lit, MAX_IN_SET_ITEMS, MAX_SELECTOR_PREDICATES,
    check_limit as lim, parse_json_bounded, validate_ontology_scope,
};

type IrRes<T = ()> = Result<T, IrErr>;

/// Оператор сравнения для индексации предикатов селектора.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SelectorCmpOp {
    /// Строго меньше (`<`).
    Lt,
    /// Меньше или равно (`<=`).
    Le,
    /// Строго больше (`>`).
    Gt,
    /// Больше или равно (`>=`).
    Ge,
}

validated_ir! {
    ren,
    /// Атомарный предикат контекста для sound `RoaringBitmap` pushdown (`normacore-engine`).
    pub enum SelectorPredicate {
        /// Свойство равно константе (`prop == val`).
        ("prop_eq", Eq) PropEq {
            /// Идентификатор свойства.
            prop: PropId,
            /// Ожидаемое значение.
            value: Lit,
        },
        /// Свойство не равно константе (`prop != val`).
        ("prop_neq", Neq) PropNeq {
            /// Идентификатор свойства.
            prop: PropId,
            /// Исключаемое значение.
            value: Lit,
        },
        /// Сравнение свойства с константой (`prop op val`).
        ("prop_cmp", Cmp) PropCmp {
            /// Идентификатор свойства.
            prop: PropId,
            /// Оператор сравнения.
            op: SelectorCmpOp,
            /// Пороговое значение.
            value: Lit,
        },
        /// Принадлежность свойства интервалу (`min <= prop <= max`).
        ("prop_range", Range) PropRange {
            /// Идентификатор свойства.
            prop: PropId,
            /// Нижняя граница диапазона.
            min: Lit,
            /// Верхняя граница диапазона.
            max: Lit,
            /// Включена ли нижняя граница.
            inclusive_min: bool,
            /// Включена ли верхняя граница.
            inclusive_max: bool,
        },
        /// Принадлежность свойства конечному множеству констант.
        ("prop_in", In) PropIn {
            /// Идентификатор свойства.
            prop: PropId,
            /// Допустимые значения.
            values: Vec<Lit>,
        },
        /// Булево свойство равно `expected`.
        ("prop_bool", Bool) PropBool {
            /// Идентификатор свойства.
            prop: PropId,
            /// Ожидаемое булево значение.
            expected: bool,
        },
    }
}

impl SelectorPredicate {
    /// Возвращает идентификатор свойства `PropId`, к которому обращается предикат.
    #[must_use]
    pub const fn prop_id(&self) -> PropId {
        match self {
            Self::PropEq { prop, .. }
            | Self::PropNeq { prop, .. }
            | Self::PropCmp { prop, .. }
            | Self::PropRange { prop, .. }
            | Self::PropIn { prop, .. }
            | Self::PropBool { prop, .. } => *prop,
        }
    }
    /// Проверяет лимиты, битность чисел и валидность литералов/границ предиката селектора.
    pub fn validate(&self) -> IrRes {
        match self {
            Self::PropEq { value: v, .. } | Self::PropNeq { value: v, .. } => v.validate(),
            Self::PropCmp { value: v, .. } => {
                v.validate()?;
                let ord = matches!(
                    v,
                    Lit::Int(_) | Lit::Rational(_) | Lit::Quantity { .. } | Lit::Date(_)
                );
                ord.then_some(())
                    .ok_or(IrErr::InvalidScope("PropCmp требует упорядоченный литерал"))
            }
            Self::PropRange {
                min: lo,
                max: hi,
                inclusive_min: a,
                inclusive_max: b,
                ..
            } => validate_literal_range(lo, hi, *a, *b),
            Self::PropIn { values: vs, .. } => {
                lim("selector_prop_in", vs.len(), MAX_IN_SET_ITEMS)?;
                vs.iter().try_for_each(Lit::validate)
            }
            Self::PropBool { .. } => Ok(()),
        }
    }
    /// Проверяет, безопасно ли индексировать данный предикат по типу свойства `vt` в CSC.
    #[must_use]
    pub(crate) fn is_sound_for_type(&self, vt: &Pt) -> bool {
        let bad = matches!(
            vt,
            Pt::FireRating | Pt::Range { .. } | Pt::Array { .. } | Pt::Struct { .. }
        );
        if !vt.has_valid_units() || bad || self.validate().is_err() {
            return false;
        }
        let ok = |lit, ord| lit_matches_csc(lit, vt, ord);
        match self {
            Self::PropBool { .. } => matches!(vt, Pt::ScalarBool),
            Self::PropEq { value: v, .. } | Self::PropNeq { value: v, .. } => ok(v, false),
            Self::PropCmp { value: v, .. } => ok(v, true),
            Self::PropRange { min, max, .. } => ok(min, true) && ok(max, true),
            Self::PropIn { values, .. } => {
                !values.is_empty() && values.iter().all(|lit| ok(lit, false))
            }
        }
    }
}

validated_ir! {
    /// Индексированный селектор правила для быстрого отбора кандидатов на мега-BIM.
    pub struct RuleSelector {
        /// Область применимости к зданию/объекту в целом (если задана).
        pub facility_scope: Option<OntologyScope>,
        /// Область применимости к проверяемому элементу (классы + роли, без дублей).
        pub subject_scope: OntologyScope,
        /// Регуляторная область применимости (юрисдикция, цикл, окно дат).
        pub regulatory_scope: RegulatoryScope,
        /// Выведенные из `RuleIr.context` атомарные предикаты для sound pushdown.
        pub context_predicates: Vec<SelectorPredicate>,
    }
}

impl RuleSelector {
    /// Десериализует `RuleSelector` из среза `JSON`-байтов с Fail-Closed лимитом `MAX_SOURCE_BYTES`.
    pub fn from_json_slice_bounded(bytes: &[u8]) -> IrRes<Self> {
        parse_json_bounded(bytes)
    }
    /// Проверяет структурные инварианты и `DoS`-лимиты селектора правила.
    pub fn validate(&self) -> IrRes {
        self.regulatory_scope.validate()?;
        opt_scope(self.facility_scope.as_ref())?;
        validate_ontology_scope(&self.subject_scope)?;
        let n = self.context_predicates.len();
        lim("selector_context_predicates", n, MAX_SELECTOR_PREDICATES)?;
        self.context_predicates
            .iter()
            .try_for_each(SelectorPredicate::validate)
    }
    /// Проверяет, безопасны ли все `context_predicates` для раннего bitmap-pushdown в `engine`.
    #[must_use]
    pub fn is_pushdown_safe(&self, graph: &OntologyGraph, derived: &[DerivedPropertyDef]) -> bool {
        let set: HashSet<PropId> = derived.iter().map(|d| d.prop_id).collect();
        self.is_pushdown_safe_with_set(graph, &set)
    }
    /// Быстрая `O(P)` версия `is_pushdown_safe` с предвычисленным множеством `derived`.
    #[must_use]
    pub fn is_pushdown_safe_with_set<S: BuildHasher>(
        &self,
        g: &OntologyGraph,
        der: &HashSet<PropId, S>,
    ) -> bool {
        self.context_predicates.len() <= MAX_SELECTOR_PREDICATES
            && self.context_predicates.iter().all(|p| {
                let id = p.prop_id();
                let ok = |d: &normacore_core::PropertyDefinition| {
                    !d.is_derived && p.is_sound_for_type(&d.value_type)
                };
                !der.contains(&id) && g.property(id).is_some_and(ok)
            })
    }
}

/// Приводит числовую границу к `(ExactRational, Option<PhysicalQuantity>)`.
fn canon_num(lit: &Lit) -> IrRes<Option<(ExactRational, Option<Pq>)>> {
    match lit {
        Lit::Int(n) => Ok(Some((ExactRational::from_i64(*n), None))),
        Lit::Rational(r) => Ok(Some((r.clone(), None))),
        Lit::Quantity {
            value: v,
            quantity: q,
            unit: u,
        } => {
            let c =
                convert_exact(v, *u, q.canonical_unit()).map_err(|_| IrErr::InvalidRangeBounds)?;
            Ok(Some((c, Some(*q))))
        }
        _ => Ok(None),
    }
}
/// Проверяет битность, упорядоченность и совместимость границ `SelectorPredicate::PropRange`.
fn validate_literal_range(min: &Lit, max: &Lit, a: bool, b: bool) -> IrRes {
    min.validate()?;
    max.validate()?;
    let ord = if let (Lit::Date(x), Lit::Date(y)) = (min, max) {
        Some(x.cmp(y))
    } else if let (Some((va, qa)), Some((vb, qb))) = (canon_num(min)?, canon_num(max)?) {
        let ok = match (qa, qb) {
            (None, None) => true,
            (Some(q), None) | (None, Some(q)) => {
                matches!(q, Pq::Dimensionless | Pq::Slope | Pq::Count)
            }
            (Some(x), Some(y)) => qty_compat(x, y),
        };
        ok.then(|| va.cmp(&vb))
    } else {
        None
    };
    match ord {
        Some(Ordering::Greater) => Err(IrErr::InvalidRangeBounds),
        Some(Ordering::Equal) if !a || !b => Err(IrErr::InvalidRangeBounds),
        Some(_) => Ok(()),
        None => Err(IrErr::InvalidScope(
            "границы PropRange несовместимы или неупорядочены",
        )),
    }
}
/// Проверяет совместимость двух физических размерностей (`Dimensionless` <-> `Slope`).
fn qty_compat(a: Pq, b: Pq) -> bool {
    a == b
        || matches!(
            (a, b),
            (Pq::Dimensionless, Pq::Slope) | (Pq::Slope, Pq::Dimensionless)
        )
}
/// Проверяет совместимость литерала `lit` со скалярным типом свойства CSC `ty`.
fn lit_matches_csc(lit: &Lit, ty: &Pt, ord: bool) -> bool {
    match (ty, lit) {
        (
            Pt::ScalarQuantity { quantity: t, .. },
            Lit::Quantity {
                quantity: l,
                unit: u,
                ..
            },
        ) => u.is_compatible_with(*l) && qty_compat(*t, *l),
        (Pt::ScalarQuantity { quantity: q, .. }, Lit::Rational(_) | Lit::Int(_)) => {
            matches!(q, Pq::Dimensionless | Pq::Slope | Pq::Count)
        }
        (
            Pt::ScalarInt,
            Lit::Quantity {
                quantity: q,
                unit: u,
                ..
            },
        ) => u.is_compatible_with(*q) && matches!(q, Pq::Dimensionless | Pq::Slope | Pq::Count),
        (Pt::ScalarInt, Lit::Rational(_) | Lit::Int(_)) | (Pt::ScalarDate, Lit::Date(_)) => true,
        (Pt::ScalarBool, Lit::Bool(_))
        | (Pt::ScalarString, Lit::String(_))
        | (Pt::ScalarEnum { .. }, Lit::Enum(_)) => !ord,
        _ => false,
    }
}
