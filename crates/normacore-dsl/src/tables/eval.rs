//! Полный движок вычисления нормативных таблиц `SmartTables v3` (инварианты I6, I8 и I9).

use normacore_core::{
    ClassId, ExactRational, OntologyClosure, PhysicalQuantity as Pq, PropertyType as Pt,
    UnitOfMeasure, convert_exact,
};

use crate::eval::value::{EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    AxisKey as Key, CellValue as Cell, Expr, InterpolationMode as Mode, LiteralValue as Lit,
    MAX_EXPR_DEPTH, SmartTable, TableAxis, TableDomain as Dom, TableEntry, TableEvalOutcome as Out,
};
use crate::tables::interp::{
    Grid2DMode, GridHit, axis_arg_to_int, axis_arg_to_rational, entry_axis_coord, eval_1d_slice,
    eval_2d_slice, in_rational_range, is_dimless_or_count, key_lit_to_rational, to_i64_if_fits,
    type_err,
};

/// Колбэк вычисления вложенного выражения `Expr` на заданной глубине.
pub(super) type ExprEval<'a> = &'a mut dyn FnMut(&Expr, usize) -> V<Rv>;

/// Нормализованный аргумент оси после проверки `TableDomain` (число, код, булево или класс).
#[derive(Debug, Clone)]
enum NormArg<'a> {
    Num(ExactRational),
    Enum(&'a str),
    Bool(bool),
    Class(ClassId),
}

/// Контекст вычисления одной таблицы `SmartTable`.
pub(super) struct TableCtx<'a> {
    /// Вычисляемая таблица.
    pub(super) t: &'a SmartTable,
    /// Опциональное замыкание онтологии для `Ontology`-осей.
    closure: Option<&'a OntologyClosure>,
    /// Текущая глубина рекурсии выражений.
    pub(super) depth: usize,
}

/// Вычисляет нормативную таблицу `SmartTable` для аргументов `args`.
///
/// Проверяет глубину, арность и `TableDomain` (`OutOfDomain`), отбирает срез по
/// не-интерполируемым осям, вычисляет базовую ячейку с интерполяцией и применяет модификаторы.
#[must_use]
pub fn evaluate_table(
    table: &SmartTable,
    args: &[Rv],
    closure: Option<&OntologyClosure>,
    eval_expr: &mut dyn FnMut(&Expr, usize) -> V<Rv>,
    depth: usize,
) -> V<Out> {
    if depth > MAX_EXPR_DEPTH {
        return V::Err(E::MaxDepthExceeded {
            max: MAX_EXPR_DEPTH,
        });
    }
    if args.len() != table.axes.len() {
        return V::Err(E::WrongTableArity {
            table_id: table.id.clone(),
            expected: table.axes.len(),
            actual: args.len(),
        });
    }
    let ctx = TableCtx {
        t: table,
        closure,
        depth,
    };
    let norm = match ctx.normalize_args(args) {
        Ok(Some(v)) => v,
        Ok(None) => return V::Ok(Out::OutOfDomain),
        Err(e) => return V::Err(e),
    };
    let base = match ctx.eval_base(&norm, eval_expr) {
        V::Ok(v) => v,
        other => return other,
    };
    ctx.apply_modifiers(base, eval_expr)
}

impl TableCtx<'_> {
    /// Клонирует идентификатор таблицы для диагностических ошибок.
    pub(super) fn id(&self) -> String {
        self.t.id.clone()
    }

    /// Проверяет типы и `TableDomain` всех осей; `Ok(None)` означает `OutOfDomain`.
    fn normalize_args<'a>(&self, args: &'a [Rv]) -> Result<Option<Vec<NormArg<'a>>>, E> {
        let (mut out, mut outside) = (Vec::with_capacity(args.len()), false);
        for (axis, arg) in self.t.axes.iter().zip(args) {
            let item = match (&axis.domain, arg) {
                (
                    Dom::RationalRange {
                        min,
                        max,
                        inclusive_min: i0,
                        inclusive_max: i1,
                    },
                    _,
                ) => {
                    let v = axis_arg_to_rational(arg, axis)?;
                    in_rational_range(&v, min, max, *i0, *i1).then_some(NormArg::Num(v))
                }
                (Dom::IntRange { min, max }, _) => axis_arg_to_int(arg, axis)?
                    .filter(|&n| n >= *min && n <= *max)
                    .map(|n| NormArg::Num(ExactRational::from_i64(n))),
                (Dom::EnumSet { values }, Rv::Enum(s) | Rv::String(s)) => values
                    .iter()
                    .any(|v| v == s)
                    .then_some(NormArg::Enum(s.as_str())),
                (Dom::BoolDomain, Rv::Bool(b)) => Some(NormArg::Bool(*b)),
                (Dom::Ontology(sc), Rv::Class(c)) => self
                    .require_closure()?
                    .scope_matches_class(sc, *c)
                    .then_some(NormArg::Class(*c)),
                _ => return Err(type_err("table_domain", format!("аргумент {arg:?}"))),
            };
            if let Some(v) = item {
                out.push(v);
            } else {
                outside = true;
            }
        }
        Ok((!outside).then_some(out))
    }

    /// Вычисляет базовый исход таблицы по режиму `t.interpolation`.
    fn eval_base(&self, args: &[NormArg<'_>], eval_expr: ExprEval<'_>) -> V<Out> {
        let hit = match self.t.interpolation {
            Mode::ExactMatch => match self.filtered_entries(args, (None, None)) {
                Ok(rows) => match rows.as_slice() {
                    [] => V::Err(E::TableGap(self.id())),
                    [only] => V::Ok(GridHit::Exact(*only)),
                    _ => V::Err(E::TableOverlap(self.id())),
                },
                Err(e) => V::Err(e),
            },
            Mode::Interpolate1D { axis } => self.eval_1d(args, axis, eval_expr),
            Mode::Interpolate2DSimplicial {
                axis_x,
                axis_y,
                diagonal,
            } => self.eval_2d(
                args,
                (axis_x, axis_y),
                Grid2DMode::Simplicial(diagonal),
                eval_expr,
            ),
            Mode::Interpolate2DBilinear { axis_x, axis_y } => {
                self.eval_2d(args, (axis_x, axis_y), Grid2DMode::Bilinear, eval_expr)
            }
        };
        match hit {
            V::Ok(GridHit::Exact(e)) => self.eval_cell(&e.cell, eval_expr),
            V::Ok(GridHit::Interpolated(v)) => V::Ok(Out::Value(self.wrap_num(v, false))),
            V::Missing => V::Missing,
            V::Err(e) => V::Err(e),
        }
    }

    /// Отбирает 1D-срез и выполняет `eval_1d_slice`.
    fn eval_1d<'a>(
        &'a self,
        args: &[NormArg<'_>],
        ax: usize,
        eval_expr: ExprEval<'_>,
    ) -> V<GridHit<&'a TableEntry>> {
        let prep = self
            .interp_axis(args, ax)
            .and_then(|p| Ok((p, self.filtered_entries(args, (Some(ax), None))?)));
        let ((def, tx), rows) = match prep {
            Ok(v) => v,
            Err(e) => return V::Err(e),
        };
        let slice = rows
            .into_iter()
            .map(|e| entry_axis_coord(e, ax, def).map(|c| (c, e)));
        eval_1d_slice(&self.t.id, tx, slice, |e| {
            self.eval_cell_num(&e.cell, eval_expr)
        })
    }

    /// Отбирает 2D-срез и выполняет `eval_2d_slice`.
    fn eval_2d<'a>(
        &'a self,
        args: &[NormArg<'_>],
        axes_xy: (usize, usize),
        mode: Grid2DMode,
        eval_expr: ExprEval<'_>,
    ) -> V<GridHit<&'a TableEntry>> {
        let (ax, ay) = axes_xy;
        if ax == ay {
            return V::Err(type_err(
                "interp_2d",
                "оси axis_x и axis_y совпадают".into(),
            ));
        }
        let prep = self.interp_axis(args, ax).and_then(|x| {
            Ok((
                x,
                self.interp_axis(args, ay)?,
                self.filtered_entries(args, (Some(ax), Some(ay)))?,
            ))
        });
        let ((dx, tx), (dy, ty), rows) = match prep {
            Ok(v) => v,
            Err(e) => return V::Err(e),
        };
        let slice = rows.into_iter().map(|e| {
            Ok((
                (entry_axis_coord(e, ax, dx)?, entry_axis_coord(e, ay, dy)?),
                e,
            ))
        });
        eval_2d_slice(&self.t.id, (tx, ty), mode, slice, |e| {
            self.eval_cell_num(&e.cell, eval_expr)
        })
    }

    /// Возвращает описание и координату интерполируемой оси `idx`.
    fn interp_axis<'a>(
        &'a self,
        args: &'a [NormArg<'_>],
        idx: usize,
    ) -> Result<(&'a TableAxis, &'a ExactRational), E> {
        let (Some(def), Some(arg)) = (self.t.axes.get(idx), args.get(idx)) else {
            return Err(E::TableGap(self.id()));
        };
        let NormArg::Num(coord) = arg else {
            return Err(type_err("interp_axis", format!("{arg:?}")));
        };
        Ok((def, coord))
    }

    /// Отбирает записи, совпавшие со всеми осями `args`, кроме указанных в `skip`.
    fn filtered_entries<'a>(
        &'a self,
        args: &[NormArg<'_>],
        skip: (Option<usize>, Option<usize>),
    ) -> Result<Vec<&'a TableEntry>, E> {
        let mut matched = Vec::new();
        'rows: for entry in &self.t.entries {
            if entry.keys.len() != self.t.axes.len() {
                return Err(E::WrongTableArity {
                    table_id: self.id(),
                    expected: self.t.axes.len(),
                    actual: entry.keys.len(),
                });
            }
            for (i, ((axis, key), arg)) in self.t.axes.iter().zip(&entry.keys).zip(args).enumerate()
            {
                if skip.0 == Some(i) || skip.1 == Some(i) {
                    continue;
                }
                let ok = match (arg, key) {
                    (NormArg::Num(v), Key::Exact(lit)) => *v == key_lit_to_rational(lit, axis)?,
                    (
                        NormArg::Num(v),
                        Key::RationalRange {
                            min,
                            max,
                            inclusive_min: i0,
                            inclusive_max: i1,
                        },
                    ) => in_rational_range(v, min, max, *i0, *i1),
                    (NormArg::Num(v), Key::IntRange { min, max }) => in_rational_range(
                        v,
                        &ExactRational::from_i64(*min),
                        &ExactRational::from_i64(*max),
                        true,
                        true,
                    ),
                    (NormArg::Enum(s), Key::Exact(Lit::Enum(k) | Lit::String(k))) => {
                        *s == k.as_str()
                    }
                    (NormArg::Bool(b), Key::Exact(Lit::Bool(k))) => *b == *k,
                    (NormArg::Class(c), Key::OntologyScope(sc)) => {
                        self.require_closure()?.scope_matches_class(sc, *c)
                    }
                    (NormArg::Class(c), Key::Exact(Lit::Class(k))) => {
                        self.require_closure()?.is_subclass_of(*c, *k)
                    }
                    _ => return Err(type_err("axis_key", format!("ключ {key:?}"))),
                };
                if !ok {
                    continue 'rows;
                }
            }
            matched.push(entry);
        }
        Ok(matched)
    }

    /// Вычисляет алгебраическое значение ячейки `CellValue` в `TableEvalOutcome`.
    pub(super) fn eval_cell(&self, cell: &Cell, eval_expr: ExprEval<'_>) -> V<Out> {
        match cell {
            Cell::Value(lit) => {
                let rv = match (lit, &self.t.output_type, self.t.output_unit) {
                    (Lit::Rational(v), Pt::ScalarQuantity { quantity, .. }, Some(unit)) => {
                        Rv::Quantity {
                            value: v.clone(),
                            quantity: *quantity,
                            unit,
                        }
                    }
                    _ => Rv::from_literal(lit),
                };
                V::Ok(Out::Value(rv))
            }
            Cell::Range { min, max, unit } => {
                let eff_unit = (*unit).or(self.t.output_unit);
                let quantity = self
                    .output_qty_unit()
                    .map(|(q, _)| q)
                    .or_else(|| eff_unit.map(UnitOfMeasure::quantity));
                V::Ok(Out::Range {
                    min: min.clone(),
                    max: max.clone(),
                    quantity,
                    unit: eff_unit,
                })
            }
            Cell::NotRegulated => V::Ok(Out::NotRegulated),
            Cell::Prohibited => V::Ok(Out::Prohibited),
            Cell::CrossRef(s) => V::Ok(Out::CrossRef(s.clone())),
            Cell::Formula(expr) => {
                if self.depth >= MAX_EXPR_DEPTH {
                    return V::Err(E::MaxDepthExceeded {
                        max: MAX_EXPR_DEPTH,
                    });
                }
                eval_expr(expr, self.depth + 1).map(Out::Value)
            }
        }
    }

    /// Вычисляет ячейку и извлекает число в рабочей единице таблицы для интерполяции.
    fn eval_cell_num(&self, cell: &Cell, eval_expr: ExprEval<'_>) -> V<ExactRational> {
        let rv = match self.eval_cell(cell, eval_expr) {
            V::Ok(Out::Value(v)) => v,
            V::Ok(_) => return V::Err(E::NonNumericInterpolation(self.id())),
            V::Missing => return V::Missing,
            V::Err(e) => return V::Err(e),
        };
        let target = self
            .t
            .output_unit
            .or_else(|| self.output_qty_unit().map(|(_, u)| u));
        let res = match (target, &rv) {
            (Some(u), Rv::Quantity { value, unit, .. }) => {
                convert_exact(value, *unit, u).map_err(E::Unit)
            }
            (Some(u), Rv::Int(_)) if matches!(u.quantity(), Pq::Dimensionless | Pq::Count) => {
                rv.convert_to_unit(u)
            }
            (_, Rv::Rational(v)) => Ok(v.clone()),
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

    /// Возвращает замыкание `OntologyClosure` или `MissingOntologyClosure`.
    fn require_closure(&self) -> Result<&OntologyClosure, E> {
        self.closure
            .ok_or_else(|| E::MissingOntologyClosure(self.id()))
    }
}
