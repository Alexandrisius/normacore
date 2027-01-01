//! Двухслойная библиотека аксиом онтологии (`C_hard` и `C_plausible`) для верификации моделей.
//! Вычисления строго в `ExactRational` и целых числах (I8), логика — строгая Клини (`K_3`).

mod standard;

use crate::ids::{ClassId, PropId, RoleId};
use crate::math::ExactRational;
use crate::ontology::{OntologyClosure, OntologyScope, PropertyValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, cmp::Ordering, collections::BTreeMap};

/// Слой аксиомы онтологии в двухслойной схеме `C_hard` / `C_plausible`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AxiomLayer {
    /// Слой `C_hard`: строгие физические и таксономические аксиомы.
    Hard,
    /// Слой `C_plausible`: профили правдоподобия для отсечения вырожденных моделей Z3.
    Plausible,
}

/// Оператор сравнения двух свойств экземпляра в `AxiomExpr::PropComparison`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AxiomCmpOp {
    /// Равенство (`==`).
    Eq,
    /// Неравенство (`!=`).
    Ne,
    /// Строго меньше (`<`).
    Lt,
    /// Меньше или равно (`<=`).
    Le,
    /// Строго больше (`>`).
    Gt,
    /// Больше или равно (`>=`).
    Ge,
}

/// Граница рационального интервала для проверки скалярных физических свойств.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct RationalBound {
    /// Точное рациональное значение границы (`ExactRational`).
    pub value: ExactRational,
    /// Признак включения границы (`true` — нестрогое сравнение, `false` — строгое).
    pub inclusive: bool,
}

impl RationalBound {
    /// Создаёт нестрогую (включённую) границу интервала (`>= value` или `<= value`).
    #[must_use]
    pub const fn inclusive(value: ExactRational) -> Self {
        Self {
            value,
            inclusive: true,
        }
    }

    /// Создаёт строгую (исключённую) границу интервала (`> value` или `< value`).
    #[must_use]
    pub const fn exclusive(value: ExactRational) -> Self {
        Self {
            value,
            inclusive: false,
        }
    }
}

/// Формальное логико-арифметическое выражение аксиомы онтологии.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AxiomExpr {
    /// Ограничение рационального свойства снизу и/или сверху.
    PropBound {
        /// Идентификатор проверяемого свойства.
        prop: PropId,
        /// Опциональная нижняя граница значения.
        min: Option<RationalBound>,
        /// Опциональная верхняя граница значения.
        max: Option<RationalBound>,
    },
    /// Ограничение целочисленного (`i64`) свойства нестрогими границами `[min, max]`.
    IntBound {
        /// Идентификатор проверяемого целочисленного свойства.
        prop: PropId,
        /// Опциональная минимальная допустимая величина (включительно).
        min: Option<i64>,
        /// Опциональная максимальная допустимая величина (включительно).
        max: Option<i64>,
    },
    /// Сравнение значений двух свойств одного экземпляра.
    PropComparison {
        /// Идентификатор левого свойства.
        left: PropId,
        /// Оператор сравнения.
        op: AxiomCmpOp,
        /// Идентификатор правого свойства.
        right: PropId,
    },
    /// Проверка наличия у экземпляра указанной нормативной роли (с учётом иерархии ролей).
    HasRole(RoleId),
    /// Проверка принадлежности экземпляра классу или любому его подклассу.
    InClass(ClassId),
    /// Таксономический запрет одновременной принадлежности двум непересекающимся классам.
    DisjointClasses(ClassId, ClassId),
    /// Логическая импликация `condition => consequence` (в логике `K_3`: `Or(Not(a), b)`).
    Implies {
        /// Посылка импликации.
        condition: Box<Self>,
        /// Следствие импликации.
        consequence: Box<Self>,
    },
    /// Конъюнкция выражений по правилам строгой логики Клини (`K_3`).
    And(Vec<Self>),
    /// Дизъюнкция выражений по правилам строгой логики Клини (`K_3`).
    Or(Vec<Self>),
    /// Отрицание выражения по правилам строгой логики Клини (`K_3`).
    Not(Box<Self>),
}

/// Зарегистрированная аксиома онтологии со слоем, областью применимости и описанием.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OntologyAxiom {
    /// Уникальный машиночитаемый идентификатор аксиомы.
    pub id: String,
    /// Слой аксиомы (`Hard` или `Plausible`).
    pub layer: AxiomLayer,
    /// Область классов и ролей, к которым применима аксиома.
    pub scope: OntologyScope,
    /// Формальное логико-арифметическое выражение аксиомы.
    pub expr: AxiomExpr,
    /// Человекочитаемое описание аксиомы на русском языке.
    pub description_ru: String,
}

/// Трёхзначный результат оценки выражения аксиомы в строгой логике Клини (`K_3`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AxiomEvalStatus {
    /// Аксиома достоверно выполнена на данном экземпляре.
    Satisfied,
    /// Аксиома достоверно нарушена на данном экземпляре.
    Violated,
    /// Отсутствует одно или несколько требуемых свойств экземпляра.
    MissingProperty,
}

/// Снимок экземпляра объекта A-Box для локальной проверки аксиом онтологии.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceSnapshot {
    /// Идентификатор класса экземпляра.
    pub class_id: ClassId,
    /// Назначенные экземпляру нормативные роли.
    pub roles: Vec<RoleId>,
    /// Известные значения свойств экземпляра (`BTreeMap`).
    pub properties: BTreeMap<PropId, PropertyValue>,
}

/// Двухслойная библиотека аксиом онтологии (`C_hard` и `C_plausible`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AxiomLibrary {
    /// Упорядоченный перечень аксиом библиотеки.
    axioms: Vec<OntologyAxiom>,
}

impl AxiomLibrary {
    /// Создаёт пустую библиотеку аксиом.
    #[must_use]
    pub const fn new() -> Self {
        Self { axioms: Vec::new() }
    }

    /// Добавляет аксиому в библиотеку.
    pub fn add_axiom(&mut self, axiom: OntologyAxiom) {
        self.axioms.push(axiom);
    }

    /// Возвращает срез всех зарегистрированных аксиом.
    #[must_use]
    pub fn axioms(&self) -> &[OntologyAxiom] {
        &self.axioms
    }

    /// Возвращает ссылки на все аксиомы указанного слоя (`Hard` или `Plausible`).
    #[must_use]
    pub fn axioms_by_layer(&self, layer: AxiomLayer) -> Vec<&OntologyAxiom> {
        self.axioms.iter().filter(|a| a.layer == layer).collect()
    }

    /// Возвращает аксиомы слоя `layer`, область `scope` которых покрывает класс `class_id`.
    #[must_use]
    pub fn axioms_for_class(
        &self,
        class_id: ClassId,
        layer: AxiomLayer,
        cl: &OntologyClosure,
    ) -> Vec<&OntologyAxiom> {
        self.axioms
            .iter()
            .filter(|a| a.layer == layer && cl.resolve_scope(&a.scope).contains(class_id.0))
            .collect()
    }

    /// Оценивает выражение `AxiomExpr` на снимке экземпляра по строгой логике Клини (`K_3`).
    #[must_use]
    pub fn evaluate_expr(
        expr: &AxiomExpr,
        inst: &InstanceSnapshot,
        cl: &OntologyClosure,
    ) -> AxiomEvalStatus {
        use AxiomEvalStatus::{MissingProperty as M, Satisfied as S, Violated as V};
        use AxiomExpr as E;
        // Комбинаторы трёхзначной логики Клини (K_3) и краткие обращения к свойствам/классам.
        let st = |ok: bool| if ok { S } else { V };
        let not = |x| if x == M { M } else { st(x == V) };
        let eval = |e: &AxiomExpr| Self::evaluate_expr(e, inst, cl);
        let prop = |id: &PropId| inst.properties.get(id);
        let sub = |c| cl.is_subclass_of(inst.class_id, c);
        let fold = |xs: &[AxiomExpr], stop| {
            let r = xs.iter().try_fold(false, |m, e| match eval(e) {
                x if x == stop => Err(stop),
                M => Ok(true),
                _ => Ok(m),
            });
            r.map_or_else(|x| x, |m| if m { M } else { not(stop) })
        };
        match expr {
            E::PropBound { prop: id, min, max } => prop(id).map_or(M, |v| {
                as_rational(v).map_or(V, |n| st(in_bounds(&n, min.as_ref(), max.as_ref())))
            }),
            E::IntBound { prop: id, min, max } => prop(id).map_or(M, |v| {
                st(matches!(v, PropertyValue::Int(x)
                    if min.is_none_or(|lo| *x >= lo) && max.is_none_or(|hi| *x <= hi)))
            }),
            E::PropComparison { left, op, right } => prop(left)
                .zip(prop(right))
                .map_or(M, |(l, r)| st(compare_values(l, *op, r))),
            E::HasRole(r) => st(has_role(inst, *r, cl)),
            E::InClass(c) => st(sub(*c)),
            E::DisjointClasses(l, r) => st(!(sub(*l) && sub(*r))),
            E::Not(inner) => not(eval(inner)),
            E::And(items) => fold(items, V),
            E::Or(items) => fold(items, S),
            E::Implies {
                condition: c,
                consequence: q,
            } => match not(eval(c)) {
                S => S,
                V => eval(q),
                M if eval(q) == S => S,
                M => M,
            },
        }
    }

    /// Оценивает одну аксиому на экземпляре; возвращает `None`, если объект вне её `scope`.
    #[must_use]
    pub fn evaluate_axiom(
        axiom: &OntologyAxiom,
        inst: &InstanceSnapshot,
        cl: &OntologyClosure,
    ) -> Option<AxiomEvalStatus> {
        let sc = &axiom.scope;
        let in_scope = cl.resolve_scope(sc).contains(inst.class_id.0)
            && sc.required_roles.iter().all(|&r| has_role(inst, r, cl))
            && !sc.excluded_roles.iter().any(|&r| has_role(inst, r, cl));
        in_scope.then(|| Self::evaluate_expr(&axiom.expr, inst, cl))
    }

    /// Оценивает все применимые аксиомы указанного слоя для данного экземпляра.
    #[must_use]
    pub fn evaluate_layer(
        &self,
        layer: AxiomLayer,
        inst: &InstanceSnapshot,
        cl: &OntologyClosure,
    ) -> Vec<(&OntologyAxiom, AxiomEvalStatus)> {
        self.axioms
            .iter()
            .filter(|a| a.layer == layer)
            .filter_map(|a| Self::evaluate_axiom(a, inst, cl).map(|st| (a, st)))
            .collect()
    }

    /// Возвращает `true`, если ни одна применимая аксиома `C_hard` не нарушена (`Violated`).
    #[must_use]
    pub fn is_hard_consistent(&self, inst: &InstanceSnapshot, cl: &OntologyClosure) -> bool {
        self.axioms
            .iter()
            .filter(|a| a.layer == AxiomLayer::Hard)
            .all(|a| Self::evaluate_axiom(a, inst, cl) != Some(AxiomEvalStatus::Violated))
    }

    /// Возвращает `true`, если ни одна применимая аксиома `C_hard` и `C_plausible` не нарушена.
    #[must_use]
    pub fn is_plausible(&self, inst: &InstanceSnapshot, cl: &OntologyClosure) -> bool {
        self.axioms
            .iter()
            .all(|a| Self::evaluate_axiom(a, inst, cl) != Some(AxiomEvalStatus::Violated))
    }
}

/// Проверяет попадание рационального числа `n` в опциональные границы `min` и `max`.
fn in_bounds(n: &ExactRational, min: Option<&RationalBound>, max: Option<&RationalBound>) -> bool {
    use AxiomCmpOp::{Ge, Gt, Le, Lt};
    min.is_none_or(|b| cmp_ord(n.cmp(&b.value), if b.inclusive { Ge } else { Gt }))
        && max.is_none_or(|b| cmp_ord(n.cmp(&b.value), if b.inclusive { Le } else { Lt }))
}

/// Извлекает точное рациональное число из `PropertyValue` (`Rational` и `Int`).
fn as_rational(value: &PropertyValue) -> Option<Cow<'_, ExactRational>> {
    match value {
        PropertyValue::Rational(v) => Some(Cow::Borrowed(v)),
        PropertyValue::Int(v) => Some(Cow::Owned(ExactRational::from_i64(*v))),
        _ => None,
    }
}

/// Применяет оператор сравнения `AxiomCmpOp` к результату `Ordering`.
const fn cmp_ord(ord: Ordering, op: AxiomCmpOp) -> bool {
    use AxiomCmpOp::{Eq, Ge, Gt, Le, Lt, Ne};
    use Ordering::{Equal, Greater, Less};
    matches!(
        (op, ord),
        (Eq | Le | Ge, Equal) | (Ne | Lt | Le, Less) | (Ne | Gt | Ge, Greater)
    )
}

/// Сравнивает два значения `PropertyValue` по заданному оператору `AxiomCmpOp`.
fn compare_values(left: &PropertyValue, op: AxiomCmpOp, right: &PropertyValue) -> bool {
    use PropertyValue as PV;
    if let (Some(l), Some(r)) = (as_rational(left), as_rational(right)) {
        return cmp_ord(l.cmp(&r), op);
    }
    let eq = |same| matches!((op, same), (AxiomCmpOp::Eq, true) | (AxiomCmpOp::Ne, false));
    match (left, right) {
        (PV::Date(l), PV::Date(r)) => cmp_ord(l.cmp(r), op),
        (PV::Bool(l), PV::Bool(r)) => eq(l == r),
        (PV::String(l) | PV::Enum(l), PV::String(r) | PV::Enum(r)) => eq(l == r),
        _ => false,
    }
}

/// Проверяет наличие роли `target` у экземпляра с учётом иерархии ролей в `OntologyClosure`.
fn has_role(inst: &InstanceSnapshot, target: RoleId, cl: &OntologyClosure) -> bool {
    inst.roles.iter().any(|&r| {
        cl.role_ancestors_of(r)
            .map_or(r == target, |a| a.contains(target.0))
    })
}
