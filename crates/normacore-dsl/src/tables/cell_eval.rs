//! Вычисление ячеек `CellValue`, упаковка чисел и полная Fail-Closed проверка `output_type`/СИ.

use normacore_core::{
    ExactRational, PhysicalQuantity as Pq, PropertyType as Pt, UnitError, UnitOfMeasure,
};

use crate::eval::value::{EvalBudget, EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{CellValue as Cell, LiteralValue as Lit, MAX_EXPR_DEPTH, TableEvalOutcome as Out};
use crate::tables::axis_ops::{
    check_qty_unit, check_rational_bits, is_dimless_or_count, to_i64_if_fits, type_err,
};
use crate::tables::eval::{ExprEval, TableCtx};

/// Проверяет совместимость единицы `unit` с ожидаемой физической размерностью `exp_q`.
const fn check_expected_unit(from_q: Pq, unit: UnitOfMeasure, exp_q: Pq) -> Result<(), E> {
    if unit.is_compatible_with(exp_q) {
        Ok(())
    } else {
        Err(E::Unit(UnitError::IncompatibleQuantities {
            from: from_q,
            to: exp_q,
        }))
    }
}

/// Проверяет физическую величину `(value, quantity, unit)` на СИ, битность и ожидаемую `exp_q`.
fn check_qty_val(v: &ExactRational, q: Pq, u: UnitOfMeasure, exp_q: Pq) -> Result<(), E> {
    check_qty_unit(q, u)?;
    check_rational_bits(v)?;
    check_expected_unit(q, u, exp_q)
}

/// Проверяет код `Enum` в `allowed_values` со списанием пропорционального `EvalBudget`.
fn check_enum_allowed(
    s: &str,
    allowed: &[String],
    op: &'static str,
    budget: &mut EvalBudget,
) -> Result<Rv, E> {
    budget.consume_units(allowed.len() / 64)?;
    if allowed.iter().any(|v| v == s) {
        Ok(Rv::Enum(s.to_owned()))
    } else {
        Err(type_err(op, "значение Enum вне output_type.allowed_values"))
    }
}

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
            Cell::Value(lit) => self.eval_literal_cell(lit, eff_unit, budget),
            Cell::Range { min, max, unit } => {
                if !matches!(self.t.output_type, Pt::Range { .. }) {
                    return V::Err(type_err(
                        "table_cell_range",
                        "ячейка Range требует output_type = Range",
                    ));
                }
                if min > max {
                    return V::Err(E::InvalidRangeBounds);
                }
                if let Err(e) = check_rational_bits(min).and_then(|()| check_rational_bits(max)) {
                    return V::Err(e);
                }
                let final_unit = (*unit).or(eff_unit);
                if let (Some((exp_q, _)), Some(u)) = (self.output_qty_unit(), final_unit)
                    && let Err(e) = check_expected_unit(u.quantity(), u, exp_q)
                {
                    return V::Err(e);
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
                if matches!(self.t.output_type, Pt::Range { .. }) {
                    return V::Err(type_err(
                        "table_formula_output",
                        "CellValue::Formula недопустима для output_type = Range",
                    ));
                }
                if let Err(e) = budget.consume() {
                    return V::Err(e);
                }
                if self.depth >= MAX_EXPR_DEPTH {
                    return V::Err(E::MaxDepthExceeded {
                        max: MAX_EXPR_DEPTH,
                    });
                }
                match eval_expr(expr, self.depth + 1, budget) {
                    V::Ok(rv) => match self.validate_runtime_output(rv, budget) {
                        Ok(valid) => V::Ok(Out::Value(valid)),
                        Err(e) => V::Err(e),
                    },
                    V::Missing => V::Missing,
                    V::Err(e) => V::Err(e),
                }
            }
        }
    }

    /// Проверяет и упаковывает литеральную ячейку `Cell::Value` под строгий сорт `output_type`.
    fn eval_literal_cell(
        &self,
        lit: &Lit,
        eff_unit: Option<UnitOfMeasure>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let res = match (&self.t.output_type, lit) {
            (
                Pt::ScalarQuantity {
                    quantity,
                    canonical_unit,
                },
                Lit::Rational(_) | Lit::Int(_),
            ) => {
                let unit = eff_unit.unwrap_or(*canonical_unit);
                let val = if let Lit::Rational(v) = lit {
                    check_rational_bits(v).map(|()| v.clone())
                } else if let Lit::Int(n) = lit {
                    Ok(ExactRational::from_i64(*n))
                } else {
                    Ok(ExactRational::zero())
                };
                check_qty_unit(*quantity, unit).and_then(|()| {
                    val.map(|value| Rv::Quantity {
                        value,
                        quantity: *quantity,
                        unit,
                    })
                })
            }
            (
                Pt::ScalarQuantity {
                    quantity: exp_q, ..
                },
                Lit::Quantity {
                    value,
                    quantity,
                    unit,
                },
            ) => check_qty_val(value, *quantity, *unit, *exp_q).map(|()| Rv::from_literal(lit)),
            (Pt::ScalarInt, Lit::Int(_))
            | (Pt::ScalarBool, Lit::Bool(_))
            | (Pt::ScalarString, Lit::String(_))
            | (Pt::ScalarDate, Lit::Date(_))
            | (Pt::FireRating, Lit::FireRating(_)) => Ok(Rv::from_literal(lit)),
            (Pt::ScalarEnum { allowed_values }, Lit::Enum(s) | Lit::String(s)) => {
                check_enum_allowed(s, allowed_values, "table_cell_value", budget)
            }
            _ => Err(type_err(
                "table_cell_value",
                "тип литерала ячейки несовместим с output_type таблицы",
            )),
        };
        res.map_or_else(V::Err, |v| V::Ok(Out::Value(v)))
    }

    /// Выполняет полную Fail-Closed проверку и канонизацию сорта результата `Cell::Formula`.
    fn validate_runtime_output(&self, rv: Rv, budget: &mut EvalBudget) -> Result<Rv, E> {
        match (&self.t.output_type, rv) {
            (
                Pt::ScalarQuantity {
                    quantity: exp_q, ..
                },
                Rv::Quantity {
                    value,
                    quantity,
                    unit,
                },
            ) => {
                check_qty_val(&value, quantity, unit, *exp_q)?;
                Ok(Rv::Quantity {
                    value,
                    quantity,
                    unit,
                })
            }
            (
                Pt::ScalarQuantity {
                    quantity,
                    canonical_unit,
                },
                rv @ (Rv::Rational(_) | Rv::Int(_)),
            ) if is_dimless_or_count(*quantity) => {
                if let Rv::Rational(v) = &rv {
                    check_rational_bits(v)?;
                }
                self.convert_dimless_to_qty(&rv, *quantity, *canonical_unit)
            }
            (Pt::ScalarInt, Rv::Int(n)) => Ok(Rv::Int(n)),
            (Pt::ScalarInt, Rv::Rational(r)) => {
                check_rational_bits(&r)?;
                Ok(Rv::Rational(r))
            }
            (
                Pt::ScalarInt,
                Rv::Quantity {
                    value,
                    quantity: Pq::Count,
                    unit,
                },
            ) => {
                check_qty_val(&value, Pq::Count, unit, Pq::Count)?;
                Ok(self.wrap_num(value, true))
            }
            (Pt::ScalarBool, v @ Rv::Bool(_))
            | (Pt::ScalarString, v @ Rv::String(_))
            | (Pt::ScalarDate, v @ Rv::Date(_))
            | (Pt::FireRating, v @ Rv::FireRating(_)) => Ok(v),
            (Pt::ScalarEnum { allowed_values }, Rv::Enum(s) | Rv::String(s)) => {
                check_enum_allowed(&s, allowed_values, "table_formula_output", budget)
            }
            (_, other) => Err(type_err(
                "table_formula_output",
                format!(
                    "тип результата формулы ({}) несовместим с output_type таблицы",
                    other.kind_name()
                ),
            )),
        }
    }

    /// Канонизует безразмерное/штучное `Rational`/`Int` в `Rv::Quantity` с единицей таблицы.
    fn convert_dimless_to_qty(
        &self,
        rv: &Rv,
        quantity: Pq,
        canonical_unit: UnitOfMeasure,
    ) -> Result<Rv, E> {
        let target = self.t.output_unit.unwrap_or(canonical_unit);
        check_qty_unit(quantity, target)?;
        let conv = rv.convert_to_unit(target)?;
        check_rational_bits(&conv)?;
        Ok(Rv::Quantity {
            value: conv,
            quantity,
            unit: target,
        })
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
        res.and_then(|v| {
            check_rational_bits(&v)?;
            Ok(v)
        })
        .map_or_else(V::Err, V::Ok)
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
