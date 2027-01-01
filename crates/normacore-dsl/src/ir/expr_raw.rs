//! Непроверенный DTO `RawExpr` и линейная $O(N)$ валидация дерева выражений при десериализации.

use normacore_core::{
    ClassId, ExactRational, OntologyScope, PropId, RelationId, RoleId, RoundMode, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::expr::{AggregateOp, BinaryOp, Expr, UnaryOp};
use crate::ir::types::{
    AggregationScope, IrValidationError, LiteralValue, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_TABLE_AXES, ProjectContextField, SiteContextField, SpatialLocality,
    SpatialPredicateKind,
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
    /// Первичный класс `ClassId` проверяемой сущности `self`.
    SelfClass,
    /// Свойство связанной переменной `var` внутри `Aggregate`.
    VarProp { var: String, prop: PropId },
    /// Свойство объекта, связанного с `self` по функциональной связи (`cardinality.max == 1`).
    RelatedProp { relation: RelationId, prop: PropId },
    /// Поле нормативного контекста проекта `ProjectContextData`.
    ProjectField(ProjectContextField),
    /// Поле контекста площадки `SiteContextData`.
    SiteField(SiteContextField),
    /// Проверка наличия нормативной роли у `self`.
    HasRole(RoleId),
    /// Проверка принадлежности `self` классу `ClassId` (с учётом наследования).
    IsClass(ClassId),
    /// Унарная операция.
    Unary { op: UnaryOp, expr: Box<Self> },
    /// Бинарная операция.
    Binary {
        op: BinaryOp,
        left: Box<Self>,
        right: Box<Self>,
    },
    /// Явное округление (`ExactRational::round_to_step`), единое в VM и `Z3`.
    Round {
        expr: Box<Self>,
        step: ExactRational,
        unit: Option<UnitOfMeasure>,
        mode: RoundMode,
    },
    /// Строго ленивое ветвление (`cond -> then_branch else else_branch`).
    If {
        cond: Box<Self>,
        then_branch: Box<Self>,
        else_branch: Box<Self>,
    },
    /// Проверка принадлежности диапазону (`min <= expr <= max`).
    InRange {
        expr: Box<Self>,
        min: Box<Self>,
        max: Box<Self>,
        inclusive_min: bool,
        inclusive_max: bool,
    },
    /// Проверка принадлежности конечному множеству литералов.
    InSet {
        expr: Box<Self>,
        values: Vec<LiteralValue>,
    },
    /// Скалярный запрос значения таблицы `SmartTable`.
    TableLookup { table_id: String, args: Vec<Self> },
    /// Ограниченный квантор или агрегация по области `AggregationScope`.
    Aggregate {
        op: AggregateOp,
        var: String,
        target_scope: OntologyScope,
        via_relation: Option<RelationId>,
        agg_scope: AggregationScope,
        group_by: Option<PropId>,
        filter: Option<Box<Self>>,
        body: Option<Box<Self>>,
        result_unit: Option<UnitOfMeasure>,
    },
    /// Вызов внешнего геометрического 3D-предиката (`SpatialOracle`).
    SpatialCall {
        predicate: SpatialPredicateKind,
        locality: SpatialLocality,
        target_scope: Option<OntologyScope>,
        params: Vec<(String, Self)>,
    },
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
            RawExpr::TableLookup { args, .. } => {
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
            RawExpr::Aggregate { filter, body, .. } => {
                if let Some(b) = body {
                    stack.push((b, next));
                }
                if let Some(f) = filter {
                    stack.push((f, next));
                }
            }
            RawExpr::SpatialCall { params, .. } => {
                for (_, p) in params.iter().rev() {
                    stack.push((p, next));
                }
            }
            RawExpr::SelfProp(_)
            | RawExpr::SelfClass
            | RawExpr::VarProp { .. }
            | RawExpr::RelatedProp { .. }
            | RawExpr::ProjectField(_)
            | RawExpr::SiteField(_)
            | RawExpr::HasRole(_)
            | RawExpr::IsClass(_) => {}
        }
    }
    Ok(())
}

/// Преобразует уже проверенный по глубине (`<= MAX_EXPR_DEPTH`) `RawExpr` в `Expr` за $O(N)$.
fn convert_validated_raw(raw: RawExpr) -> Expr {
    match raw {
        RawExpr::Literal(v) => Expr::Literal(v),
        RawExpr::SelfProp(p) => Expr::SelfProp(p),
        RawExpr::SelfClass => Expr::SelfClass,
        RawExpr::VarProp { var, prop } => Expr::VarProp { var, prop },
        RawExpr::RelatedProp { relation, prop } => Expr::RelatedProp { relation, prop },
        RawExpr::ProjectField(f) => Expr::ProjectField(f),
        RawExpr::SiteField(f) => Expr::SiteField(f),
        RawExpr::HasRole(r) => Expr::HasRole(r),
        RawExpr::IsClass(c) => Expr::IsClass(c),
        RawExpr::Unary { op, expr } => Expr::Unary {
            op,
            expr: Box::new(convert_validated_raw(*expr)),
        },
        RawExpr::Binary { op, left, right } => Expr::Binary {
            op,
            left: Box::new(convert_validated_raw(*left)),
            right: Box::new(convert_validated_raw(*right)),
        },
        RawExpr::Round {
            expr,
            step,
            unit,
            mode,
        } => Expr::Round {
            expr: Box::new(convert_validated_raw(*expr)),
            step,
            unit,
            mode,
        },
        RawExpr::If {
            cond,
            then_branch,
            else_branch,
        } => Expr::If {
            cond: Box::new(convert_validated_raw(*cond)),
            then_branch: Box::new(convert_validated_raw(*then_branch)),
            else_branch: Box::new(convert_validated_raw(*else_branch)),
        },
        RawExpr::InRange {
            expr,
            min,
            max,
            inclusive_min,
            inclusive_max,
        } => Expr::InRange {
            expr: Box::new(convert_validated_raw(*expr)),
            min: Box::new(convert_validated_raw(*min)),
            max: Box::new(convert_validated_raw(*max)),
            inclusive_min,
            inclusive_max,
        },
        RawExpr::InSet { expr, values } => Expr::InSet {
            expr: Box::new(convert_validated_raw(*expr)),
            values,
        },
        RawExpr::TableLookup { table_id, args } => Expr::TableLookup {
            table_id,
            args: args.into_iter().map(convert_validated_raw).collect(),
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
            op,
            var,
            target_scope,
            via_relation,
            agg_scope,
            group_by,
            filter: filter.map(|e| Box::new(convert_validated_raw(*e))),
            body: body.map(|e| Box::new(convert_validated_raw(*e))),
            result_unit,
        },
        RawExpr::SpatialCall {
            predicate,
            locality,
            target_scope,
            params,
        } => Expr::SpatialCall {
            predicate,
            locality,
            target_scope,
            params: params
                .into_iter()
                .map(|(k, v)| (k, convert_validated_raw(v)))
                .collect(),
        },
    }
}

impl TryFrom<RawExpr> for Expr {
    type Error = IrValidationError;

    fn try_from(raw: RawExpr) -> Result<Self, Self::Error> {
        validate_raw_expr(&raw)?;
        Ok(convert_validated_raw(raw))
    }
}
