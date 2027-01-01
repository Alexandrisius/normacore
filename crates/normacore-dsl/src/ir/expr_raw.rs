//! Непроверенный DTO `RawExpr` и линейная $O(N)$ валидация дерева выражений при десериализации.

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PropId, RelationId, RoleId, RoundMode, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::expr::{
    AggregateOp, BinaryOp, Expr, UnaryOp, validate_aggregate_header, validate_spatial_param_names,
};
use crate::ir::types::{
    AggregationScope, IrValidationError, LiteralValue, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_TABLE_AXES, ProjectContextField, SiteContextField, SpatialLocality,
    SpatialPredicateKind, check_limit, validate_ident, validate_ontology_scope,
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

/// Итеративный `Drop` для `RawExpr` без stack overflow (`Vec::new()` имеет 0 heap-аллокаций).
impl Drop for RawExpr {
    fn drop(&mut self) {
        if self.is_leaf() {
            return;
        }
        let mut stack = Vec::new();
        drain_raw_children(self, &mut stack);
        while let Some(mut node) = stack.pop() {
            drain_raw_children(&mut node, &mut stack);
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
}

/// Переносит не-листовых детей `RawExpr` в стек, оставляя на месте листья/пустые контейнеры.
fn drain_raw_children(node: &mut RawExpr, stack: &mut Vec<RawExpr>) {
    let mut take_boxes = |boxes: &mut [&mut Box<RawExpr>]| {
        for b in boxes {
            if !b.is_leaf() {
                stack.push(std::mem::replace(b.as_mut(), RawExpr::SelfClass));
            }
        }
    };
    match node {
        RawExpr::Unary { expr, .. } | RawExpr::Round { expr, .. } | RawExpr::InSet { expr, .. } => {
            take_boxes(&mut [expr]);
        }
        RawExpr::Binary { left, right, .. } => take_boxes(&mut [left, right]),
        RawExpr::If {
            cond,
            then_branch,
            else_branch,
        } => take_boxes(&mut [cond, then_branch, else_branch]),
        RawExpr::InRange { expr, min, max, .. } => take_boxes(&mut [expr, min, max]),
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

/// Однопроходно ($O(N)$) валидирует и конвертирует `RawExpr` в `Expr` (стек `<= MAX_EXPR_DEPTH`).
fn validate_and_convert_raw(
    raw: &mut RawExpr,
    depth: usize,
    nodes: &mut usize,
) -> Result<Expr, IrValidationError> {
    if depth > MAX_EXPR_DEPTH {
        return Err(IrValidationError::ExprDepthExceeded {
            max: MAX_EXPR_DEPTH,
        });
    }
    *nodes += 1;
    if *nodes > MAX_EXPR_NODES {
        return Err(IrValidationError::ExprNodesExceeded {
            max: MAX_EXPR_NODES,
        });
    }
    let next = depth + 1;
    let conv_box = |b: &mut Box<RawExpr>, n: &mut usize| -> Result<Box<Expr>, IrValidationError> {
        let mut child = std::mem::replace(b.as_mut(), RawExpr::SelfClass);
        Ok(Box::new(validate_and_convert_raw(&mut child, next, n)?))
    };
    match raw {
        RawExpr::Literal(v) => {
            v.validate()?;
            Ok(Expr::Literal(std::mem::replace(
                v,
                LiteralValue::Bool(false),
            )))
        }
        RawExpr::SelfProp(p) => Ok(Expr::SelfProp(*p)),
        RawExpr::SelfClass => Ok(Expr::SelfClass),
        RawExpr::VarProp { var, prop } => {
            validate_ident("var_prop.var", var)?;
            Ok(Expr::VarProp {
                var: std::mem::take(var),
                prop: *prop,
            })
        }
        RawExpr::RelatedProp { relation, prop } => Ok(Expr::RelatedProp {
            relation: *relation,
            prop: *prop,
        }),
        RawExpr::ProjectField(f) => Ok(Expr::ProjectField(*f)),
        RawExpr::SiteField(f) => Ok(Expr::SiteField(*f)),
        RawExpr::HasRole(r) => Ok(Expr::HasRole(*r)),
        RawExpr::IsClass(c) => Ok(Expr::IsClass(*c)),
        RawExpr::Unary { op, expr } => Ok(Expr::Unary {
            op: *op,
            expr: conv_box(expr, nodes)?,
        }),
        RawExpr::Binary { op, left, right } => Ok(Expr::Binary {
            op: *op,
            left: conv_box(left, nodes)?,
            right: conv_box(right, nodes)?,
        }),
        RawExpr::Round {
            expr,
            step,
            unit,
            mode,
        } => {
            if !step.is_positive() {
                return Err(IrValidationError::NonPositiveRoundStep);
            }
            crate::tables::axis_ops::check_rational_bits(step)
                .map_err(|_| IrValidationError::InvalidScope("превышен лимит битности числа"))?;
            Ok(Expr::Round {
                expr: conv_box(expr, nodes)?,
                step: std::mem::take(step),
                unit: *unit,
                mode: *mode,
            })
        }
        RawExpr::If {
            cond,
            then_branch,
            else_branch,
        } => Ok(Expr::If {
            cond: conv_box(cond, nodes)?,
            then_branch: conv_box(then_branch, nodes)?,
            else_branch: conv_box(else_branch, nodes)?,
        }),
        RawExpr::InRange {
            expr,
            min,
            max,
            inclusive_min,
            inclusive_max,
        } => Ok(Expr::InRange {
            expr: conv_box(expr, nodes)?,
            min: conv_box(min, nodes)?,
            max: conv_box(max, nodes)?,
            inclusive_min: *inclusive_min,
            inclusive_max: *inclusive_max,
        }),
        RawExpr::InSet { expr, values } => {
            check_limit("in_set", values.len(), MAX_IN_SET_ITEMS)?;
            values.iter().try_for_each(LiteralValue::validate)?;
            Ok(Expr::InSet {
                expr: conv_box(expr, nodes)?,
                values: std::mem::take(values),
            })
        }
        RawExpr::TableLookup { table_id, args } => {
            validate_ident("table_lookup.table_id", table_id)?;
            check_limit("table_lookup_args", args.len(), MAX_TABLE_AXES)?;
            let conv_args = std::mem::take(args)
                .into_iter()
                .map(|mut a| validate_and_convert_raw(&mut a, next, nodes))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Expr::TableLookup {
                table_id: std::mem::take(table_id),
                args: conv_args,
            })
        }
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
        } => {
            validate_aggregate_header(
                *op,
                var,
                target_scope,
                *group_by,
                body.is_some(),
                *result_unit,
            )?;
            let filter = filter
                .take()
                .map(|mut b| conv_box(&mut b, nodes))
                .transpose()?;
            let body = body
                .take()
                .map(|mut b| conv_box(&mut b, nodes))
                .transpose()?;
            Ok(Expr::Aggregate {
                op: *op,
                var: std::mem::take(var),
                target_scope: std::mem::take(target_scope),
                via_relation: *via_relation,
                agg_scope: *agg_scope,
                group_by: *group_by,
                filter,
                body,
                result_unit: *result_unit,
            })
        }
        RawExpr::SpatialCall {
            predicate,
            locality,
            target_scope,
            params,
        } => {
            validate_spatial_param_names(params.iter().map(|(n, _)| n.as_str()))?;
            target_scope
                .as_ref()
                .map_or(Ok(()), validate_ontology_scope)?;
            let conv_params = std::mem::take(params)
                .into_iter()
                .map(|(k, mut v)| Ok((k, validate_and_convert_raw(&mut v, next, nodes)?)))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Expr::SpatialCall {
                predicate: *predicate,
                locality: *locality,
                target_scope: target_scope.take(),
                params: conv_params,
            })
        }
    }
}

impl TryFrom<RawExpr> for Expr {
    type Error = IrValidationError;

    fn try_from(mut raw: RawExpr) -> Result<Self, Self::Error> {
        let mut nodes = 0usize;
        validate_and_convert_raw(&mut raw, 1, &mut nodes)
    }
}
