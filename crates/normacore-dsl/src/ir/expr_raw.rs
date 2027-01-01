//! Непроверенный DTO `RawExpr` и линейная $O(N)$ валидация дерева выражений при десериализации.

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PropId, RelationId, RoleId, RoundMode, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::expr::{AggregateOp, BinaryOp, Expr, UnaryOp, validate_aggregate_header};
use crate::ir::types::{
    AggregationScope, IrValidationError, LiteralValue, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES, ProjectContextField, SiteContextField,
    SpatialLocality, SpatialPredicateKind, check_limit, validate_ident, validate_ontology_scope,
};

/// Непроверенный DTO для линейной $O(N)$ валидирующей десериализации `Expr` без $O(N^2)$.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(rename = "Expr")]
#[serde(rename_all = "snake_case")]
pub(crate) enum RawExpr {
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

/// Итеративный `Drop` для `RawExpr` без stack overflow и повторных аллокаций `Vec`.
impl Drop for RawExpr {
    fn drop(&mut self) {
        if !self.needs_drain() {
            return;
        }
        let mut stack = Vec::new();
        drain_raw_children(self, &mut stack);
        while let Some(mut node) = stack.pop() {
            if node.needs_drain() {
                drain_raw_children(&mut node, &mut stack);
            }
        }
    }
}

impl RawExpr {
    /// Возвращает `true` для листового узла без вложенных `RawExpr`.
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

/// Переносит не-листовых детей `RawExpr` в стек, оставляя на месте листья/пустые контейнеры.
fn drain_raw_children(node: &mut RawExpr, stack: &mut Vec<RawExpr>) {
    let mut take_box = |b: &mut Box<RawExpr>| {
        if !b.is_leaf() {
            stack.push(std::mem::replace(b.as_mut(), RawExpr::SelfClass));
        }
    };
    match node {
        RawExpr::Unary { expr, .. } | RawExpr::Round { expr, .. } | RawExpr::InSet { expr, .. } => {
            take_box(expr);
        }
        RawExpr::Binary { left, right, .. } => {
            take_box(left);
            take_box(right);
        }
        RawExpr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            take_box(cond);
            take_box(then_branch);
            take_box(else_branch);
        }
        RawExpr::InRange { expr, min, max, .. } => {
            take_box(expr);
            take_box(min);
            take_box(max);
        }
        RawExpr::TableLookup { args, .. } => stack.extend(std::mem::take(args)),
        RawExpr::Aggregate { filter, body, .. } => {
            stack.extend(filter.take().into_iter().chain(body.take()).map(|b| *b));
        }
        RawExpr::SpatialCall { params, .. } => {
            stack.extend(std::mem::take(params).into_iter().map(|(_, e)| e));
        }
        _ => {}
    }
}

/// Итеративно проверяет `RawExpr` за $O(N)$ на лимиты глубины, числа узлов и локальные инварианты.
fn validate_raw_expr(root: &RawExpr) -> Result<(), IrValidationError> {
    let mut stack = vec![(root, 1usize)];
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
            RawExpr::Literal(lit) => lit.validate()?,
            RawExpr::Unary { expr, .. } => stack.push((expr, next)),
            RawExpr::Binary { left, right, .. } => {
                stack.push((right, next));
                stack.push((left, next));
            }
            RawExpr::Round { expr, step, .. } => {
                if !step.is_positive() {
                    return Err(IrValidationError::NonPositiveRoundStep);
                }
                stack.push((expr, next));
            }
            RawExpr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                stack.push((else_branch, next));
                stack.push((then_branch, next));
                stack.push((cond, next));
            }
            RawExpr::InRange { expr, min, max, .. } => {
                stack.push((max, next));
                stack.push((min, next));
                stack.push((expr, next));
            }
            RawExpr::InSet { expr, values } => {
                check_limit("in_set", values.len(), MAX_IN_SET_ITEMS)?;
                for lit in values {
                    lit.validate()?;
                }
                stack.push((expr, next));
            }
            RawExpr::TableLookup { table_id, args } => {
                validate_ident("table_lookup.table_id", table_id)?;
                check_limit("table_lookup_args", args.len(), MAX_TABLE_AXES)?;
                for arg in args.iter().rev() {
                    stack.push((arg, next));
                }
            }
            RawExpr::Aggregate {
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
            RawExpr::SpatialCall {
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
            RawExpr::VarProp { var, .. } => validate_ident("var_prop.var", var)?,
            RawExpr::SelfProp(_)
            | RawExpr::SelfClass
            | RawExpr::RelatedProp { .. }
            | RawExpr::ProjectField(_)
            | RawExpr::SiteField(_)
            | RawExpr::HasRole(_)
            | RawExpr::IsClass(_) => {}
        }
    }
    Ok(())
}

/// Преобразует уже проверенный по глубине (`<= MAX_EXPR_DEPTH`) `RawExpr` в `Expr` за $O(N)$
/// с опустошением контейнеров и заменой `Box`-детей на `SelfClass` (`0` аллокаций при `Drop`).
fn convert_validated_raw(raw: &mut RawExpr) -> Expr {
    let conv_box = |b: &mut Box<RawExpr>| {
        let mut child = std::mem::replace(b.as_mut(), RawExpr::SelfClass);
        Box::new(convert_validated_raw(&mut child))
    };
    match raw {
        RawExpr::Literal(v) => Expr::Literal(std::mem::replace(v, LiteralValue::Bool(false))),
        RawExpr::SelfProp(p) => Expr::SelfProp(*p),
        RawExpr::SelfClass => Expr::SelfClass,
        RawExpr::VarProp { var, prop } => Expr::VarProp {
            var: std::mem::take(var),
            prop: *prop,
        },
        RawExpr::RelatedProp { relation, prop } => Expr::RelatedProp {
            relation: *relation,
            prop: *prop,
        },
        RawExpr::ProjectField(f) => Expr::ProjectField(*f),
        RawExpr::SiteField(f) => Expr::SiteField(*f),
        RawExpr::HasRole(r) => Expr::HasRole(*r),
        RawExpr::IsClass(c) => Expr::IsClass(*c),
        RawExpr::Unary { op, expr } => Expr::Unary {
            op: *op,
            expr: conv_box(expr),
        },
        RawExpr::Binary { op, left, right } => Expr::Binary {
            op: *op,
            left: conv_box(left),
            right: conv_box(right),
        },
        RawExpr::Round {
            expr,
            step,
            unit,
            mode,
        } => Expr::Round {
            expr: conv_box(expr),
            step: std::mem::take(step),
            unit: *unit,
            mode: *mode,
        },
        RawExpr::If {
            cond,
            then_branch,
            else_branch,
        } => Expr::If {
            cond: conv_box(cond),
            then_branch: conv_box(then_branch),
            else_branch: conv_box(else_branch),
        },
        RawExpr::InRange {
            expr,
            min,
            max,
            inclusive_min,
            inclusive_max,
        } => Expr::InRange {
            expr: conv_box(expr),
            min: conv_box(min),
            max: conv_box(max),
            inclusive_min: *inclusive_min,
            inclusive_max: *inclusive_max,
        },
        RawExpr::InSet { expr, values } => Expr::InSet {
            expr: conv_box(expr),
            values: std::mem::take(values),
        },
        RawExpr::TableLookup { table_id, args } => Expr::TableLookup {
            table_id: std::mem::take(table_id),
            args: std::mem::take(args)
                .into_iter()
                .map(|mut a| convert_validated_raw(&mut a))
                .collect(),
        },
        RawExpr::Aggregate {
            op,
            var,
            target_scope,
            via_relation,
            agg_scope,
            group_by,
            filter,
            body,
            result_unit,
        } => Expr::Aggregate {
            op: *op,
            var: std::mem::take(var),
            target_scope: std::mem::take(target_scope),
            via_relation: *via_relation,
            agg_scope: *agg_scope,
            group_by: *group_by,
            filter: filter.take().map(|mut b| conv_box(&mut b)),
            body: body.take().map(|mut b| conv_box(&mut b)),
            result_unit: *result_unit,
        },
        RawExpr::SpatialCall {
            predicate,
            locality,
            target_scope,
            params,
        } => Expr::SpatialCall {
            predicate: *predicate,
            locality: *locality,
            target_scope: target_scope.take(),
            params: std::mem::take(params)
                .into_iter()
                .map(|(k, mut v)| (k, convert_validated_raw(&mut v)))
                .collect(),
        },
    }
}

impl TryFrom<RawExpr> for Expr {
    type Error = IrValidationError;

    fn try_from(mut raw: RawExpr) -> Result<Self, Self::Error> {
        validate_raw_expr(&raw)?;
        Ok(convert_validated_raw(&mut raw))
    }
}
