//! Двухслойная библиотека аксиом онтологии (`C_hard` и `C_plausible`) для верификации моделей.
//! Вычисления строго в `ExactRational` и целых числах (I8), логика — строгая Клини с ошибкой типа (`K_3 + Err`).

mod standard;

use crate::ids::{ClassId, PropId, RoleId};
use crate::math::ExactRational;
use crate::ontology::{OntologyClosure, OntologyScope, PropertyValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, cmp::Ordering, collections::BTreeMap};

/// Предельная глубина вложенности выражения `AxiomExpr` при рекурсивной оценке.
///
/// При превышении лимита (`depth > MAX_AXIOM_EXPR_DEPTH`) оценка возвращает
/// `AxiomEvalStatus::TypeError` для защиты от переполнения стека.
pub const MAX_AXIOM_EXPR_DEPTH: usize = 64;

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
    /// Логическая импликация `condition => consequence` (в логике `K_3 + Err`: `TypeError`
    /// доминирует на обеих ветвях, иначе `Or(Not(a), b)`).
    Implies {
        /// Посылка импликации.
        condition: Box<Self>,
        /// Следствие импликации.
        consequence: Box<Self>,
    },
    /// Конъюнкция выражений по правилам строгой логики `K_3 + Err`.
    And(Vec<Self>),
    /// Дизъюнкция выражений по правилам строгой логики `K_3 + Err`.
    Or(Vec<Self>),
    /// Отрицание выражения по правилам строгой логики `K_3 + Err` (`Not(TypeError) == TypeError`).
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

/// Результат оценки выражения аксиомы в строгой трёхзначной логике с ошибкой типа (`K_3 + Err`).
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
    /// Поглощающая ошибка типа при оценке выражения (нечисловое значение в `PropBound`/`IntBound`,
    /// несовместимые типы или порядковый оператор над `Bool`/`String`/`Enum`, либо превышение
    /// предельной глубины выражения `MAX_AXIOM_EXPR_DEPTH`).
    TypeError,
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
            .filter(|a| a.layer == layer && cl.scope_matches_class(&a.scope, class_id))
            .collect()
    }

    /// Оценивает выражение `AxiomExpr` на снимке экземпляра по строгой логике `K_3 + Err`.
    ///
    /// Глубина рекурсии ограничена `MAX_AXIOM_EXPR_DEPTH`: при её превышении возвращается
    /// поглощающий статус `AxiomEvalStatus::TypeError`.
    #[must_use]
    pub fn evaluate_expr(
        expr: &AxiomExpr,
        inst: &InstanceSnapshot,
        cl: &OntologyClosure,
    ) -> AxiomEvalStatus {
        evaluate_expr_depth(expr, inst, cl, 0)
    }

    /// Оценивает одну аксиому на экземпляре; возвращает `None`, если объект вне её `scope`.
    #[must_use]
    pub fn evaluate_axiom(
        axiom: &OntologyAxiom,
        inst: &InstanceSnapshot,
        cl: &OntologyClosure,
    ) -> Option<AxiomEvalStatus> {
        let sc = &axiom.scope;
        // Zero-alloc проверка попадания класса и обязательных/исключённых ролей в `scope`.
        let in_scope = cl.scope_matches_class(sc, inst.class_id)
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

    /// Возвращает `true`, если `inst.class_id` активен в `OntologyClosure` и ни одна применимая
    /// аксиома `C_hard` не нарушена (`Violated`) и не завершилась ошибкой типа (`TypeError`, Fail-Closed).
    #[must_use]
    pub fn is_hard_consistent(&self, inst: &InstanceSnapshot, cl: &OntologyClosure) -> bool {
        if cl.ancestors_of(inst.class_id).is_none() {
            return false;
        }
        self.axioms
            .iter()
            .filter(|a| a.layer == AxiomLayer::Hard)
            .all(|a| is_non_failing_status(Self::evaluate_axiom(a, inst, cl)))
    }

    /// Возвращает `true`, если `inst.class_id` активен в `OntologyClosure` и ни одна применимая
    /// аксиома `C_hard` и `C_plausible` не нарушена (`Violated`) и не дала `TypeError` (Fail-Closed).
    #[must_use]
    pub fn is_plausible(&self, inst: &InstanceSnapshot, cl: &OntologyClosure) -> bool {
        if cl.ancestors_of(inst.class_id).is_none() {
            return false;
        }
        self.axioms
            .iter()
            .all(|a| is_non_failing_status(Self::evaluate_axiom(a, inst, cl)))
    }
}

/// Рекурсивно оценивает выражение `AxiomExpr` с контролем предельной глубины `depth`.
fn evaluate_expr_depth(
    expr: &AxiomExpr,
    instance: &InstanceSnapshot,
    closure: &OntologyClosure,
    depth: usize,
) -> AxiomEvalStatus {
    use AxiomEvalStatus::{MissingProperty as M, Satisfied as S, TypeError as T, Violated as V};
    use AxiomExpr as E;

    if depth > MAX_AXIOM_EXPR_DEPTH {
        return T;
    }

    // Вспомогательные замыкания для краткой оценки атомарных предикатов и переходов на уровень ниже.
    let st = |ok: bool| if ok { S } else { V };
    let prop = |id: &PropId| instance.properties.get(id);
    let sub = |c| closure.is_subclass_of(instance.class_id, c);
    let next_depth = depth.saturating_add(1);

    match expr {
        E::PropBound { prop: id, min, max } => prop(id).map_or(M, |v| {
            as_rational(v).map_or(T, |n| st(in_bounds(&n, min.as_ref(), max.as_ref())))
        }),
        E::IntBound { prop: id, min, max } => prop(id).map_or(M, |v| {
            if let PropertyValue::Int(x) = v {
                st(min.is_none_or(|lo| *x >= lo) && max.is_none_or(|hi| *x <= hi))
            } else {
                T
            }
        }),
        E::PropComparison { left, op, right } => match (prop(left), prop(right)) {
            (Some(l), Some(r)) => compare_values(l, *op, r).map_or(T, st),
            (Some(v), None) | (None, Some(v)) => {
                if value_supports_cmp(v, *op) {
                    M
                } else {
                    T
                }
            }
            (None, None) => M,
        },
        E::HasRole(r) => st(has_role(instance, *r, closure)),
        E::InClass(c) => st(sub(*c)),
        E::DisjointClasses(l, r) => st(!(sub(*l) && sub(*r))),
        E::Not(inner) => not_k3(evaluate_expr_depth(inner, instance, closure, next_depth)),
        E::And(items) => fold_logic(items, V, S, instance, closure, next_depth),
        E::Or(items) => fold_logic(items, S, V, instance, closure, next_depth),
        E::Implies {
            condition,
            consequence,
        } => {
            let cond = evaluate_expr_depth(condition, instance, closure, next_depth);
            if cond == T {
                return T;
            }
            let effect = evaluate_expr_depth(consequence, instance, closure, next_depth);
            // Строгое доминирование `TypeError` на обеих ветвях, иначе `Or(Not(cond), effect)` в `K_3`.
            match (not_k3(cond), effect) {
                (T, _) | (_, T) => T,
                (S, _) | (_, S) => S,
                (M, _) | (_, M) => M,
                (V, V) => V,
            }
        }
    }
}

/// Сворачивает список выражений в `And` или `Or` со строгим доминированием `TypeError`.
fn fold_logic(
    items: &[AxiomExpr],
    absorbing: AxiomEvalStatus,
    identity: AxiomEvalStatus,
    instance: &InstanceSnapshot,
    closure: &OntologyClosure,
    next_depth: usize,
) -> AxiomEvalStatus {
    use AxiomEvalStatus::{MissingProperty, TypeError};
    // Ранний выход допускается только на `TypeError`, чтобы не скрыть ошибку типа за `Violated`/`Satisfied`.
    let mut acc = identity;
    for expr in items {
        match evaluate_expr_depth(expr, instance, closure, next_depth) {
            TypeError => return TypeError,
            st if st == absorbing => acc = absorbing,
            MissingProperty if acc == identity => acc = MissingProperty,
            _ => {}
        }
    }
    acc
}

/// Инвертирует результат выражения по правилам логики `K_3 + Err` (`TypeError` не инвертируется).
const fn not_k3(status: AxiomEvalStatus) -> AxiomEvalStatus {
    match status {
        AxiomEvalStatus::Satisfied => AxiomEvalStatus::Violated,
        AxiomEvalStatus::Violated => AxiomEvalStatus::Satisfied,
        AxiomEvalStatus::MissingProperty => AxiomEvalStatus::MissingProperty,
        AxiomEvalStatus::TypeError => AxiomEvalStatus::TypeError,
    }
}

/// Возвращает `true`, если аксиома не нарушена и не дала ошибку типа (Fail-Closed).
const fn is_non_failing_status(status: Option<AxiomEvalStatus>) -> bool {
    !matches!(
        status,
        Some(AxiomEvalStatus::Violated | AxiomEvalStatus::TypeError)
    )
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

/// Применяет только операторы равенства (`Eq`/`Ne`); порядковые операторы возвращают `None`.
const fn cmp_eq_only(op: AxiomCmpOp, is_equal: bool) -> Option<bool> {
    match op {
        AxiomCmpOp::Eq => Some(is_equal),
        AxiomCmpOp::Ne => Some(!is_equal),
        AxiomCmpOp::Lt | AxiomCmpOp::Le | AxiomCmpOp::Gt | AxiomCmpOp::Ge => None,
    }
}

/// Проверяет, совместим ли тип одиночного значения `PropertyValue` с оператором `AxiomCmpOp`
/// (для доминирования `TypeError` над `MissingProperty` при отсутствии второго операнда).
const fn value_supports_cmp(value: &PropertyValue, op: AxiomCmpOp) -> bool {
    use PropertyValue as PV;
    match value {
        PV::Rational(_) | PV::Int(_) | PV::Date(_) => true,
        PV::Bool(_) | PV::String(_) | PV::Enum(_) => matches!(op, AxiomCmpOp::Eq | AxiomCmpOp::Ne),
        PV::Range { .. }
        | PV::Array(_)
        | PV::Struct(_)
        | PV::FireRating(_)
        | PV::MaterialLayers(_) => false,
    }
}

/// Сравнивает два значения `PropertyValue` по заданному оператору `AxiomCmpOp`.
///
/// Возвращает `None` (приводя к `AxiomEvalStatus::TypeError`) для несовместимых типов
/// и при попытке применить порядковый оператор (`Lt`/`Le`/`Gt`/`Ge`) к `Bool`/`String`/`Enum`.
fn compare_values(left: &PropertyValue, op: AxiomCmpOp, right: &PropertyValue) -> Option<bool> {
    use PropertyValue as PV;
    if let (Some(l), Some(r)) = (as_rational(left), as_rational(right)) {
        return Some(cmp_ord(l.cmp(&r), op));
    }
    match (left, right) {
        (PV::Date(l), PV::Date(r)) => Some(cmp_ord(l.cmp(r), op)),
        (PV::Bool(l), PV::Bool(r)) => cmp_eq_only(op, l == r),
        (PV::String(l) | PV::Enum(l), PV::String(r) | PV::Enum(r)) => cmp_eq_only(op, l == r),
        _ => None,
    }
}

/// Проверяет наличие активной роли `target` у экземпляра с учётом иерархии ролей в `OntologyClosure`.
///
/// Удалённые и незарегистрированные роли отсутствуют в замыкании и всегда дают `false` (Fail-Closed).
fn has_role(inst: &InstanceSnapshot, target: RoleId, cl: &OntologyClosure) -> bool {
    inst.roles.iter().any(|&r| {
        cl.role_ancestors_of(r)
            .is_some_and(|a| a.contains(target.0))
    })
}
