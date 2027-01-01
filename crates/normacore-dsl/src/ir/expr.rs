//! Дерево выражений `Expr` в `Core IR` (0 циклов, 0 рекурсии, 0 `f64`).

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PropId, RelationId, RoleId, RoundMode, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ir::expr_raw::RawExpr;
use crate::ir::types::{
    AggregationScope, IrValidationError, LiteralValue, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_TABLE_AXES, ProjectContextField, SiteContextField, SpatialLocality,
    SpatialPredicateKind,
};

/// Унарный оператор выражения `Core IR`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UnaryOp {
    /// Арифметическая смена знака (`-x`).
    Neg,
    /// Трёхзначное логическое отрицание (`!x` в Kleene `K_3 + Err`).
    Not,
    /// Модуль числа или линейной физической величины (`|x|`).
    Abs,
}

/// Бинарный оператор выражения `Core IR`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOp {
    /// Сложение (`+`).
    Add,
    /// Вычитание (`-`).
    Sub,
    /// Умножение (`*`).
    Mul,
    /// Деление (`/` — для `Int / Int` всегда даёт точный `ExactRational`).
    Div,
    /// Равенство (`==`).
    Eq,
    /// Неравенство (`!=`).
    Neq,
    /// Строго меньше (`<`).
    Lt,
    /// Меньше или равно (`<=`).
    Le,
    /// Строго больше (`>`).
    Gt,
    /// Больше или равно (`>=`).
    Ge,
    /// Покомпонентная проверка предела огнестойкости (`actual.meets(required)`).
    MeetsFireRating,
    /// Логическое «И» в Kleene `K_3 + Err`.
    And,
    /// Логическое «ИЛИ» в Kleene `K_3 + Err`.
    Or,
    /// Логическая импликация (`!a || b`) в Kleene `K_3 + Err`.
    Implies,
}

/// Оператор агрегации / ограниченного квантора по выборке связанных объектов.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AggregateOp {
    /// Универсальный квантор («для всех», пустая выборка → `true`).
    All,
    /// Квантор существования («существует хотя бы один», пустая выборка → `false`).
    Any,
    /// Подсчёт числа объектов, удовлетворяющих фильтру (`Int`).
    Count,
    /// Точная сумма значений выражения `body` (пустая выборка → `0` с `result_unit`).
    Sum,
    /// Минимум значений `body` (пустая выборка → `Missing`).
    Min,
    /// Максимум значений `body` (пустая выборка → `Missing`).
    Max,
}

/// Типизированное выражение `Core IR` (без циклов, рекурсии и `f64`, инварианты I6 и I8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawExpr", rename_all = "snake_case")]
pub enum Expr {
    /// Константный литерал.
    Literal(LiteralValue),
    /// Свойство проверяемой сущности `self`.
    SelfProp(PropId),
    /// Первичный класс `ClassId` проверяемой сущности `self` (для `Ontology`-осей таблиц).
    SelfClass,
    /// Свойство связанной переменной `var` внутри `Aggregate`.
    VarProp {
        /// Имя переменной итерации.
        var: String,
        /// Идентификатор свойства.
        prop: PropId,
    },
    /// Свойство объекта, связанного с `self` по функциональной связи (`cardinality.max == 1`).
    RelatedProp {
        /// Идентификатор направленной связи.
        relation: RelationId,
        /// Идентификатор свойства на целевом объекте.
        prop: PropId,
    },
    /// Поле нормативного контекста проекта `ProjectContextData`.
    ProjectField(ProjectContextField),
    /// Поле контекста площадки `SiteContextData`.
    SiteField(SiteContextField),
    /// Проверка наличия нормативной роли у `self`.
    HasRole(RoleId),
    /// Проверка принадлежности `self` классу `ClassId` (с учётом наследования).
    IsClass(ClassId),
    /// Унарная операция.
    Unary {
        /// Унарный оператор.
        op: UnaryOp,
        /// Операнд.
        expr: Box<Self>,
    },
    /// Бинарная операция.
    Binary {
        /// Бинарный оператор.
        op: BinaryOp,
        /// Левый операнд.
        left: Box<Self>,
        /// Правый операнд.
        right: Box<Self>,
    },
    /// Явное округление (`ExactRational::round_to_step`), единое в VM и `Z3`.
    Round {
        /// Округляемое выражение.
        expr: Box<Self>,
        /// Строго положительный шаг округления (`step > 0`).
        step: ExactRational,
        /// Целевая единица СИ (обязательна для абсолютной температуры `Celsius`/`Fahrenheit`).
        unit: Option<UnitOfMeasure>,
        /// Режим округления (`Floor`, `Ceil`, `HalfUp`, `HalfEven`).
        mode: RoundMode,
    },
    /// Строго ленивое ветвление (`cond -> then_branch else else_branch`).
    If {
        /// Булево условие.
        cond: Box<Self>,
        /// Ветка при `Ok(true)`.
        then_branch: Box<Self>,
        /// Ветка при `Ok(false)`.
        else_branch: Box<Self>,
    },
    /// Проверка принадлежности диапазону (`min <= expr <= max`).
    InRange {
        /// Проверяемое выражение.
        expr: Box<Self>,
        /// Нижняя граница.
        min: Box<Self>,
        /// Верхняя граница.
        max: Box<Self>,
        /// Включена ли нижняя граница (`>=` или `>`).
        inclusive_min: bool,
        /// Включена ли верхняя граница (`<=` или `<`).
        inclusive_max: bool,
    },
    /// Проверка принадлежности конечному множеству литералов.
    InSet {
        /// Проверяемое выражение.
        expr: Box<Self>,
        /// Допустимые значения.
        values: Vec<LiteralValue>,
    },
    /// Скалярный запрос значения таблицы `SmartTable`.
    TableLookup {
        /// Идентификатор таблицы в пакете.
        table_id: String,
        /// Выражения аргументов по порядку осей таблицы.
        args: Vec<Self>,
    },
    /// Ограниченный квантор или агрегация по области `AggregationScope`.
    Aggregate {
        /// Оператор агрегации (`All`, `Any`, `Count`, `Sum`, `Min`, `Max`).
        op: AggregateOp,
        /// Имя переменной итерации (доступно внутри `filter` и `body` через `VarProp`).
        var: String,
        /// Область целевых сущностей агрегации.
        target_scope: OntologyScope,
        /// Опциональная направленная связь от `self` к целевым сущностям.
        via_relation: Option<RelationId>,
        /// Контейнерная область агрегации (`PerSpace`, `PerStorey`, ...).
        agg_scope: AggregationScope,
        /// Группировка по свойству (допустима только для логических `All`/`Any`).
        group_by: Option<PropId>,
        /// Опциональный булев фильтр отбора сущностей.
        filter: Option<Box<Self>>,
        /// Выражение, агрегируемое на каждой сущности (опционально только для `Count`).
        body: Option<Box<Self>>,
        /// Единица измерения результата `Sum` на пустой выборке (чтобы сохранить СИ).
        result_unit: Option<UnitOfMeasure>,
    },
    /// Вызов внешнего геометрического 3D-предиката (`SpatialOracle`).
    SpatialCall {
        /// Вид 3D-предиката.
        predicate: SpatialPredicateKind,
        /// Пространственная локальность (тайл/этаж/граф).
        locality: SpatialLocality,
        /// Опциональная область целевых объектов предиката.
        target_scope: Option<OntologyScope>,
        /// Именованные параметры вызова.
        params: Vec<(String, Self)>,
    },
}

impl Expr {
    /// Итеративно проверяет программно построенное выражение на все `DoS`-лимиты и инварианты.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        let mut stack = vec![(self, 1usize)];
        let mut nodes = 0usize;
        while let Some((node, depth)) = stack.pop() {
            if depth > MAX_EXPR_DEPTH {
                return Err(IrValidationError::ExprDepthExceeded {
                    max: MAX_EXPR_DEPTH,
                });
            }
            nodes += 1;
            if nodes > MAX_EXPR_NODES {
                return Err(IrValidationError::ExprNodesExceeded {
                    max: MAX_EXPR_NODES,
                });
            }
            let next = depth + 1;
            match node {
                Self::Literal(lit) => lit.validate()?,
                Self::Unary { expr, .. } => stack.push((expr, next)),
                Self::Binary { left, right, .. } => {
                    stack.push((right, next));
                    stack.push((left, next));
                }
                Self::Round { expr, step, .. } => {
                    if !step.is_positive() {
                        return Err(IrValidationError::NonPositiveRoundStep);
                    }
                    stack.push((expr, next));
                }
                Self::If {
                    cond,
                    then_branch,
                    else_branch,
                } => {
                    stack.push((else_branch, next));
                    stack.push((then_branch, next));
                    stack.push((cond, next));
                }
                Self::InRange { expr, min, max, .. } => {
                    stack.push((max, next));
                    stack.push((min, next));
                    stack.push((expr, next));
                }
                Self::InSet { expr, values } => {
                    if values.len() > MAX_IN_SET_ITEMS {
                        return Err(IrValidationError::CollectionLimitExceeded {
                            kind: "in_set",
                            actual: values.len(),
                            max: MAX_IN_SET_ITEMS,
                        });
                    }
                    for lit in values {
                        lit.validate()?;
                    }
                    stack.push((expr, next));
                }
                Self::TableLookup { args, .. } => {
                    if args.len() > MAX_TABLE_AXES {
                        return Err(IrValidationError::CollectionLimitExceeded {
                            kind: "table_lookup_args",
                            actual: args.len(),
                            max: MAX_TABLE_AXES,
                        });
                    }
                    for arg in args.iter().rev() {
                        stack.push((arg, next));
                    }
                }
                Self::Aggregate { filter, body, .. } => {
                    if let Some(b) = body {
                        stack.push((b, next));
                    }
                    if let Some(f) = filter {
                        stack.push((f, next));
                    }
                }
                Self::SpatialCall { params, .. } => {
                    for (_, p) in params.iter().rev() {
                        stack.push((p, next));
                    }
                }
                Self::SelfProp(_)
                | Self::SelfClass
                | Self::VarProp { .. }
                | Self::RelatedProp { .. }
                | Self::ProjectField(_)
                | Self::SiteField(_)
                | Self::HasRole(_)
                | Self::IsClass(_) => {}
            }
        }
        Ok(())
    }
}
