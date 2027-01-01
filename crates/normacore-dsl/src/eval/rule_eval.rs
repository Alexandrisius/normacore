//! Шестишаговый оценщик правил `RuleIr` с маппингом на 6 статусов `ComplianceVerdict`
//! и сквозным бюджетом шагов `EvalBudget`.

use normacore_core::{
    ComplianceStatus as Cs, ComplianceVerdict as Cv, DeonticModality as Dm, EntityId,
    ExactRational, PhysicalQuantity, UnitOfMeasure,
};

use crate::eval::cmp::{eval_cmp, eval_cmp_ref};
use crate::eval::context::EvalContext;
use crate::eval::evaluator::{VarEnv, eval_table_call, evaluate_expr_with_budget_no_vars};
use crate::eval::ops::to_bool;
use crate::eval::value::{
    EvalBudget, EvalVal as Ev, RuntimeValue as Rv, eval_and, eval_not, eval_or,
};
use crate::ir::{
    AlternativeCompliance, BinaryOp as Bo, ClauseVerifiability, Expr, MAX_CROSS_REF_DEPTH,
    RuleBody, RuleIr, TableCmpOp as Tco, TableEvalOutcome as Teo,
};

/// Компактный контекст оценки одного правила на сущности.
#[derive(Clone, Copy)]
struct RuleCtx<'a> {
    rule: &'a RuleIr,
    entity: EntityId,
    ctx: &'a dyn EvalContext,
}

impl RuleCtx<'_> {
    /// Оценивает выражение на верхнем уровне правила (`depth = 1`) без аллокации `HashMap`.
    fn eval(self, expr: &Expr, budget: &mut EvalBudget) -> Ev<Rv> {
        evaluate_expr_with_budget_no_vars(expr, self.entity, self.ctx, 1, budget)
    }
}

/// Оценивает правило `RuleIr` на сущности `entity` со стандартным `EvalBudget`.
#[must_use]
pub fn evaluate_rule(rule: &RuleIr, entity: EntityId, ctx: &dyn EvalContext) -> Cv {
    evaluate_rule_with_budget(rule, entity, ctx, 0, &mut EvalBudget::default())
}

/// Оценивает правило `RuleIr` со сквозным `EvalBudget` и контролем глубины цепочек `CrossRef`.
#[must_use]
pub fn evaluate_rule_with_budget(
    rule: &RuleIr,
    entity: EntityId,
    ctx: &dyn EvalContext,
    cross_depth: usize,
    budget: &mut EvalBudget,
) -> Cv {
    if cross_depth > MAX_CROSS_REF_DEPTH || budget.consume().is_err() {
        return Cv::new(Cs::Indeterminate);
    }
    let p = ctx.project_context();
    let reg = &rule.selector.regulatory_scope;
    let ap = reg.matches_project(
        p.jurisdiction,
        p.lifecycle_scope,
        p.regulatory_baseline_date,
    );
    if rule.verifiability == ClauseVerifiability::DefinitionOrScope || !ap {
        return Cv::new(Cs::NotApplicable);
    }
    let subj = ctx.matches_subject_scope(entity, &rule.selector.subject_scope);
    let scope_ok = if let Some(fs) = &rule.selector.facility_scope {
        eval_and(ctx.matches_facility_scope(fs), subj)
    } else {
        subj
    };
    if let Some(v) = gate(&scope_ok) {
        return v;
    }
    let rc = RuleCtx { rule, entity, ctx };
    let mut ev = |e, n| to_bool(rc.eval(e, budget), n);
    let ctx_v = rule.context.as_ref().map(|e| ev(e, "rule.context"));
    let exc_v = rule
        .exclude_when
        .as_ref()
        .map(|e| eval_not(ev(e, "rule.exclude")));
    let app = match (ctx_v, exc_v) {
        (Some(c), Some(e)) => eval_and(c, e),
        (Some(c), None) | (None, Some(c)) => c,
        (None, None) => Ev::Ok(true),
    };
    if let Some(v) = gate(&app) {
        return v;
    }
    match &rule.body {
        RuleBody::ManualCheck { .. } => Cv::new(Cs::HumanRequired),
        RuleBody::Assertion {
            target,
            alternatives,
        } => {
            let raw = to_bool(rc.eval(target, budget), "rule.target");
            finalize_verdict(rc, apply_mod(rule.modality, raw), alternatives, budget)
        }
        RuleBody::TableCheck {
            table_id,
            args,
            target_expr,
            cmp,
            alternatives,
        } => {
            let primary =
                match eval_table_call(table_id, args, entity, VarEnv::Empty, ctx, 1, budget) {
                    Ev::Err(_) => return Cv::new(Cs::Indeterminate),
                    Ev::Missing => Ev::Missing,
                    Ev::Ok(Teo::OutOfDomain) => return Cv::new(Cs::NotApplicable),
                    Ev::Ok(Teo::NotRegulated) => Ev::Ok(true),
                    Ev::Ok(Teo::Prohibited) => Ev::Ok(false),
                    Ev::Ok(Teo::CrossRef(clause)) => {
                        if cross_depth >= MAX_CROSS_REF_DEPTH {
                            return Cv::new(Cs::Indeterminate);
                        }
                        match ctx.eval_cross_ref(entity, &clause, cross_depth + 1, budget) {
                            Ev::Err(_) => return Cv::new(Cs::Indeterminate),
                            Ev::Ok(
                                s @ (Cs::Indeterminate | Cs::NotApplicable | Cs::HumanRequired),
                            ) => {
                                return Cv::new(s);
                            }
                            Ev::Missing | Ev::Ok(Cs::InsufficientInformation) => Ev::Missing,
                            Ev::Ok(Cs::Compliant) => Ev::Ok(true),
                            Ev::Ok(Cs::NonCompliant) => Ev::Ok(false),
                        }
                    }
                    Ev::Ok(Teo::Value(tv)) => {
                        let op = match cmp {
                            Tco::Eq => Bo::Eq,
                            Tco::Neq => Bo::Neq,
                            Tco::Lt => Bo::Lt,
                            Tco::Le => Bo::Le,
                            Tco::Gt => Bo::Gt,
                            Tco::Ge => Bo::Ge,
                            Tco::MeetsFireRating => Bo::MeetsFireRating,
                            Tco::InRange => return Cv::new(Cs::Indeterminate),
                        };
                        apply_mod(
                            rule.modality,
                            eval_cmp(op, rc.eval(target_expr, budget), Ev::Ok(tv)),
                        )
                    }
                    Ev::Ok(Teo::Range {
                        min,
                        max,
                        quantity,
                        unit,
                    }) => {
                        if *cmp != Tco::InRange {
                            return Cv::new(Cs::Indeterminate);
                        }
                        let in_r = match rc.eval(target_expr, budget) {
                            Ev::Err(e) => Ev::Err(e),
                            Ev::Missing => Ev::Missing,
                            Ev::Ok(rv) => {
                                let (lo, hi) = (
                                    bound_val(min, quantity, unit),
                                    bound_val(max, quantity, unit),
                                );
                                eval_and(
                                    eval_cmp_ref(Bo::Ge, &rv, &lo).map_or_else(Ev::Err, Ev::Ok),
                                    eval_cmp_ref(Bo::Le, &rv, &hi).map_or_else(Ev::Err, Ev::Ok),
                                )
                            }
                        };
                        apply_mod(rule.modality, in_r)
                    }
                };
            finalize_verdict(rc, primary, alternatives, budget)
        }
    }
}

/// Упаковывает границу диапазона таблицы `TableEvalOutcome::Range` в `RuntimeValue`.
fn bound_val(
    value: ExactRational,
    quantity: Option<PhysicalQuantity>,
    unit: Option<UnitOfMeasure>,
) -> Rv {
    match (quantity, unit) {
        (Some(q), u) => Rv::Quantity {
            value,
            quantity: q,
            unit: u.unwrap_or_else(|| q.canonical_unit()),
        },
        (None, Some(u)) => Rv::quantity(value, u),
        (None, None) => Rv::Rational(value),
    }
}

/// Финализирует вердикт по модальности, альтернативным веткам в строгой `K_3 + Err` и обоснованиям.
fn finalize_verdict(
    rc: RuleCtx<'_>,
    primary: Ev<bool>,
    alternatives: &AlternativeCompliance,
    budget: &mut EvalBudget,
) -> Cv {
    if budget.consume().is_err() || primary.is_err() {
        return Cv::new(Cs::Indeterminate);
    }
    let mut combined = primary;
    for br in &alternatives.branches {
        if budget.consume().is_err() {
            return Cv::new(Cs::Indeterminate);
        }
        combined = eval_or(combined, to_bool(rc.eval(br, budget), "rule.alternative"));
        if combined.is_err() {
            return Cv::new(Cs::Indeterminate);
        }
    }
    if rc.rule.modality == Dm::May {
        return gate(&combined).unwrap_or_else(|| Cv::new(Cs::Compliant));
    }
    match combined {
        Ev::Ok(true) => Cv::new(Cs::Compliant),
        Ev::Err(_) => Cv::new(Cs::Indeterminate),
        Ev::Missing => Cv::new(Cs::InsufficientInformation),
        Ev::Ok(false) => {
            if alternatives.allowed_substantiations.is_empty() {
                return Cv::new(Cs::NonCompliant);
            }
            let p = rc.ctx.project_context();
            if budget.consume_units(p.substantiations.len() / 64).is_err() {
                return Cv::new(Cs::Indeterminate);
            }
            p.substantiations
                .iter()
                .find(|a| {
                    a.basis_clause == rc.rule.clause_id
                        && a.issued_on.is_some_and(|d| d <= p.regulatory_baseline_date)
                        && alternatives.allowed_substantiations.contains(&a.kind)
                })
                .map_or_else(
                    || Cv::new(Cs::NonCompliant),
                    |a| Cv::waived(Cs::Compliant, a.clone()),
                )
        }
    }
}

/// Преобразует булев гейт применимости в ранний вердикт (если не `Ok(true)`).
fn gate(v: &Ev<bool>) -> Option<Cv> {
    match v {
        Ev::Ok(true) => None,
        Ev::Ok(false) => Some(Cv::new(Cs::NotApplicable)),
        Ev::Missing => Some(Cv::new(Cs::InsufficientInformation)),
        Ev::Err(_) => Some(Cv::new(Cs::Indeterminate)),
    }
}

/// Инвертирует булево значение только для запретительной модальности `MustNot`.
fn apply_mod(m: Dm, v: Ev<bool>) -> Ev<bool> {
    if m == Dm::MustNot { eval_not(v) } else { v }
}
