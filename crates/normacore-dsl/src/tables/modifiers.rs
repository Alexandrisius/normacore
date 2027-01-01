//! Применение сносок-модификаторов (`Cumulative`, `FirstMatch`, `BestOf`) таблиц `SmartTables`.

use normacore_core::{ExactRational, PhysicalQuantity as Pq, convert_exact};

use crate::eval::value::{EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    BonusDirection as Dir, MAX_EXPR_DEPTH, ModifierOp as Op, ModifierPolicy as Policy,
    TableEvalOutcome as Out, TableModifier,
};
use crate::tables::eval::{ExprEval, TableCtx};
use crate::tables::interp::{apply_range_modifier, apply_rational_modifier, is_dimless_or_count};

impl TableCtx<'_> {
    /// Оценивает `when` всех модификаторов и применяет `t.modifier_policy`.
    pub(super) fn apply_modifiers(&self, base: Out, eval_expr: ExprEval<'_>) -> V<Out> {
        let (mut triggered, mut has_missing) = (Vec::new(), false);
        for m in &self.t.modifiers {
            if self.depth >= MAX_EXPR_DEPTH {
                return V::Err(E::MaxDepthExceeded {
                    max: MAX_EXPR_DEPTH,
                });
            }
            match eval_expr(&m.when, self.depth + 1) {
                V::Err(e) => return V::Err(e),
                V::Missing => has_missing = true,
                V::Ok(v) => match v.as_bool("table_modifier_when") {
                    Ok(true) => triggered.push(m),
                    Ok(false) => {}
                    Err(e) => return V::Err(e),
                },
            }
        }
        if has_missing {
            return V::Missing;
        }
        let Some(&first) = triggered.first() else {
            return V::Ok(base);
        };
        match self.t.modifier_policy {
            Policy::FirstMatch => self.apply_one(base, first, eval_expr),
            Policy::Cumulative => {
                let mut cur = base;
                for m in triggered {
                    match self.apply_one(cur, m, eval_expr) {
                        V::Ok(next) => cur = next,
                        other => return other,
                    }
                }
                V::Ok(cur)
            }
            Policy::BestOf(dir) => self.apply_best_of(&base, &triggered, dir, eval_expr),
        }
    }

    /// Применяет каждый сработавший модификатор к базе независимо и выбирает лучший.
    fn apply_best_of(
        &self,
        base: &Out,
        triggered: &[&TableModifier],
        dir: Dir,
        eval_expr: ExprEval<'_>,
    ) -> V<Out> {
        let (mut best, mut missing): (Option<(Out, ExactRational, Option<Pq>)>, bool) =
            (None, false);
        for &m in triggered {
            let cand = match self.apply_one(base.clone(), m, eval_expr) {
                V::Ok(v) => v,
                V::Missing => {
                    missing = true;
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
        if missing {
            V::Missing
        } else {
            V::Ok(best.map_or_else(|| base.clone(), |(o, _, _)| o))
        }
    }

    /// Применяет один модификатор к текущему `TableEvalOutcome`.
    fn apply_one(&self, outcome: Out, m: &TableModifier, eval_expr: ExprEval<'_>) -> V<Out> {
        if let Op::OverrideCell(new_cell) = &m.op {
            return self.eval_cell(new_cell, eval_expr);
        }
        self.apply_numeric_modifier(outcome, m)
            .map_or_else(V::Err, V::Ok)
    }

    /// Применяет числовой модификатор (`Scale`/`Add`/`Clamp`) к скаляру или `Range`.
    fn apply_numeric_modifier(&self, outcome: Out, m: &TableModifier) -> Result<Out, E> {
        let work_opt = self
            .t
            .output_unit
            .or_else(|| self.output_qty_unit().map(|(_, u)| u));
        match outcome {
            Out::Value(Rv::Quantity {
                value,
                quantity,
                unit,
            }) => {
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
                let v = apply_rational_modifier(&self.t.id, &ExactRational::from_i64(n), &m.op)?;
                Ok(Out::Value(self.wrap_num(v, true)))
            }
            Out::Value(Rv::Rational(v)) => Ok(Out::Value(
                self.wrap_num(apply_rational_modifier(&self.t.id, &v, &m.op)?, false),
            )),
            Out::Range {
                min,
                max,
                quantity,
                unit,
            } => {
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
