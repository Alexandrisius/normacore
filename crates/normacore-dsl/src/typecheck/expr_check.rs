//! Проверка выражений `Expr`, бинарных операций `SI` и кванторов `Expr::Aggregate`.

use std::collections::HashSet;

use normacore_core::{OntologyScope, PhysicalQuantity, PropertyType};

use crate::ir::{
    AggregateOp, BinaryOp, Expr, InterpolationMode, IrValidationError, LiteralValue,
    MAX_EXPR_DEPTH, ModifierOp, SmartTable, UnaryOp,
};
use crate::scope::ScopeError;
use crate::typecheck::checker::Checker;
use crate::typecheck::{
    ExprType, MAX_TYPECHECK_ERRORS, NumKind, TypeError, as_num, check_add_sub, check_mul_div,
    prop_eq_comparable, prop_type_kind_name, types_eq_comparable, types_ordered_comparable,
    unify_branch_types, unit_compatible_with_expr_type, validate_round_type,
};

/// Выводит статический тип `TableLookup`: для `ScalarInt` с интерполяцией или дробными
/// модификаторами возвращает `ExprType::Rational` (требуя явного `Round` для целых слотов).
fn table_lookup_expr_type(t: &SmartTable) -> ExprType {
    if t.output_type == PropertyType::ScalarInt {
        let fractional_mod = t.modifiers.iter().any(|m| match &m.op {
            ModifierOp::Scale(r) | ModifierOp::Add(r) => !r.is_integer(),
            ModifierOp::Clamp { min, max } => {
                min.as_ref().is_some_and(|r| !r.is_integer())
                    || max.as_ref().is_some_and(|r| !r.is_integer())
            }
            ModifierOp::OverrideCell(_) => false,
        });
        if t.interpolation != InterpolationMode::ExactMatch || fractional_mod {
            return ExprType::Rational;
        }
    }
    ExprType::Property(t.output_type.clone())
}

impl<'a> Checker<'a> {
    /// Проверяет, что классы и роли `OntologyScope` активны в `OntologyClosure` и не конфликтуют.
    pub(super) fn check_scope_refs(&mut self, scope: &OntologyScope) {
        for &c in scope.include_classes.iter().chain(&scope.exclude_classes) {
            if self.closure.ancestors_of(c).is_none() {
                self.push_err(TypeError::UnknownClass(c));
            }
        }
        for &r in scope.required_roles.iter().chain(&scope.excluded_roles) {
            if self.closure.role_ancestors_of(r).is_none() {
                self.push_err(TypeError::UnknownRole(r));
            }
        }
        let (req, exc) = (&scope.required_roles, &scope.excluded_roles);
        if let Err(e) = crate::scope::inherit::validate_roles(req, exc, self.closure)
            && !matches!(e, crate::scope::ScopeError::UnknownRole(_))
        {
            self.push_err(TypeError::Scope(e));
        }
    }

    /// Валидирует литерал `LiteralValue` (включая существование `Class`) и возвращает его тип.
    fn check_lit(&mut self, lit: &LiteralValue) -> Option<ExprType> {
        if let Err(e) = lit.validate() {
            self.push_err(TypeError::IrValidation(e));
            return None;
        }
        if let LiteralValue::Class(c) = lit
            && self.closure.ancestors_of(*c).is_none()
        {
            self.push_err(TypeError::UnknownClass(*c));
        }
        Some(ExprType::from_literal(lit))
    }

    /// Выводит и проверяет статический тип выражения `Expr` с контролем глубины.
    pub(super) fn check_expr(
        &mut self,
        expr: &'a Expr,
        vars: &mut HashSet<&'a str>,
        ctx: &str,
        depth: usize,
    ) -> Option<ExprType> {
        use Expr as E;
        use PropertyType as P;
        use TypeError as Te;
        if self.errors.len() >= MAX_TYPECHECK_ERRORS {
            return None;
        }
        if depth > MAX_EXPR_DEPTH {
            self.push_err(Te::IrValidation(IrValidationError::ExprDepthExceeded {
                max: MAX_EXPR_DEPTH,
            }));
            return None;
        }
        let next = depth + 1;
        match expr {
            E::Literal(lit) => self.check_lit(lit),
            E::SelfProp(pid) => self.lookup_prop(*pid),
            E::SelfClass => Some(ExprType::ClassRef),
            E::VarProp { var, prop } => {
                if !vars.contains(var.as_str()) {
                    self.push_err(Te::UnboundVariable(var.clone()));
                }
                self.lookup_prop(*prop)
            }
            E::RelatedProp { relation, prop } => {
                match self.graph.relation(*relation) {
                    None => self.push_err(Te::UnknownRelation(*relation)),
                    Some(r) if r.cardinality.max != Some(1) => {
                        self.push_err(Te::RelatedPropRequiresFunctionalRelation(*relation));
                    }
                    Some(_) => {}
                }
                self.lookup_prop(*prop)
            }
            E::ProjectField(f) => Some(ExprType::Property(f.value_type())),
            E::SiteField(f) => Some(ExprType::Property(f.value_type())),
            E::HasRole(rid) => {
                if self.closure.role_ancestors_of(*rid).is_none() {
                    self.push_err(Te::UnknownRole(*rid));
                }
                Some(ExprType::Property(P::ScalarBool))
            }
            E::IsClass(cid) => {
                if self.closure.ancestors_of(*cid).is_none() {
                    self.push_err(Te::UnknownClass(*cid));
                }
                Some(ExprType::Property(P::ScalarBool))
            }
            E::Unary { op, expr: inner } => {
                let ty = self.check_expr(inner, vars, ctx, next)?;
                if *op == UnaryOp::Not {
                    if !ty.is_bool() {
                        self.mismatch(ctx, "ScalarBool".to_owned(), ty.kind_name());
                    }
                    return Some(ExprType::Property(P::ScalarBool));
                }
                match as_num(&ty) {
                    Some(NumKind::Qty(PhysicalQuantity::Temperature)) => {
                        let op = if *op == UnaryOp::Neg { "Neg" } else { "Abs" };
                        let (left, right) = (ty.clone(), ty);
                        self.push_err(Te::IncompatibleDimension { op, left, right });
                        None
                    }
                    Some(_) => Some(ty),
                    None => {
                        self.mismatch(ctx, "числовой тип".to_owned(), ty.kind_name());
                        None
                    }
                }
            }
            E::Binary { op, left, right } => self.check_binary(*op, left, right, vars, ctx, depth),
            E::Round {
                expr: e,
                step,
                unit,
                ..
            } => {
                if !step.is_positive() {
                    self.push_err(Te::NonPositiveRoundStep);
                }
                let ty = self.check_expr(e, vars, ctx, next)?;
                validate_round_type(&ty, step, *unit, ctx)
                    .map_err(|e| self.push_err(e))
                    .ok()
            }
            E::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expect_bool(cond, vars, ctx, next);
                let (a, b) = (
                    self.check_expr(then_branch, vars, ctx, next)?,
                    self.check_expr(else_branch, vars, ctx, next)?,
                );
                unify_branch_types(&a, &b).or_else(|| {
                    self.mismatch(ctx, a.kind_name(), b.kind_name());
                    None
                })
            }
            E::InRange {
                expr: e, min, max, ..
            } => {
                let te = self.check_expr(e, vars, ctx, next);
                for b_expr in [min.as_ref(), max.as_ref()] {
                    if let (Some(a), Some(b)) = (&te, self.check_expr(b_expr, vars, ctx, next))
                        && !types_ordered_comparable(a, &b)
                    {
                        self.mismatch(ctx, format!("сравнимо с {}", a.kind_name()), b.kind_name());
                    }
                }
                Some(ExprType::Property(P::ScalarBool))
            }
            E::InSet { expr: e, values } => {
                let te = self.check_expr(e, vars, ctx, next);
                for lit in values {
                    if let (Some(a), Some(tl)) = (&te, self.check_lit(lit))
                        && !types_eq_comparable(a, &tl)
                    {
                        self.mismatch(
                            ctx,
                            format!("совместимо с {}", a.kind_name()),
                            tl.kind_name(),
                        );
                    }
                }
                Some(ExprType::Property(P::ScalarBool))
            }
            E::TableLookup { table_id, args } => {
                let Some(&t) = self.tables.get(table_id.as_str()) else {
                    self.push_err(Te::UnknownTable(table_id.clone()));
                    for a in args {
                        let _ = self.check_expr(a, vars, ctx, next);
                    }
                    return None;
                };
                self.check_table_args(t, args, vars, ctx, depth);
                if matches!(t.output_type, P::Range { .. }) {
                    let reason = "TableLookup требует скалярный output_type (не Range)".to_owned();
                    let table_id = t.id.clone();
                    self.push_err(Te::InvalidTableDefinition { table_id, reason });
                    return None;
                }
                Some(table_lookup_expr_type(t))
            }
            E::Aggregate { .. } => self.check_aggregate(expr, vars, ctx, depth),
            E::SpatialCall {
                predicate,
                target_scope,
                params,
                ..
            } => {
                if let Some(sc) = target_scope {
                    self.check_non_empty_scope(sc, || {
                        Te::Scope(ScopeError::EmptyClassIntersection)
                    });
                }
                for (_, p) in params {
                    let _ = self.check_expr(p, vars, ctx, next);
                }
                Some(ExprType::Property(predicate.return_type()))
            }
        }
    }

    /// Проверяет бинарный оператор (арифметика `SI`, сравнения, `MeetsFireRating`, логика).
    fn check_binary(
        &mut self,
        op: BinaryOp,
        left: &'a Expr,
        right: &'a Expr,
        vars: &mut HashSet<&'a str>,
        ctx: &str,
        depth: usize,
    ) -> Option<ExprType> {
        use BinaryOp as B;
        let l_ty = self.check_expr(left, vars, ctx, depth + 1);
        let r_ty = self.check_expr(right, vars, ctx, depth + 1);
        let bool_ty = || Some(ExprType::Property(PropertyType::ScalarBool));
        match op {
            B::And | B::Or | B::Implies | B::MeetsFireRating => {
                let fire = op == B::MeetsFireRating;
                for a in [l_ty.as_ref(), r_ty.as_ref()].into_iter().flatten() {
                    if !((fire && a.is_fire_rating()) || (!fire && a.is_bool())) {
                        let exp = if fire { "FireRating" } else { "ScalarBool" };
                        self.mismatch(ctx, exp.to_owned(), a.kind_name());
                    }
                }
                bool_ty()
            }
            B::Eq | B::Neq | B::Lt | B::Le | B::Gt | B::Ge => {
                if let (Some(a), Some(b)) = (&l_ty, &r_ty) {
                    let ok = match op {
                        B::Eq | B::Neq => types_eq_comparable(a, b),
                        _ => types_ordered_comparable(a, b),
                    };
                    if !ok {
                        let exp = format!("совместимо с {}", a.kind_name());
                        self.mismatch(ctx, exp, b.kind_name());
                    }
                }
                bool_ty()
            }
            B::Add | B::Sub | B::Mul | B::Div => {
                let (left, right) = (l_ty?, r_ty?);
                let (op, res) = match op {
                    B::Add => ("Add", check_add_sub(&left, &right, true)),
                    B::Sub => ("Sub", check_add_sub(&left, &right, false)),
                    B::Mul => ("Mul", check_mul_div(&left, &right, true)),
                    _ => ("Div", check_mul_div(&left, &right, false)),
                };
                if res.is_none() {
                    self.push_err(TypeError::IncompatibleDimension { op, left, right });
                }
                res
            }
        }
    }

    /// Проверяет квантор или агрегат `Expr::Aggregate` с локальной областью видимости `var`.
    fn check_aggregate(
        &mut self,
        agg: &'a Expr,
        vars: &mut HashSet<&'a str>,
        ctx: &str,
        depth: usize,
    ) -> Option<ExprType> {
        use AggregateOp as A;
        use TypeError as Te;
        let Expr::Aggregate {
            op,
            var,
            target_scope,
            via_relation,
            group_by,
            filter,
            body,
            result_unit,
            ..
        } = agg
        else {
            return None;
        };
        self.check_non_empty_scope(target_scope, || {
            Te::Scope(ScopeError::EmptyClassIntersection)
        });
        if let Some(rid) = via_relation
            && self.graph.relation(*rid).is_none()
        {
            self.push_err(Te::UnknownRelation(*rid));
        }
        if let Some(gb) = group_by {
            if !matches!(op, A::All | A::Any) {
                self.push_err(Te::GroupByRequiresBoolAggregate(*op));
            }
            match self.graph.property(*gb) {
                None => self.push_err(Te::UnknownProperty(*gb)),
                Some(def) if !prop_eq_comparable(&def.value_type) => self.mismatch(
                    ctx,
                    "скалярный сравнимый тип для group_by".to_owned(),
                    prop_type_kind_name(&def.value_type),
                ),
                Some(_) => {}
            }
        }
        if body.is_none() && *op != A::Count {
            self.push_err(Te::MissingAggregateBody(*op));
        }
        if body.is_some() && *op == A::Count {
            self.mismatch(ctx, "Count без body".to_owned(), "Count с body".to_owned());
        }
        let inserted = vars.insert(var.as_str());
        if let Some(f) = filter {
            self.expect_bool(f, vars, &format!("{ctx}.filter"), depth + 1);
        }
        let bctx = format!("{ctx}.body");
        let body_ty = body
            .as_deref()
            .and_then(|b| self.check_expr(b, vars, &bctx, depth + 1));
        if inserted {
            vars.remove(var.as_str());
        }
        match op {
            A::All | A::Any => {
                if let Some(ref bt) = body_ty
                    && !bt.is_bool()
                {
                    self.mismatch(ctx, "ScalarBool".to_owned(), bt.kind_name());
                }
                Some(ExprType::Property(PropertyType::ScalarBool))
            }
            A::Count => Some(ExprType::Property(PropertyType::ScalarInt)),
            A::Sum => {
                let bt = body_ty?;
                match as_num(&bt) {
                    None | Some(NumKind::Qty(PhysicalQuantity::Temperature)) => {
                        self.mismatch(ctx, "суммируемый тип".to_owned(), bt.kind_name());
                        return None;
                    }
                    Some(NumKind::Qty(_))
                        if !result_unit.is_some_and(|u| unit_compatible_with_expr_type(u, &bt)) =>
                    {
                        let exp = format!("result_unit для {}", bt.kind_name());
                        let act =
                            result_unit.map_or_else(|| "None".to_owned(), |u| format!("{u:?}"));
                        self.mismatch(ctx, exp, act);
                    }
                    Some(NumKind::Qty(_)) => {}
                    Some(NumKind::Int | NumKind::Rat) => {
                        if let Some(u) = result_unit {
                            let exp = "result_unit: None для безразмерного числа".to_owned();
                            self.mismatch(ctx, exp, format!("{u:?}"));
                        }
                    }
                }
                Some(bt)
            }
            A::Min | A::Max => {
                let bt = body_ty?;
                if !types_ordered_comparable(&bt, &bt) {
                    self.mismatch(ctx, "упорядоченный тип".to_owned(), bt.kind_name());
                    return None;
                }
                Some(bt)
            }
        }
    }
}
