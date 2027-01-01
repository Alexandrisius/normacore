//! Применение сносок-модификаторов (`Cumulative`, ленивый `FirstMatch`, `BestOf`) `SmartTables v3`.

use normacore_core::{
    ExactRational, PhysicalQuantity as Pq, PropertyType as Pt, UnitError, UnitOfMeasure,
    convert_exact,
};

use crate::eval::value::{EvalBudget, EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    BonusDirection as Dir, CellValue as Cell, LiteralValue as Lit, MAX_EXPR_DEPTH,
    ModifierOp as Op, ModifierPolicy as Policy, TableEvalOutcome as Out, TableModifier,
};
use crate::tables::axis_ops::{
    apply_range_modifier, apply_rational_modifier, is_dimless_or_count, to_i64_if_fits,
};
use crate::tables::eval::{ExprEval, TableCtx};

impl TableCtx<'_> {
    /// Вычисляет алгебраическое значение ячейки `CellValue` в `TableEvalOutcome`.
    pub(super) fn eval_cell(
        &self,
        cell: &Cell,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let eff_unit = self.effective_output_unit();
        match cell {
            Cell::Value(lit) => match (lit, &self.t.output_type) {
                (Lit::Rational(v), Pt::ScalarQuantity { quantity, .. }) => {
                    V::Ok(Out::Value(Rv::Quantity {
                        value: v.clone(),
                        quantity: *quantity,
                        unit: eff_unit.unwrap_or_else(|| quantity.canonical_unit()),
                    }))
                }
                (
                    Lit::Quantity { quantity, unit, .. },
                    Pt::ScalarQuantity {
                        quantity: exp_q, ..
                    },
                ) if !unit.is_compatible_with(*exp_q) => {
                    V::Err(E::Unit(UnitError::IncompatibleQuantities {
                        from: *quantity,
                        to: *exp_q,
                    }))
                }
                _ => V::Ok(Out::Value(Rv::from_literal(lit))),
            },
            Cell::Range { min, max, unit } => {
                if min > max {
                    return V::Err(E::InvalidRangeBounds);
                }
                let final_unit = (*unit).or(eff_unit);
                if let (Some((exp_q, _)), Some(u)) = (self.output_qty_unit(), final_unit)
                    && !u.is_compatible_with(exp_q)
                {
                    return V::Err(E::Unit(UnitError::IncompatibleQuantities {
                        from: u.quantity(),
                        to: exp_q,
                    }));
                }
                let quantity = self
                    .output_qty_unit()
                    .map(|(q, _)| q)
                    .or_else(|| final_unit.map(UnitOfMeasure::quantity));
                V::Ok(Out::Range {
                    min: min.clone(),
                    max: max.clone(),
                    quantity,
                    unit: final_unit,
                })
            }
            Cell::NotRegulated => V::Ok(Out::NotRegulated),
            Cell::Prohibited => V::Ok(Out::Prohibited),
            Cell::CrossRef(s) => V::Ok(Out::CrossRef(s.clone())),
            Cell::Formula(expr) => {
                if let Err(e) = budget.consume() {
                    return V::Err(e);
                }
                if self.depth >= MAX_EXPR_DEPTH {
                    return V::Err(E::MaxDepthExceeded {
                        max: MAX_EXPR_DEPTH,
                    });
                }
                eval_expr(expr, self.depth + 1, budget).map(Out::Value)
            }
        }
    }

    /// Вычисляет ячейку и извлекает число в рабочей единице таблицы для интерполяции.
    pub(super) fn eval_cell_num(
        &self,
        cell: &Cell,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<ExactRational> {
        let rv = match self.eval_cell(cell, eval_expr, budget) {
            V::Ok(Out::Value(v)) => v,
            V::Ok(_) => return V::Err(E::NonNumericInterpolation(self.id())),
            V::Missing => return V::Missing,
            V::Err(e) => return V::Err(e),
        };
        let target = self.effective_output_unit();
        let res = match (target, &rv) {
            (Some(u), _) => rv.convert_to_unit(u),
            (None, Rv::Rational(v)) => Ok(v.clone()),
            (None, Rv::Int(n)) => Ok(ExactRational::from_i64(*n)),
            (
                None,
                Rv::Quantity {
                    value,
                    quantity,
                    unit,
                },
            ) if is_dimless_or_count(*quantity) => {
                Ok(unit.to_canonical_affine().to_canonical(value))
            }
            _ => Err(E::NonNumericInterpolation(self.id())),
        };
        res.map_or_else(V::Err, V::Ok)
    }

    /// Упаковывает число после интерполяции или модификатора с учётом `output_type`.
    pub(super) fn wrap_num(&self, val: ExactRational, preserve_int: bool) -> Rv {
        if let Some((quantity, canon_unit)) = self.output_qty_unit() {
            return Rv::Quantity {
                value: val,
                quantity,
                unit: self.t.output_unit.unwrap_or(canon_unit),
            };
        }
        if matches!(self.t.output_type, Pt::ScalarInt) {
            return to_i64_if_fits(&val).map_or(Rv::Rational(val), Rv::Int);
        }
        match self.t.output_unit {
            Some(unit) => Rv::Quantity {
                value: val,
                quantity: unit.quantity(),
                unit,
            },
            None if preserve_int => to_i64_if_fits(&val).map_or(Rv::Rational(val), Rv::Int),
            None => Rv::Rational(val),
        }
    }

    /// Возвращает рабочую единицу СИ таблицы (`output_unit` или `canonical_unit` из `output_type`).
    pub(super) const fn effective_output_unit(&self) -> Option<UnitOfMeasure> {
        match self.t.output_unit {
            Some(u) => Some(u),
            None => match self.output_qty_unit() {
                Some((_, u)) => Some(u),
                None => None,
            },
        }
    }

    /// Возвращает размерность и каноническую единицу из `output_type` (`Quantity`/`Range`).
    pub(super) const fn output_qty_unit(&self) -> Option<(Pq, UnitOfMeasure)> {
        match &self.t.output_type {
            Pt::ScalarQuantity {
                quantity: q,
                canonical_unit: u,
            }
            | Pt::Range {
                quantity: q,
                canonical_unit: u,
            } => Some((*q, *u)),
            _ => None,
        }
    }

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

    /// Последовательная композиция `ite(w_i, m_i(cur), cur)` с доминированием `Err > Missing`.
    fn apply_cumulative(
        &self,
        base: Out,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        // `None` означает, что на предыдущем шаге встретился `Missing`, но цикл продолжается
        // для детерминированного выявления любого `Err` дальше по цепочке (`Err > Missing`).
        let mut cur = Some(base);
        for m in &self.t.modifiers {
            match self.eval_modifier_when(m, eval_expr, budget) {
                V::Err(e) => return V::Err(e),
                V::Missing => cur = None,
                V::Ok(false) => {}
                V::Ok(true) => {
                    if let Some(prev) = cur.take() {
                        match self.apply_one(prev, m, eval_expr, budget) {
                            V::Ok(next) => cur = Some(next),
                            V::Missing => cur = None,
                            V::Err(e) => return V::Err(e),
                        }
                    } else if let Op::OverrideCell(new_cell) = &m.op
                        && let V::Err(e) = self.eval_cell(new_cell, eval_expr, budget)
                    {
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
            let cand = match self.apply_one(base.clone(), m, eval_expr, budget) {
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

    /// Применяет числовой модификатор (`Scale`/`Add`/`Clamp`) с запретом `Scale` на `Temperature`.
    fn apply_numeric_modifier(&self, outcome: Out, m: &TableModifier) -> Result<Out, E> {
        let work_opt = self.effective_output_unit();
        match outcome {
            Out::Value(Rv::Quantity {
                value,
                quantity,
                unit,
            }) => {
                if quantity == Pq::Temperature && matches!(m.op, Op::Scale(_)) {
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
                if quantity == Some(Pq::Temperature) && matches!(m.op, Op::Scale(_)) {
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
        }) => Ok((
            unit.to_canonical_affine().to_canonical(value),
            Some(*quantity),
        )),
        Out::Value(Rv::Rational(v)) => Ok((v.clone(), None)),
        Out::Value(Rv::Int(n)) => Ok((ExactRational::from_i64(*n), None)),
        _ => Err(E::IncomparableBestOfModifier(table_id.to_owned())),
    }
}

/// Проверяет совместимость двух опциональных размерностей в `BestOf`.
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
