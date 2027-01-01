//! Вычисление ячеек `CellValue`, упаковка чисел и проверка единиц СИ для `SmartTables v3`.

use normacore_core::{
    ExactRational, PhysicalQuantity as Pq, PropertyType as Pt, UnitError, UnitOfMeasure,
};

use crate::eval::value::{EvalBudget, EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{CellValue as Cell, LiteralValue as Lit, MAX_EXPR_DEPTH, TableEvalOutcome as Out};
use crate::tables::axis_ops::{check_qty_unit, is_dimless_or_count, to_i64_if_fits};
use crate::tables::eval::{ExprEval, TableCtx};

impl TableCtx<'_> {
    /// Вычисляет алгебраическое значение ячейки `CellValue` в `TableEvalOutcome` (Fail-Closed СИ).
    pub(super) fn eval_cell(
        &self,
        cell: &Cell,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let eff_unit = self.effective_output_unit();
        match cell {
            Cell::Value(lit) => self.eval_literal_cell(lit, eff_unit),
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
                match eval_expr(expr, self.depth + 1, budget) {
                    V::Ok(rv) => match self.validate_runtime_output(rv) {
                        Ok(valid) => V::Ok(Out::Value(valid)),
                        Err(e) => V::Err(e),
                    },
                    V::Missing => V::Missing,
                    V::Err(e) => V::Err(e),
                }
            }
        }
    }

    /// Проверяет и упаковывает литеральную ячейку `Cell::Value` с учётом `output_type`/`eff_unit`.
    fn eval_literal_cell(&self, lit: &Lit, eff_unit: Option<UnitOfMeasure>) -> V<Out> {
        match (lit, &self.t.output_type) {
            (Lit::Rational(v), Pt::ScalarQuantity { quantity, .. }) => {
                V::Ok(Out::Value(Rv::Quantity {
                    value: v.clone(),
                    quantity: *quantity,
                    unit: eff_unit.unwrap_or_else(|| quantity.canonical_unit()),
                }))
            }
            (Lit::Int(n), Pt::ScalarQuantity { quantity, .. }) => V::Ok(Out::Value(Rv::Quantity {
                value: ExactRational::from_i64(*n),
                quantity: *quantity,
                unit: eff_unit.unwrap_or_else(|| quantity.canonical_unit()),
            })),
            (Lit::Quantity { quantity, unit, .. }, _) => {
                if let Err(e) = check_qty_unit(*quantity, *unit) {
                    return V::Err(e);
                }
                if let Some((exp_q, _)) = self.output_qty_unit()
                    && !unit.is_compatible_with(exp_q)
                {
                    return V::Err(E::Unit(UnitError::IncompatibleQuantities {
                        from: *quantity,
                        to: exp_q,
                    }));
                }
                V::Ok(Out::Value(Rv::from_literal(lit)))
            }
            _ => V::Ok(Out::Value(Rv::from_literal(lit))),
        }
    }

    /// Проверяет Fail-Closed размерную согласованность значения, возвращённого `Cell::Formula`.
    fn validate_runtime_output(&self, rv: Rv) -> Result<Rv, E> {
        if let Rv::Quantity { quantity, unit, .. } = &rv {
            check_qty_unit(*quantity, *unit)?;
            if let Some((exp_q, _)) = self.output_qty_unit()
                && !unit.is_compatible_with(exp_q)
            {
                return Err(E::Unit(UnitError::IncompatibleQuantities {
                    from: *quantity,
                    to: exp_q,
                }));
            }
        }
        Ok(rv)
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
            ) if is_dimless_or_count(*quantity) => check_qty_unit(*quantity, *unit)
                .map(|()| unit.to_canonical_affine().to_canonical(value)),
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
}
