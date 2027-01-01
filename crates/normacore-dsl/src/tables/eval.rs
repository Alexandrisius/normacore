//! Полный движок вычисления нормативных таблиц `SmartTables v3` (инварианты I6, I8 и I9).

use normacore_core::{ClassId, ExactRational, OntologyClosure};

use crate::eval::value::{EvalBudget, EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    AxisKey as Key, Expr, InterpolationMode as Mode, LiteralValue as Lit, MAX_EXPR_DEPTH,
    MAX_TABLE_AXES, SmartTable, TableAxis, TableDomain as Dom, TableEntry, TableEvalOutcome as Out,
};
use crate::tables::axis_ops::{
    AnchorAxisKey, axis_arg_to_int, axis_arg_to_rational, entry_axis_coord, in_rational_range,
    key_lit_to_rational, type_err,
};
use crate::tables::interp::{Grid2DMode, GridHit, eval_1d_slice, eval_2d_slice};

/// Колбэк вычисления вложенного выражения `Expr` на заданной глубине со сквозным `EvalBudget`.
pub(super) type ExprEval<'a> = &'a mut dyn FnMut(&Expr, usize, &mut EvalBudget) -> V<Rv>;

/// Нормализованный аргумент оси после проверки `TableDomain` (число, код, булево или класс).
#[derive(Debug, Clone)]
enum NormArg<'a> {
    Num(ExactRational),
    Enum(&'a str),
    Bool(bool),
    Class(ClassId),
}

/// Стековый буфер нормализованных аргументов таблицы (`0` heap-аллокаций `Vec`).
type StackNormArgs<'a> = ([Option<NormArg<'a>>; MAX_TABLE_AXES], usize);

/// Преднормализованный якорь не-интерполируемых осей одного среза (кэшируется 1 раз на срез).
type SliceAnchor<'a> = Vec<(usize, AnchorAxisKey<'a>)>;

/// Контекст вычисления одной таблицы `SmartTable`.
pub(super) struct TableCtx<'a> {
    /// Вычисляемая таблица.
    pub(super) t: &'a SmartTable,
    /// Опциональное замыкание онтологии для `Ontology`-осей.
    closure: Option<&'a OntologyClosure>,
    /// Текущая глубина рекурсии выражений.
    pub(super) depth: usize,
}

/// Вычисляет таблицу `SmartTable` для корневого нерекурсивного вызова (`depth = 0`).
///
/// Рекурсивные оценщики выражений (`Expr::TableLookup`, `RuleBody::TableCheck`) обязаны
/// вызывать [`evaluate_table_with_budget`], передавая общий сквозной [`EvalBudget`].
#[must_use]
pub fn evaluate_table(
    table: &SmartTable,
    args: &[Rv],
    closure: Option<&OntologyClosure>,
    eval_expr: &mut dyn FnMut(&Expr, usize) -> V<Rv>,
) -> V<Out> {
    let mut budget = EvalBudget::default();
    let mut wrapped = |expr: &Expr, d: usize, _b: &mut EvalBudget| eval_expr(expr, d);
    evaluate_table_with_budget(table, args, closure, &mut wrapped, 0, &mut budget)
}

/// Вычисляет таблицу `SmartTable` со сквозным бюджетом шагов `budget` (защита от DAG `DoS`).
#[must_use]
pub fn evaluate_table_with_budget(
    table: &SmartTable,
    args: &[Rv],
    closure: Option<&OntologyClosure>,
    eval_expr: &mut dyn FnMut(&Expr, usize, &mut EvalBudget) -> V<Rv>,
    depth: usize,
    budget: &mut EvalBudget,
) -> V<Out> {
    if let Err(e) = budget.consume() {
        return V::Err(e);
    }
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
    if table.axes.len() > MAX_TABLE_AXES {
        return V::Err(type_err("table_axes", "превышен MAX_TABLE_AXES"));
    }
    let ctx = TableCtx {
        t: table,
        closure,
        depth,
    };
    let (norm_buf, norm_len) = match ctx.normalize_args(args, budget) {
        Ok(Some(v)) => v,
        Ok(None) => return V::Ok(Out::OutOfDomain),
        Err(e) => return V::Err(e),
    };
    let norm = &norm_buf[..norm_len];
    let base = match ctx.eval_base(norm, eval_expr, budget) {
        V::Ok(v) => Some(v),
        V::Missing => None,
        V::Err(e) => return V::Err(e),
    };
    ctx.apply_modifiers(base, eval_expr, budget)
}

/// Проверяет типовую, размерностную и онтологическую совместимость аргумента с осью таблицы.
///
/// Возвращает `Err` при нарушении типа/СИ/битности/ролей/`MissingOntologyClosure` (без проверки
/// `OutOfDomain`), сохраняя доминирование `Err > Missing` в `eval_table_call` (`DRT-Full`).
pub(crate) fn validate_axis_arg_type(
    table_id: &str,
    axis: &TableAxis,
    arg: &Rv,
    closure: Option<&OntologyClosure>,
) -> Result<(), E> {
    match (&axis.domain, arg) {
        (Dom::RationalRange { .. }, _) => axis_arg_to_rational(arg, axis).map(|_| ()),
        (Dom::IntRange { .. }, _) => axis_arg_to_int(arg, axis).map(|_| ()),
        (Dom::EnumSet { .. }, Rv::Enum(_) | Rv::String(_)) | (Dom::BoolDomain, Rv::Bool(_)) => {
            Ok(())
        }
        (Dom::Ontology(sc), Rv::Class(_)) => {
            if !sc.required_roles.is_empty() || !sc.excluded_roles.is_empty() {
                return Err(E::OntologyAxisRolesUnsupported(table_id.to_owned()));
            }
            if closure.is_none() {
                return Err(E::MissingOntologyClosure(table_id.to_owned()));
            }
            Ok(())
        }
        _ => Err(type_err(
            "table_domain",
            format!("ось `{}` не принимает {}", axis.name, arg.kind_name()),
        )),
    }
}

impl TableCtx<'_> {
    /// Клонирует идентификатор таблицы для диагностических ошибок.
    pub(super) fn id(&self) -> String {
        self.t.id.clone()
    }

    /// Проверяет типы и `TableDomain` всех осей на стеке (`0` heap-аллокаций `Vec`); `Ok(None)` = `OutOfDomain`.
    fn normalize_args<'a>(
        &self,
        args: &'a [Rv],
        budget: &mut EvalBudget,
    ) -> Result<Option<StackNormArgs<'a>>, E> {
        let mut out: [Option<NormArg<'a>>; MAX_TABLE_AXES] = std::array::from_fn(|_| None);
        let mut outside = false;
        for (idx, (axis, arg)) in self.t.axes.iter().zip(args).enumerate() {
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
                (Dom::EnumSet { values }, Rv::Enum(s) | Rv::String(s)) => {
                    budget.consume_units(values.len() / 64)?;
                    values
                        .iter()
                        .any(|v| v == s)
                        .then_some(NormArg::Enum(s.as_str()))
                }
                (Dom::BoolDomain, Rv::Bool(b)) => Some(NormArg::Bool(*b)),
                (Dom::Ontology(sc), Rv::Class(c)) => {
                    if !sc.required_roles.is_empty() || !sc.excluded_roles.is_empty() {
                        return Err(E::OntologyAxisRolesUnsupported(self.id()));
                    }
                    budget.consume_units(
                        (sc.include_classes.len() + sc.exclude_classes.len()) / 64,
                    )?;
                    self.require_closure()?
                        .scope_matches_class(sc, *c)
                        .then_some(NormArg::Class(*c))
                }
                _ => {
                    return Err(type_err(
                        "table_domain",
                        format!("ось `{}` не принимает {}", axis.name, arg.kind_name()),
                    ));
                }
            };
            if let Some(v) = item {
                out[idx] = Some(v);
            } else {
                outside = true;
            }
        }
        Ok((!outside).then_some((out, args.len())))
    }

    /// Вычисляет базовую ячейку без модификаторов по `self.t.interpolation`.
    fn eval_base(
        &self,
        norm: &[Option<NormArg<'_>>],
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        match self.t.interpolation {
            Mode::ExactMatch => self.eval_exact(norm, eval_expr, budget),
            Mode::Interpolate1D { axis } => self.eval_1d(norm, axis, eval_expr, budget),
            Mode::Interpolate2DSimplicial {
                axis_x,
                axis_y,
                diagonal,
            } => self.eval_2d(
                norm,
                (axis_x, axis_y),
                Grid2DMode::Simplicial(diagonal),
                eval_expr,
                budget,
            ),
            Mode::Interpolate2DBilinear { axis_x, axis_y } => self.eval_2d(
                norm,
                (axis_x, axis_y),
                Grid2DMode::Bilinear,
                eval_expr,
                budget,
            ),
        }
    }

    /// Списывает `EvalBudget` пропорционально записям и объёму `OntologyScope` с ранним стопом.
    fn charge_scan_budget(&self, budget: &mut EvalBudget) -> Result<(), E> {
        if !self
            .t
            .axes
            .iter()
            .any(|a| matches!(a.domain, Dom::Ontology(_)))
        {
            return budget.consume_units(1 + self.t.entries.len() / 64);
        }
        let mut work = 0usize;
        for entry in &self.t.entries {
            work += entry_scope_weight(entry);
            if work >= 64 {
                budget.consume_units(work / 64)?;
                work &= 63;
            }
        }
        budget.consume()
    }

    /// Точный поиск (`ExactMatch`) с ранним выходом на 2-м совпадении и списанием `EvalBudget`.
    fn eval_exact(
        &self,
        norm: &[Option<NormArg<'_>>],
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        let (mut found, mut work): (Option<&TableEntry>, usize) = (None, 0);
        for entry in &self.t.entries {
            work += entry_scope_weight(entry);
            if work >= 64 {
                if let Err(e) = budget.consume_units(work / 64) {
                    return V::Err(e);
                }
                work &= 63;
            }
            match self.entry_matches_slice(entry, norm, &[]) {
                Ok(true) => {
                    if found.is_some() {
                        return V::Err(E::TableOverlap(self.id()));
                    }
                    found = Some(entry);
                }
                Ok(false) => {}
                Err(e) => return V::Err(e),
            }
        }
        match found {
            Some(entry) => self.eval_cell(&entry.cell, eval_expr, budget),
            None => V::Err(E::TableGap(self.id())),
        }
    }

    /// Преобразует `GridHit` (точный узел или интерполированное число) в итоговый `TableEvalOutcome`.
    fn finish_grid_hit(
        &self,
        hit: V<GridHit<&TableEntry>>,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        match hit {
            V::Ok(GridHit::Exact(entry)) => self.eval_cell(&entry.cell, eval_expr, budget),
            V::Ok(GridHit::Interpolated(v)) => V::Ok(Out::Value(self.wrap_num(v, false))),
            V::Missing => V::Missing,
            V::Err(e) => V::Err(e),
        }
    }

    /// Возвращает все записи, попадающие в срез `norm` (кроме `skip`), проверяя якорь среза.
    fn slice_entries<'e, 'a: 'e, T>(
        &'e self,
        norm: &'e [Option<NormArg<'a>>],
        skip: &'e [usize],
        mut extract: impl FnMut(&'e TableEntry) -> Result<T, E> + 'e,
    ) -> impl Iterator<Item = Result<T, E>> + 'e {
        let mut anchor: Option<SliceAnchor<'e>> = None;
        self.t.entries.iter().filter_map(move |entry| {
            match self.entry_matches_slice(entry, norm, skip) {
                Ok(false) => None,
                Err(e) => Some(Err(e)),
                Ok(true) => Some(
                    self.check_slice_consistency(&mut anchor, entry, skip)
                        .and_then(|()| extract(entry)),
                ),
            }
        })
    }

    /// 1D-интерполяция по срезу с пропорциональным `EvalBudget` и детектом перекрытия срезов.
    fn eval_1d(
        &self,
        norm: &[Option<NormArg<'_>>],
        ax: usize,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        if let Err(e) = self.charge_scan_budget(budget) {
            return V::Err(e);
        }
        let Some(axis) = self.t.axes.get(ax) else {
            return V::Err(E::TableGap(self.id()));
        };
        let Some(Some(NormArg::Num(target))) = norm.get(ax) else {
            return V::Err(type_err("interp_1d", "нечисловой аргумент оси"));
        };
        let skip = [ax];
        let iter = self.slice_entries(norm, &skip, |e| {
            entry_axis_coord(e, ax, axis).map(|c| (c, e))
        });
        let hit = eval_1d_slice(&self.t.id, target, iter, |entry| {
            self.eval_cell_num(&entry.cell, eval_expr, budget)
        });
        self.finish_grid_hit(hit, eval_expr, budget)
    }

    /// 2D-интерполяция по срезу с пропорциональным `EvalBudget` и детектом перекрытия срезов.
    fn eval_2d(
        &self,
        norm: &[Option<NormArg<'_>>],
        (ax, ay): (usize, usize),
        mode: Grid2DMode,
        eval_expr: ExprEval<'_>,
        budget: &mut EvalBudget,
    ) -> V<Out> {
        if let Err(e) = self.charge_scan_budget(budget) {
            return V::Err(e);
        }
        let (Some(axis_x), Some(axis_y)) = (self.t.axes.get(ax), self.t.axes.get(ay)) else {
            return V::Err(E::TableGap(self.id()));
        };
        if ax == ay {
            return V::Err(type_err("interp_2d", "оси axis_x и axis_y совпадают"));
        }
        let (Some(Some(NormArg::Num(tx))), Some(Some(NormArg::Num(ty)))) =
            (norm.get(ax), norm.get(ay))
        else {
            return V::Err(type_err("interp_2d", "нечисловые аргументы 2D"));
        };
        let skip = [ax, ay];
        let iter = self.slice_entries(norm, &skip, |e| {
            let cx = entry_axis_coord(e, ax, axis_x)?;
            let cy = entry_axis_coord(e, ay, axis_y)?;
            Ok(((cx, cy), e))
        });
        let hit = eval_2d_slice(&self.t.id, (tx, ty), mode, iter, |entry| {
            self.eval_cell_num(&entry.cell, eval_expr, budget)
        });
        self.finish_grid_hit(hit, eval_expr, budget)
    }

    /// Проверяет согласованность ключей не-интерполируемых осей по преднормализованному якорю.
    fn check_slice_consistency<'e>(
        &self,
        anchor: &mut Option<SliceAnchor<'e>>,
        entry: &'e TableEntry,
        skip: &[usize],
    ) -> Result<(), E> {
        let Some(ref first) = *anchor else {
            let mut keys = Vec::with_capacity(self.t.axes.len().saturating_sub(skip.len()));
            for (idx, axis) in self.t.axes.iter().enumerate() {
                if !skip.contains(&idx) {
                    keys.push((idx, AnchorAxisKey::from_key(&entry.keys[idx], axis)?));
                }
            }
            *anchor = Some(keys);
            return Ok(());
        };
        for (idx, a_key) in first {
            if !a_key.matches(&entry.keys[*idx], &self.t.axes[*idx])? {
                return Err(E::TableOverlap(self.id()));
            }
        }
        Ok(())
    }

    /// Проверяет совпадение одной записи по всем осям, кроме `skip`.
    fn entry_matches_slice(
        &self,
        entry: &TableEntry,
        norm: &[Option<NormArg<'_>>],
        skip: &[usize],
    ) -> Result<bool, E> {
        if entry.keys.len() != self.t.axes.len() {
            return Err(E::WrongTableArity {
                table_id: self.id(),
                expected: self.t.axes.len(),
                actual: entry.keys.len(),
            });
        }
        for (idx, ((axis, key), arg_opt)) in
            self.t.axes.iter().zip(&entry.keys).zip(norm).enumerate()
        {
            if skip.contains(&idx) {
                continue;
            }
            let Some(arg) = arg_opt else {
                return Ok(false);
            };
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
                (NormArg::Num(v), Key::IntRange { min, max }) => {
                    *v >= ExactRational::from_i64(*min) && *v <= ExactRational::from_i64(*max)
                }
                (NormArg::Enum(s), Key::Exact(Lit::Enum(k) | Lit::String(k))) => *s == k.as_str(),
                (NormArg::Bool(b), Key::Exact(Lit::Bool(k))) => *b == *k,
                (NormArg::Class(c), Key::OntologyScope(sc)) => {
                    if !sc.required_roles.is_empty() || !sc.excluded_roles.is_empty() {
                        return Err(E::OntologyAxisRolesUnsupported(self.id()));
                    }
                    self.require_closure()?.scope_matches_class(sc, *c)
                }
                (NormArg::Class(c), Key::Exact(Lit::Class(k))) => {
                    self.require_closure()?.is_subclass_of(*c, *k)
                }
                _ => {
                    return Err(type_err(
                        "axis_key",
                        format!(
                            "несовместимый ключ {} на оси `{}`",
                            key.kind_name(),
                            axis.name
                        ),
                    ));
                }
            };
            if !ok {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Возвращает замыкание `OntologyClosure` или `MissingOntologyClosure`.
    fn require_closure(&self) -> Result<&OntologyClosure, E> {
        self.closure
            .ok_or_else(|| E::MissingOntologyClosure(self.id()))
    }
}

/// Вычисляет стоимость сканирования записи `entry` с учётом всех ключей `OntologyScope`.
fn entry_scope_weight(entry: &TableEntry) -> usize {
    entry.keys.iter().fold(1usize, |acc, k| match k {
        Key::OntologyScope(sc) => acc + sc.include_classes.len() + sc.exclude_classes.len(),
        _ => acc,
    })
}
