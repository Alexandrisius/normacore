//! Статический тайпчекер единиц `SI`, выражений `Core IR`, таблиц `SmartTables`
//! и вывод профиля формальной разрешимости `DecidabilityProfile`.

pub mod checker;
mod expr_check;
pub mod profile;

use std::collections::{HashMap, HashSet};

use normacore_core::{
    ClassId, ExactRational, PhysicalQuantity as Pq, PropId, PropertyType, RelationId, RoleId,
    UnitOfMeasure,
};
use thiserror::Error;

use crate::ir::{
    AggregateOp, DecidabilityProfile, IrValidationError, LiteralValue, MAX_IN_SET_ITEMS, TableAxis,
    TableCmpOp, TableDomain,
};
use crate::scope::ScopeError;

pub use checker::typecheck_package;
pub use profile::infer_rule_profile;

/// Верхний предел числа ошибок `TypeError`, собираемых за один проход `typecheck_package`.
pub const MAX_TYPECHECK_ERRORS: usize = 256;

/// Статический тип выражения `Core IR` в тайпчекере.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprType {
    /// Тип свойства онтологии (`PropertyType` из `T-Box`).
    Property(PropertyType),
    /// Безразмерная точная рациональная константа (`ExactRational`).
    Rational,
    /// Ссылка на класс `T-Box` (тип `Expr::SelfClass` и `LiteralValue::Class`).
    ClassRef,
}
impl ExprType {
    /// Выводит статический тип константного литерала `LiteralValue`.
    #[must_use]
    pub fn from_literal(lit: &LiteralValue) -> Self {
        use self::{LiteralValue as L, PropertyType as P};
        match lit {
            L::Rational(_) => Self::Rational,
            L::Quantity { quantity, .. } => qty(*quantity),
            L::Int(_) => Self::Property(P::ScalarInt),
            L::Bool(_) => Self::Property(P::ScalarBool),
            L::String(_) => Self::Property(P::ScalarString),
            L::Enum(v) => Self::Property(P::ScalarEnum {
                allowed_values: vec![v.clone()],
            }),
            L::Date(_) => Self::Property(P::ScalarDate),
            L::FireRating(_) => Self::Property(P::FireRating),
            L::Class(_) => Self::ClassRef,
        }
    }
    /// Возвращает безопасное имя вида типа без дампа доменов `ScalarEnum` и вложенных полей.
    #[must_use]
    pub fn kind_name(&self) -> String {
        match self {
            Self::Property(pt) => prop_type_kind_name(pt),
            Self::Rational => "Rational".to_owned(),
            Self::ClassRef => "ClassRef".to_owned(),
        }
    }
    /// Возвращает `true`, если тип является скалярным булевым (`ScalarBool`).
    #[must_use]
    pub(crate) const fn is_bool(&self) -> bool {
        matches!(self, Self::Property(PropertyType::ScalarBool))
    }
    /// Возвращает `true`, если тип является пределом огнестойкости (`FireRating`).
    #[must_use]
    pub(crate) const fn is_fire_rating(&self) -> bool {
        matches!(self, Self::Property(PropertyType::FireRating))
    }
}
/// Возвращает безопасное имя вида `PropertyType` без дампа `allowed_values` перечисления.
#[must_use]
pub(crate) fn prop_type_kind_name(pt: &PropertyType) -> String {
    use PropertyType as P;
    let s = match pt {
        P::ScalarQuantity { quantity: q, .. } => return format!("ScalarQuantity({q:?})"),
        P::Range { quantity: q, .. } => return format!("Range({q:?})"),
        P::ScalarInt => "ScalarInt",
        P::ScalarBool => "ScalarBool",
        P::ScalarString => "ScalarString",
        P::ScalarEnum { .. } => "ScalarEnum",
        P::ScalarDate => "ScalarDate",
        P::FireRating => "FireRating",
        P::Array { .. } => "Array",
        P::Struct { .. } => "Struct",
    };
    s.to_owned()
}

/// Возвращает `true`, если `PropertyType` поддерживает сравнение на равенство и `group_by`.
pub(crate) const fn prop_eq_comparable(pt: &PropertyType) -> bool {
    use PropertyType as P;
    !matches!(pt, P::Range { .. } | P::Array { .. } | P::Struct { .. })
}
/// Итоговый отчёт успешной статической проверки пакета `RulePackageIr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageTypeReport {
    /// Выведенный профиль разрешимости `DecidabilityProfile` для каждого правила пакета.
    pub rule_profiles: HashMap<String, DecidabilityProfile>,
    /// Вычисленный слой стратификации `DerivedProperties` для каждого производного свойства.
    pub derived_layers: HashMap<PropId, u16>,
}
/// Ошибки статической типизации и верификации пакета `RulePackageIr`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TypeError {
    /// Ошибка базовой структурной валидации `Core IR`.
    #[error("ошибка валидации Core IR: {0}")]
    IrValidation(#[from] IrValidationError),
    /// Ошибка стратификации производных свойств `DerivedProperties`.
    #[error("ошибка области или стратификации: {0}")]
    Scope(#[from] ScopeError),
    /// Свойство отсутствует в `OntologyGraph`.
    #[error("неизвестное свойство в OntologyGraph: {0:?}")]
    UnknownProperty(PropId),
    /// Класс отсутствует среди активных классов `OntologyClosure`.
    #[error("неизвестный или удалённый класс в OntologyClosure: {0:?}")]
    UnknownClass(ClassId),
    /// Роль отсутствует среди активных ролей `OntologyClosure`.
    #[error("неизвестная или удалённая роль в OntologyClosure: {0:?}")]
    UnknownRole(RoleId),
    /// Связь отсутствует в `OntologyGraph`.
    #[error("неизвестная связь в OntologyGraph: {0:?}")]
    UnknownRelation(RelationId),
    /// `RelatedProp` требует функциональной связи (`cardinality.max == Some(1)`).
    #[error("связь {0:?} в RelatedProp обязана иметь cardinality.max == Some(1)")]
    RelatedPropRequiresFunctionalRelation(RelationId),
    /// Обращение к несвязанной переменной итерации `VarProp`.
    #[error("несвязанная переменная `{0}` в VarProp")]
    UnboundVariable(String),
    /// Таблица `SmartTable` с таким идентификатором не объявлена в пакете.
    #[error("неизвестная таблица SmartTable `{0}`")]
    UnknownTable(String),
    /// Обнаружен цикл взаимных ссылок между таблицами `SmartTable`.
    #[error("цикл взаимных ссылок между таблицами SmartTable: {}", fmt_cycle(.0))]
    TableCycle(Vec<String>),
    /// Число переданных аргументов не совпадает с числом осей `SmartTable`.
    #[error("таблица `{table_id}` ожидает {expected} аргументов, получено {actual}")]
    WrongTableArity {
        /// Идентификатор таблицы.
        table_id: String,
        /// Число осей таблицы.
        expected: usize,
        /// Число переданных аргументов.
        actual: usize,
    },
    /// Селектор `selector.subject_scope` правила пуст в `OntologyClosure`.
    #[error("пустая область selector.subject_scope в правиле `{0}`")]
    EmptyRuleSubjectScope(String),
    /// Округление абсолютной температуры требует явной шкалы (`Celsius` или `Fahrenheit`).
    #[error("округление Temperature требует unit: Some(Celsius | Fahrenheit)")]
    TemperatureRoundRequiresUnit,
    /// Шаг округления `Round` не является строго положительным.
    #[error("шаг округления Round обязан быть строго положительным")]
    NonPositiveRoundStep,
    /// Группировка `group_by` разрешена только для логических агрегатов `All` и `Any`.
    #[error("group_by недопустим для агрегата {0:?} (разрешены только All и Any)")]
    GroupByRequiresBoolAggregate(AggregateOp),
    /// Отсутствует тело `body` в агрегате, отличном от `Count`.
    #[error("отсутствует обязательное body в агрегате {0:?}")]
    MissingAggregateBody(AggregateOp),
    /// Несовместимые физические размерности `SI` или запрещённая операция над `Temperature`.
    #[error("несовместимые размерности в операции {op}: {} и {}", .left.kind_name(), .right.kind_name())]
    IncompatibleDimension {
        /// Имя арифметической или унарной операции.
        op: &'static str,
        /// Тип левого операнда.
        left: ExprType,
        /// Тип правого операнда.
        right: ExprType,
    },
    /// Общее несоответствие статических типов выражения или таблицы.
    #[error("несоответствие типов ({context}): ожидалось {expected}, получено {actual}")]
    TypeMismatch {
        /// Контекст проверки.
        context: String,
        /// Ожидаемый тип.
        expected: String,
        /// Фактический тип.
        actual: String,
    },
    /// Некорректное определение осей, ключей, ячеек или модификаторов `SmartTable`.
    #[error("некорректная таблица SmartTable `{table_id}`: {reason}")]
    InvalidTableDefinition {
        /// Идентификатор таблицы.
        table_id: String,
        /// Причина ошибки.
        reason: String,
    },
}

/// Форматирует список таблиц цикла с усечением до 16 имён (защита от log flooding).
fn fmt_cycle(ids: &[String]) -> String {
    let head: Vec<&str> = ids.iter().take(16).map(String::as_str).collect();
    let s = head.join(", ");
    match ids.len().checked_sub(16) {
        Some(n) if n > 0 => format!("{s}, ... (+{n})"),
        _ => s,
    }
}
/// Компактная проекция числовых `ExprType` для алгебры размерностей `SI`.
#[derive(Clone, Copy)]
pub(crate) enum NumKind {
    Int,
    Rat,
    Qty(Pq),
}
/// Извлекает числовую проекцию `NumKind` из `ExprType`.
pub(crate) const fn as_num(ty: &ExprType) -> Option<NumKind> {
    use self::{ExprType as E, NumKind as N, PropertyType as P};
    match ty {
        E::Property(P::ScalarInt) => Some(N::Int),
        E::Rational => Some(N::Rat),
        E::Property(P::ScalarQuantity { quantity: q, .. }) => Some(N::Qty(*q)),
        _ => None,
    }
}
/// Строит канонический тип физической величины `ScalarQuantity`.
const fn qty(quantity: Pq) -> ExprType {
    ExprType::Property(PropertyType::ScalarQuantity {
        quantity,
        canonical_unit: quantity.canonical_unit(),
    })
}
/// Проверяет, относится ли размерность к безразмерным (`Dimensionless` или `Slope`).
const fn is_dimless(q: Pq) -> bool {
    matches!(q, Pq::Dimensionless | Pq::Slope)
}
/// Проверяет совместимость безразмерного скаляра (`Int` или `Rational`) с размерностью `q`.
pub(crate) const fn scalar_compat_qty(q: Pq) -> bool {
    is_dimless(q) || matches!(q, Pq::Count)
}
/// Единая таблица соотношений `a * b = c` для умножения и обратного деления размерностей `SI`.
pub(crate) const SI_MUL_RULES: &[(Pq, Pq, Pq)] = {
    use self::Pq::{
        self as Q, ThermalConductivity as Tc, ThermalResistance as Tr, ThermalTransmittance as Tt,
    };
    &[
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
        (Tc, Tr, Q::Length),
        (Tt, Tr, Q::Dimensionless),
    ]
};
/// Вычисляет результирующую размерность `SI` для умножения (`mul`) или деления (`!mul`).
pub(crate) fn si_mul_div(mul: bool, a: Pq, b: Pq) -> Option<Pq> {
    if mul {
        if a == Pq::Dimensionless || (a == Pq::Slope && b != Pq::Dimensionless) {
            return Some(b);
        }
        if is_dimless(b) {
            return Some(a);
        }
        let f = |&(x, y, z)| ((x == a && y == b) || (x == b && y == a)).then_some(z);
        return SI_MUL_RULES.iter().find_map(f);
    }
    match (a == b, is_dimless(b)) {
        (true, _) => Some(Pq::Dimensionless),
        (_, true) => Some(a),
        _ => SI_MUL_RULES.iter().find_map(|&(x, y, z)| {
            (z == a && x == b)
                .then_some(y)
                .or_else(|| (z == a && y == b).then_some(x))
        }),
    }
}
/// Вычисляет общий числовой тип двух совместимых проекций (`allow_count` разрешает `Int/Rat <-> Count`).
fn common_num_type(a: NumKind, b: NumKind, allow_count: bool) -> Option<ExprType> {
    use self::NumKind as N;
    let ok = |q| is_dimless(q) || (allow_count && q == Pq::Count);
    match (a, b) {
        (N::Int, N::Int) => Some(ExprType::Property(PropertyType::ScalarInt)),
        (N::Int | N::Rat, N::Int | N::Rat) => Some(ExprType::Rational),
        (N::Int | N::Rat, N::Qty(q)) | (N::Qty(q), N::Int | N::Rat) if ok(q) => Some(qty(q)),
        (N::Qty(Pq::Dimensionless), N::Qty(Pq::Slope))
        | (N::Qty(Pq::Slope), N::Qty(Pq::Dimensionless)) => Some(qty(Pq::Slope)),
        (N::Qty(x), N::Qty(y)) if x == y => Some(qty(x)),
        _ => None,
    }
}
/// Проверяет совместимость единицы измерения `u` с числовым `ExprType`.
pub(crate) const fn unit_compatible_with_expr_type(u: UnitOfMeasure, ty: &ExprType) -> bool {
    use self::{ExprType as E, PropertyType as P};
    match ty {
        E::Property(P::ScalarQuantity { quantity: q, .. } | P::Range { quantity: q, .. }) => {
            u.is_compatible_with(*q)
        }
        E::Property(P::ScalarInt) => matches!(u.quantity(), Pq::Dimensionless | Pq::Count),
        E::Rational => u.is_compatible_with(Pq::Dimensionless),
        _ => false,
    }
}
/// Алгебра размерностей `SI` для сложения (`is_add`) и вычитания (`!is_add`).
pub(crate) fn check_add_sub(left: &ExprType, right: &ExprType, is_add: bool) -> Option<ExprType> {
    use self::NumKind::Qty as Q;
    match (as_num(left)?, as_num(right)?) {
        (Q(Pq::Temperature), Q(Pq::Temperature)) => (!is_add).then_some(qty(Pq::TemperatureDelta)),
        (Q(Pq::Temperature), Q(Pq::TemperatureDelta)) => Some(qty(Pq::Temperature)),
        (Q(Pq::TemperatureDelta), Q(Pq::Temperature)) => is_add.then_some(qty(Pq::Temperature)),
        (Q(Pq::Temperature), _) | (_, Q(Pq::Temperature)) => None,
        (a, b) => common_num_type(a, b, true),
    }
}
/// Алгебра размерностей `SI` для умножения (`is_mul`) и деления (`!is_mul`; `Temperature` запрещена).
pub(crate) fn check_mul_div(left: &ExprType, right: &ExprType, is_mul: bool) -> Option<ExprType> {
    use self::NumKind as N;
    match (as_num(left)?, as_num(right)?) {
        (N::Qty(Pq::Temperature), _) | (_, N::Qty(Pq::Temperature)) => None,
        (N::Int, N::Int) if is_mul => Some(ExprType::Property(PropertyType::ScalarInt)),
        (N::Int | N::Rat, N::Int | N::Rat) => Some(ExprType::Rational),
        (N::Qty(q), N::Int | N::Rat) => Some(qty(q)),
        (N::Int | N::Rat, N::Qty(q)) if is_mul => Some(qty(q)),
        (N::Int | N::Rat, N::Qty(q)) => si_mul_div(false, Pq::Dimensionless, q).map(qty),
        (N::Qty(a), N::Qty(b)) => si_mul_div(is_mul, a, b).map(qty),
    }
}
/// Проверяет числовую совместимость `l` с проекцией `b` (включая `Int/Rat <-> Count`).
fn num_compat(l: &ExprType, b: NumKind) -> bool {
    as_num(l).is_some_and(|a| common_num_type(a, b, true).is_some())
}
/// Проверяет совместимость `l` со слотом `PropertyType` без клонирования (`eq`: также `==`/`!=`).
fn prop_compat(l: &ExprType, out: &PropertyType, eq: bool) -> bool {
    use self::{ExprType::Property as E, NumKind as N, PropertyType as P};
    match (l, out) {
        (_, P::ScalarQuantity { quantity: q, .. }) => num_compat(l, N::Qty(*q)),
        (_, P::ScalarInt) => num_compat(l, N::Int),
        (E(P::ScalarDate), P::ScalarDate) => true,
        (E(P::ScalarBool), P::ScalarBool)
        | (E(P::ScalarString), P::ScalarString)
        | (E(P::ScalarEnum { .. }), P::ScalarEnum { .. })
        | (E(P::FireRating), P::FireRating) => eq,
        _ => false,
    }
}
/// Проверяет, совместимы ли два типа для упорядоченного сравнения (`<`, `<=`, `>`, `>=`).
pub(crate) fn types_ordered_comparable(l: &ExprType, r: &ExprType) -> bool {
    match r {
        ExprType::Property(p) => prop_compat(l, p, false),
        ExprType::Rational => num_compat(l, NumKind::Rat),
        ExprType::ClassRef => false,
    }
}
/// Проверяет, совместимы ли два типа для сравнения на равенство (`==`, `!=`, `InSet`).
pub(crate) fn types_eq_comparable(l: &ExprType, r: &ExprType) -> bool {
    match r {
        ExprType::Property(p) => prop_compat(l, p, true),
        ExprType::Rational => num_compat(l, NumKind::Rat),
        ExprType::ClassRef => matches!(l, ExprType::ClassRef),
    }
}
/// Объединяет типы веток `then` и `else` в `Expr::If` (без неявного промоута `Int/Rat` в `Count`).
pub(crate) fn unify_branch_types(a: &ExprType, b: &ExprType) -> Option<ExprType> {
    use self::{ExprType::Property as P, PropertyType::ScalarEnum as E};
    if a == b {
        return Some(a.clone());
    }
    if let (P(E { allowed_values: va }), P(E { allowed_values: vb })) = (a, b) {
        let (mut seen, mut allowed_values) = (HashSet::new(), Vec::new());
        if !va.is_empty() && !vb.is_empty() {
            for v in va.iter().chain(vb).filter(|v| seen.insert(v.as_str())) {
                if allowed_values.len() >= MAX_IN_SET_ITEMS {
                    return None;
                }
                allowed_values.push(v.clone());
            }
        }
        return Some(P(E { allowed_values }));
    }
    common_num_type(as_num(a)?, as_num(b)?, false)
}
/// Проверяет направленную допустимость присвоения выражения типа `actual` в слот типа `target`.
pub(crate) fn assignable_to(actual: &ExprType, target: &PropertyType) -> bool {
    use self::{ExprType::Property as P, PropertyType as T};
    match (actual, target) {
        (a, T::ScalarInt) => matches!(a, P(T::ScalarInt)),
        (P(T::ScalarInt) | ExprType::Rational, T::ScalarQuantity { quantity: q, .. }) => {
            is_dimless(*q)
        }
        (P(T::ScalarEnum { allowed_values: a }), T::ScalarEnum { allowed_values: t }) => {
            if t.is_empty() {
                return true;
            }
            let hs: Option<HashSet<&str>> =
                (t.len() > 8).then(|| t.iter().map(String::as_str).collect());
            !a.is_empty()
                && a.iter().all(|v| {
                    hs.as_ref()
                        .map_or_else(|| t.contains(v), |s| s.contains(v.as_str()))
                })
        }
        (_, T::ScalarEnum { .. } | T::Range { .. }) => false,
        _ => prop_compat(actual, target, true),
    }
}
/// Проверяет совместимость `target_expr`, `TableCmpOp` и `SmartTable.output_type` без клонирования.
pub(crate) fn table_cmp_compatible(target: &ExprType, cmp: TableCmpOp, out: &PropertyType) -> bool {
    use self::{NumKind::Qty as Q, PropertyType as P, TableCmpOp as C};
    match cmp {
        C::MeetsFireRating => target.is_fire_rating() && matches!(out, P::FireRating),
        C::InRange => matches!(out, P::Range { quantity: q, .. } if num_compat(target, Q(*q))),
        C::Lt | C::Le | C::Gt | C::Ge => prop_compat(target, out, false),
        C::Eq | C::Neq => prop_compat(target, out, true),
    }
}
/// Проверяет допустимость округления `Round` для типа, шага `step` и целевой единицы `SI`.
pub(crate) fn validate_round_type(
    ty: &ExprType,
    step: &ExactRational,
    unit: Option<UnitOfMeasure>,
    ctx: &str,
) -> Result<ExprType, TypeError> {
    use self::UnitOfMeasure as U;
    let err = |expected, actual| TypeError::TypeMismatch {
        context: ctx.into(),
        expected,
        actual,
    };
    let Some(num) = as_num(ty) else {
        return Err(err("числовой тип для Round".to_owned(), ty.kind_name()));
    };
    let bad_u = |u: U| err(format!("единица для {}", ty.kind_name()), format!("{u:?}"));
    match num {
        NumKind::Qty(Pq::Temperature) => matches!(unit, Some(U::Celsius | U::Fahrenheit))
            .then(|| ty.clone())
            .ok_or(TypeError::TemperatureRoundRequiresUnit),
        NumKind::Qty(q) => match unit {
            Some(dst) if !dst.is_compatible_with(q) => Err(bad_u(dst)),
            _ => Ok(ty.clone()),
        },
        NumKind::Int | NumKind::Rat => match unit {
            Some(dst) if scalar_compat_qty(dst.quantity()) => Ok(qty(dst.quantity())),
            Some(dst) => Err(bad_u(dst)),
            None if step.is_integer() => Ok(ExprType::Property(PropertyType::ScalarInt)),
            None => Ok(ExprType::Rational),
        },
    }
}
/// Проверяет совместимость типа аргумента `ExprType` с осью таблицы `TableAxis`.
pub(crate) fn axis_accepts_expr_type(axis: &TableAxis, arg_ty: &ExprType) -> bool {
    use self::{ExprType as E, NumKind as N, PropertyType as P, TableDomain as D};
    match &axis.domain {
        D::RationalRange { .. } => match (axis.unit, as_num(arg_ty)) {
            (Some(u), Some(N::Qty(q))) => u.is_compatible_with(q),
            (Some(u), Some(N::Rat | N::Int)) => scalar_compat_qty(u.quantity()),
            (None, Some(N::Rat | N::Int)) => true,
            (None, Some(N::Qty(q))) => is_dimless(q),
            _ => false,
        },
        D::IntRange { .. } => {
            matches!(as_num(arg_ty), Some(N::Int | N::Qty(Pq::Count)))
                && matches!(axis.unit, None | Some(UnitOfMeasure::Piece))
        }
        D::EnumSet { .. } => matches!(arg_ty, E::Property(P::ScalarEnum { .. } | P::ScalarString)),
        D::BoolDomain => arg_ty.is_bool(),
        D::Ontology(_) => matches!(arg_ty, E::ClassRef),
    }
}
