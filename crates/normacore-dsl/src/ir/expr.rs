//! Дерево выражений `Expr` в `Core IR` (0 циклов, 0 рекурсии, 0 `f64`).

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PropId, RelationId, RoleId, RoundMode, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ir::expr_raw::RawExpr;
use crate::ir::types::{
    AggregationScope, IrValidationError, LiteralValue, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES, ProjectContextField, SiteContextField,
    SpatialLocality, SpatialPredicateKind, check_limit, validate_ident, validate_ontology_scope,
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

/// Проверяет общие инварианты заголовка `Aggregate` (используется и в `RawExpr`, и в `Expr`).
pub(crate) fn validate_aggregate_header(
    op: AggregateOp,
    var: &str,
    target_scope: &OntologyScope,
    group_by: Option<PropId>,
    has_body: bool,
) -> Result<(), IrValidationError> {
    validate_ident("aggregate.var", var)?;
    if group_by.is_some() && !matches!(op, AggregateOp::All | AggregateOp::Any) {
        return Err(IrValidationError::InvalidExpr(
            "group_by поддерживается только для логических агрегатов All/Any",
        ));
    }
    if !has_body && op != AggregateOp::Count {
        return Err(IrValidationError::InvalidExpr(
            "агрегат (кроме Count) обязан иметь выражение body",
        ));
    }
    validate_ontology_scope(target_scope)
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
                    check_limit("in_set", values.len(), MAX_IN_SET_ITEMS)?;
                    for lit in values {
                        lit.validate()?;
                    }
                    stack.push((expr, next));
                }
                Self::TableLookup { table_id, args } => {
                    validate_ident("table_lookup.table_id", table_id)?;
                    check_limit("table_lookup_args", args.len(), MAX_TABLE_AXES)?;
                    for arg in args.iter().rev() {
                        stack.push((arg, next));
                    }
                }
                Self::Aggregate {
                    op,
                    var,
                    target_scope,
                    group_by,
                    filter,
                    body,
                    ..
                } => {
                    validate_aggregate_header(*op, var, target_scope, *group_by, body.is_some())?;
                    if let Some(b) = body {
                        stack.push((b, next));
                    }
                    if let Some(f) = filter {
                        stack.push((f, next));
                    }
                }
                Self::SpatialCall {
                    target_scope,
                    params,
                    ..
                } => {
                    check_limit("spatial_call_params", params.len(), MAX_SPATIAL_PARAMS)?;
                    if let Some(sc) = target_scope {
                        validate_ontology_scope(sc)?;
                    }
                    for (name, p) in params.iter().rev() {
                        validate_ident("spatial_call.param", name)?;
                        stack.push((p, next));
                    }
                }
                Self::VarProp { var, .. } => validate_ident("var_prop.var", var)?,
                Self::SelfProp(_)
                | Self::SelfClass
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

/// Итеративный `Drop` для `Expr` без stack overflow и повторных аллокаций `Vec`.
impl Drop for Expr {
    fn drop(&mut self) {
        if !self.needs_drain() {
            return;
        }
        let mut stack = Vec::new();
        drain_expr_children(self, &mut stack);
        while let Some(mut node) = stack.pop() {
            if node.needs_drain() {
                drain_expr_children(&mut node, &mut stack);
            }
        }
    }
}

impl Expr {
    /// Возвращает `true` для листового узла, не содержащего вложенных `Expr`.
    const fn is_leaf(&self) -> bool {
        matches!(
            self,
            Self::Literal(_)
                | Self::SelfProp(_)
                | Self::SelfClass
                | Self::VarProp { .. }
                | Self::RelatedProp { .. }
                | Self::ProjectField(_)
                | Self::SiteField(_)
                | Self::HasRole(_)
                | Self::IsClass(_)
        )
    }

    /// Возвращает `true`, если у узла есть не-листовые дети или непустые дочерние контейнеры.
    fn needs_drain(&self) -> bool {
        match self {
            Self::Unary { expr, .. } | Self::Round { expr, .. } | Self::InSet { expr, .. } => {
                !expr.is_leaf()
            }
            Self::Binary { left, right, .. } => !left.is_leaf() || !right.is_leaf(),
            Self::If {
                cond,
                then_branch,
                else_branch,
            } => !cond.is_leaf() || !then_branch.is_leaf() || !else_branch.is_leaf(),
            Self::InRange { expr, min, max, .. } => {
                !expr.is_leaf() || !min.is_leaf() || !max.is_leaf()
            }
            Self::TableLookup { args, .. } => !args.is_empty(),
            Self::Aggregate { filter, body, .. } => filter.is_some() || body.is_some(),
            Self::SpatialCall { params, .. } => !params.is_empty(),
            _ => false,
        }
    }
}

/// Переносит не-листовых детей `Expr` в стек, оставляя на месте листья/пустые контейнеры.
fn drain_expr_children(node: &mut Expr, stack: &mut Vec<Expr>) {
    let mut take_box = |b: &mut Box<Expr>| {
        if !b.is_leaf() {
            stack.push(std::mem::replace(b.as_mut(), Expr::SelfClass));
        }
    };
    match node {
        Expr::Unary { expr, .. } | Expr::Round { expr, .. } | Expr::InSet { expr, .. } => {
            take_box(expr);
        }
        Expr::Binary { left, right, .. } => {
            take_box(left);
            take_box(right);
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            take_box(cond);
            take_box(then_branch);
            take_box(else_branch);
        }
        Expr::InRange { expr, min, max, .. } => {
            take_box(expr);
            take_box(min);
            take_box(max);
        }
        Expr::TableLookup { args, .. } => stack.extend(std::mem::take(args)),
        Expr::Aggregate { filter, body, .. } => {
            stack.extend(filter.take().into_iter().chain(body.take()).map(|b| *b));
        }
        Expr::SpatialCall { params, .. } => {
            stack.extend(std::mem::take(params).into_iter().map(|(_, e)| e));
        }
        _ => {}
    }
}
