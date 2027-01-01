//! Применение модификаторов `SmartTables v3` (`Cumulative`, `FirstMatch`, `BestOf`).

use normacore_core::{
    ExactRational, PhysicalQuantity as Pq, PropertyType as Pt, UnitOfMeasure, convert_exact,
};

use crate::eval::value::{EvalBudget, EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    BonusDirection as Dir, MAX_EXPR_DEPTH, ModifierOp as Op, ModifierPolicy as Policy,
    TableEvalOutcome as Out, TableModifier,
};
use crate::tables::axis_ops::{apply_range_modifier, apply_rational_modifier, check_qty_unit};
use crate::tables::eval::{ExprEval, TableCtx};

/// Дизъюнктный класс эквивалентности размерностей для транзитивного сравнения в `BestOf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DimGroup {
    /// Безразмерные величины (`Dimensionless`, `Slope`, безразмерные числа).
    Dimless,
    /// Штучные величины (`Count` / `Piece` и целочисленные таблицы `ScalarInt`).
    Count,
    /// Прочие физические размерности СИ (сравнимы строго при совпадении `Pq`).
    Physical(Pq),
}

impl DimGroup {
    /// Отображает физическую размерность СИ в дизъюнктный класс эквивалентности.
    const fn from_pq(q: Pq) -> Self {
        match q {
            Pq::Dimensionless | Pq::Slope => Self::Dimless,
            Pq::Count => Self::Count,
            other => Self::Physical(other),
        }
    }
}

impl TableCtx<'_> {
    /// Оценивает `modifiers` поверх `base: Option<Out>` (`None` = `Missing`) строго по `DRT-Full`.
    pub(super) fn apply_modifiers(
        &self,
        base: Option<Out>,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        if self.t.modifiers.is_empty() {
            return base.map_or(V::Missing, V::Ok);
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
        base: Option<Out>,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        for m in &self.t.modifiers {
            match self.eval_modifier_when(m, eval_expr, budget) {
                V::Err(e) => return V::Err(e),
                V::Missing => return V::Missing,
                V::Ok(true) => {
                    if let Op::OverrideCell(new_cell) = &m.op {
                        return self.eval_cell(new_cell, eval_expr, budget);
                    }
                    return match base {
                        Some(b) => self.apply_numeric_modifier(b, m).map_or_else(V::Err, V::Ok),
                        None => match self.validate_numeric_op_on_missing(m) {
                            Ok(()) => V::Missing,
                            Err(e) => V::Err(e),
                        },
                    };
                }
                V::Ok(false) => {}
            }
        }
        base.map_or(V::Missing, V::Ok)
    }

    /// Строгая индуктивная композиция `ite_3val(w_i, m_i(cur), cur)` (`s_0 = base`, `Err > Missing`).
    fn apply_cumulative(
        &self,
        base: Option<Out>,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let mut cur = base;
        for m in &self.t.modifiers {
            match self.eval_modifier_when(m, eval_expr, budget) {
                V::Err(e) => return V::Err(e),
                V::Missing => cur = None,
                V::Ok(false) => {}
                V::Ok(true) => {
                    if let Op::OverrideCell(new_cell) = &m.op {
                        // `OverrideCell` не зависит от `cur`: `ite_3val(true, c, cur) == c`.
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

    /// Независимо применяет каждый сработавший модификатор и выбирает лучший с транзитивным `DimGroup`.
    fn apply_best_of(
        &self,
        base: Option<Out>,
        dir: Dir,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let bare_dim = self.bare_num_dim_group();
        let (mut best, mut has_missing): (Option<(Out, ExactRational, DimGroup)>, bool) =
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
            } else if let Some(ref b) = base {
                self.apply_numeric_modifier(b.clone(), m)
                    .map_or_else(V::Err, V::Ok)
            } else {
                match self.validate_numeric_op_on_missing(m) {
                    Ok(()) => V::Missing,
                    Err(e) => V::Err(e),
                }
            };
            let cand = match cand_val {
                V::Ok(v) => v,
                V::Missing => {
                    has_missing = true;
                    continue;
                }
                V::Err(e) => return V::Err(e),
            };
            let (canon, dim) = match canonical_for_best_of(&self.t.id, &cand, bare_dim) {
                Ok(p) => p,
                Err(e) => return V::Err(e),
            };
            let replace = match &best {
                None => true,
                Some((_, b_val, b_dim)) => {
                    if *b_dim != dim {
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
        } else if let Some((winner, _, _)) = best {
            V::Ok(winner)
        } else {
            base.map_or(V::Missing, V::Ok)
        }
    }

    /// Возвращает контекстный `DimGroup` для голых `Int`/`Rational` в данной таблице.
    const fn bare_num_dim_group(&self) -> DimGroup {
        if matches!(self.t.output_type, Pt::ScalarInt)
            || matches!(self.t.output_unit, Some(UnitOfMeasure::Piece))
            || matches!(self.output_qty_unit(), Some((Pq::Count, _)))
        {
            DimGroup::Count
        } else {
            DimGroup::Dimless
        }
    }

    /// Проверяет, относится ли `(q, u)` к аффинной температуре (`Scale` запрещён).
    const fn is_temp_pair(q: Option<Pq>, u: Option<UnitOfMeasure>) -> bool {
        matches!(q, Some(Pq::Temperature))
            || matches!(u, Some(unit) if matches!(unit.quantity(), Pq::Temperature))
    }

    /// Проверяет операторные Fail-Closed ошибки числового модификатора при `cur == Missing`.
    fn validate_numeric_op_on_missing(&self, m: &TableModifier) -> Result<(), E> {
        let is_temp =
            Self::is_temp_pair(self.output_qty_unit().map(|(q, _)| q), self.t.output_unit);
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
                if Self::is_temp_pair(Some(quantity), Some(unit)) && matches!(m.op, Op::Scale(_)) {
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
                Ok(Out::Value(self.wrap_num(
                    apply_rational_modifier(&self.t.id, &base_num, &m.op)?,
                    true,
                )))
            }
            Out::Value(Rv::Rational(r)) => {
                let base_num = match work_opt {
                    Some(u) => Rv::Rational(r).convert_to_unit(u)?,
                    None => r,
                };
                Ok(Out::Value(self.wrap_num(
                    apply_rational_modifier(&self.t.id, &base_num, &m.op)?,
                    false,
                )))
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
                if Self::is_temp_pair(quantity, unit) && matches!(m.op, Op::Scale(_)) {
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

/// Извлекает каноническое число `ExactRational` и дизъюнктный класс `DimGroup` для `BestOf`.
fn canonical_for_best_of(
    table_id: &str,
    outcome: &Out,
    bare_dim: DimGroup,
) -> Result<(ExactRational, DimGroup), E> {
    match outcome {
        Out::Value(Rv::Quantity {
            value,
            quantity,
            unit,
        }) => {
            check_qty_unit(*quantity, *unit)?;
            Ok((
                unit.to_canonical_affine().to_canonical(value),
                DimGroup::from_pq(*quantity),
            ))
        }
        Out::Value(Rv::Rational(v)) => Ok((v.clone(), bare_dim)),
        Out::Value(Rv::Int(n)) => Ok((ExactRational::from_i64(*n), bare_dim)),
        _ => Err(E::IncomparableBestOfModifier(table_id.to_owned())),
    }
}
