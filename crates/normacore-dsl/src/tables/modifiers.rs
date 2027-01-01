//! Применение модификаторов `SmartTables v3` (`Cumulative`, `FirstMatch`, `BestOf`).

use normacore_core::{ExactRational, PhysicalQuantity as Pq, convert_exact};

use crate::eval::value::{EvalBudget, EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    BonusDirection as Dir, MAX_EXPR_DEPTH, ModifierOp as Op, ModifierPolicy as Policy,
    TableEvalOutcome as Out, TableModifier,
};
use crate::tables::axis_ops::{
    apply_range_modifier, apply_rational_modifier, check_qty_unit, is_dimless_or_count,
};
use crate::tables::eval::{ExprEval, TableCtx};

impl TableCtx<'_> {
    /// Оценивает `modifiers` согласно `t.modifier_policy` с точным соответствием `Z3` (`DRT-Full`).
    pub(super) fn apply_modifiers(
        &self,
        base: Out,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        if self.t.modifiers.is_empty() {
            return V::Ok(base);
        }
        match self.t.modifier_policy {
            Policy::FirstMatch => self.apply_first_match(base, eval_expr, budget),
            Policy::Cumulative => self.apply_cumulative(base, eval_expr, budget),
            Policy::BestOf(dir) => self.apply_best_of(base, dir, eval_expr, budget),
        }
    }

    /// Оценивает булево условие `m.when` с контролем глубины и `EvalBudget`.
    fn eval_modifier_when(
        &self,
        m: &TableModifier,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<bool> {
        if let Err(e) = budget.consume() {
            return V::Err(e);
        }
        if self.depth >= MAX_EXPR_DEPTH {
            return V::Err(E::MaxDepthExceeded {
                max: MAX_EXPR_DEPTH,
            });
        }
        match eval_expr(&m.when, self.depth + 1, budget) {
            V::Err(e) => V::Err(e),
            V::Missing => V::Missing,
            V::Ok(v) => v.as_bool("table_modifier_when").map_or_else(V::Err, V::Ok),
        }
    }

    /// Строго ленивый каскад `ite(w1, m1, ite(w2, m2, base))` для `ModifierPolicy::FirstMatch`.
    fn apply_first_match(
        &self,
        base: Out,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        for m in &self.t.modifiers {
            match self.eval_modifier_when(m, eval_expr, budget) {
                V::Err(e) => return V::Err(e),
                V::Missing => return V::Missing,
                V::Ok(true) => return self.apply_one(base, m, eval_expr, budget),
                V::Ok(false) => {}
            }
        }
        V::Ok(base)
    }

    /// Строгая композиция `ite_3val(w_i, m_i(cur), cur)` с полным `OverrideCell` и `Err > Missing`.
    fn apply_cumulative(
        &self,
        base: Out,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let mut cur = Some(base);
        for m in &self.t.modifiers {
            match self.eval_modifier_when(m, eval_expr, budget) {
                V::Err(e) => return V::Err(e),
                V::Missing => cur = None,
                V::Ok(false) => {}
                V::Ok(true) => {
                    if let Op::OverrideCell(new_cell) = &m.op {
                        // `OverrideCell` не зависит от предыдущего `cur`: в `ite_3val(true, c, cur)`
                        // всегда заменяет состояние (даже после `Missing`), сохраняя `Rust VM == Z3`.
                        match self.eval_cell(new_cell, eval_expr, budget) {
                            V::Ok(next) => cur = Some(next),
                            V::Missing => cur = None,
                            V::Err(e) => return V::Err(e),
                        }
                    } else if let Some(prev) = cur.take() {
                        match self.apply_numeric_modifier(prev, m) {
                            Ok(next) => cur = Some(next),
                            Err(e) => return V::Err(e),
                        }
                    } else if let Err(e) = self.validate_numeric_op_on_missing(m) {
                        return V::Err(e);
                    }
                }
            }
        }
        cur.map_or(V::Missing, V::Ok)
    }

    /// Независимо применяет каждый сработавший модификатор к базе и выбирает лучший (`Err > Missing`).
    fn apply_best_of(
        &self,
        base: Out,
        dir: Dir,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let (mut best, mut has_missing): (Option<(Out, ExactRational, Option<Pq>)>, bool) =
            (None, false);
        for m in &self.t.modifiers {
            match self.eval_modifier_when(m, eval_expr, budget) {
                V::Err(e) => return V::Err(e),
                V::Missing => {
                    has_missing = true;
                    continue;
                }
                V::Ok(false) => continue,
                V::Ok(true) => {}
            }
            let cand_val = if let Op::OverrideCell(new_cell) = &m.op {
                self.eval_cell(new_cell, eval_expr, budget)
            } else {
                self.apply_numeric_modifier(base.clone(), m)
                    .map_or_else(V::Err, V::Ok)
            };
            let cand = match cand_val {
                V::Ok(v) => v,
                V::Missing => {
                    has_missing = true;
                    continue;
                }
                V::Err(e) => return V::Err(e),
            };
            let (canon, dim) = match canonical_for_best_of(&self.t.id, &cand) {
                Ok(p) => p,
                Err(e) => return V::Err(e),
            };
            let replace = match &best {
                None => true,
                Some((_, b_val, b_dim)) => {
                    if !quantities_comparable(*b_dim, dim) {
                        return V::Err(E::IncomparableBestOfModifier(self.id()));
                    }
                    if matches!(dir, Dir::Maximize) {
                        canon > *b_val
                    } else {
                        canon < *b_val
                    }
                }
            };
            if replace {
                best = Some((cand, canon, dim));
            }
        }
        if has_missing {
            V::Missing
        } else {
            V::Ok(best.map_or(base, |(o, _, _)| o))
        }
    }

    /// Применяет один модификатор к текущему `TableEvalOutcome`.
    fn apply_one(
        &self,
        outcome: Out,
        m: &TableModifier,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        if let Op::OverrideCell(new_cell) = &m.op {
            return self.eval_cell(new_cell, eval_expr, budget);
        }
        self.apply_numeric_modifier(outcome, m)
            .map_or_else(V::Err, V::Ok)
    }

    /// Проверяет операторные Fail-Closed ошибки числового модификатора при `cur == Missing`.
    fn validate_numeric_op_on_missing(&self, m: &TableModifier) -> Result<(), E> {
        let is_temp = self
            .output_qty_unit()
            .is_some_and(|(q, _)| q == Pq::Temperature)
            || self
                .t
                .output_unit
                .is_some_and(|u| u.quantity() == Pq::Temperature);
        match &m.op {
            Op::Scale(k) if !k.is_positive() => Err(E::NonPositiveScale),
            Op::Scale(_) if is_temp => Err(E::InvalidTemperatureOp("table_modifier_scale")),
            Op::Clamp {
                min: Some(lo),
                max: Some(hi),
            } if lo > hi => Err(E::EmptyClampedRange(self.id())),
            _ => Ok(()),
        }
    }

    /// Применяет числовой модификатор (`Scale`/`Add`/`Clamp`) с полной проверкой `SI` и `Temperature`.
    fn apply_numeric_modifier(&self, outcome: Out, m: &TableModifier) -> Result<Out, E> {
        let work_opt = self.effective_output_unit();
        match outcome {
            Out::Value(Rv::Quantity {
                value,
                quantity,
                unit,
            }) => {
                check_qty_unit(quantity, unit)?;
                if (quantity == Pq::Temperature || unit.quantity() == Pq::Temperature)
                    && matches!(m.op, Op::Scale(_))
                {
                    return Err(E::InvalidTemperatureOp("table_modifier_scale"));
                }
                let work = work_opt.unwrap_or_else(|| quantity.canonical_unit());
                let v = apply_rational_modifier(
                    &self.t.id,
                    &convert_exact(&value, unit, work)?,
                    &m.op,
                )?;
                Ok(Out::Value(Rv::Quantity {
                    value: v,
                    quantity,
                    unit: work,
                }))
            }
            Out::Value(Rv::Int(n)) => {
                let base_num = match work_opt {
                    Some(u) => Rv::Int(n).convert_to_unit(u)?,
                    None => ExactRational::from_i64(n),
                };
                let v = apply_rational_modifier(&self.t.id, &base_num, &m.op)?;
                Ok(Out::Value(self.wrap_num(v, true)))
            }
            Out::Value(Rv::Rational(r)) => {
                let base_num = match work_opt {
                    Some(u) => Rv::Rational(r).convert_to_unit(u)?,
                    None => r,
                };
                let v = apply_rational_modifier(&self.t.id, &base_num, &m.op)?;
                Ok(Out::Value(self.wrap_num(v, false)))
            }
            Out::Range {
                min,
                max,
                quantity,
                unit,
            } => {
                if let (Some(q), Some(u)) = (quantity, unit) {
                    check_qty_unit(q, u)?;
                }
                let is_temp = quantity == Some(Pq::Temperature)
                    || unit.is_some_and(|u| u.quantity() == Pq::Temperature);
                if is_temp && matches!(m.op, Op::Scale(_)) {
                    return Err(E::InvalidTemperatureOp("table_modifier_scale"));
                }
                let (min_w, max_w, out_unit, out_qty) = if let Some(cur) = unit {
                    let work = work_opt.unwrap_or(cur);
                    let (a, b) = (
                        convert_exact(&min, cur, work)?,
                        convert_exact(&max, cur, work)?,
                    );
                    (a, b, Some(work), quantity.or_else(|| Some(work.quantity())))
                } else {
                    (min, max, None, quantity)
                };
                let (min, max) = apply_range_modifier(&self.t.id, min_w, max_w, &m.op)?;
                Ok(Out::Range {
                    min,
                    max,
                    quantity: out_qty,
                    unit: out_unit,
                })
            }
            _ => Err(E::InvalidModifierForCell {
                table_id: self.id(),
                modifier_id: m.id.clone(),
            }),
        }
    }
}

/// Извлекает каноническое число `ExactRational` и размерность для сравнения в `BestOf`.
fn canonical_for_best_of(table_id: &str, outcome: &Out) -> Result<(ExactRational, Option<Pq>), E> {
    match outcome {
        Out::Value(Rv::Quantity {
            value,
            quantity,
            unit,
        }) => {
            check_qty_unit(*quantity, *unit)?;
            Ok((
                unit.to_canonical_affine().to_canonical(value),
                Some(*quantity),
            ))
        }
        Out::Value(Rv::Rational(v)) => Ok((v.clone(), None)),
        Out::Value(Rv::Int(n)) => Ok((ExactRational::from_i64(*n), None)),
        _ => Err(E::IncomparableBestOfModifier(table_id.to_owned())),
    }
}

/// Проверяет транзитивную совместимость двух опциональных размерностей в `BestOf`.
fn quantities_comparable(a: Option<Pq>, b: Option<Pq>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(q), None) | (None, Some(q)) => is_dimless_or_count(q),
        (Some(qa), Some(qb)) => {
            qa == qb
                || matches!(
                    (qa, qb),
                    (Pq::Dimensionless, Pq::Slope) | (Pq::Slope, Pq::Dimensionless)
                )
        }
    }
}
