//! Точная рациональная 1D/2D интерполяция и `ExactRational`-арифметика осей и диапазонов
//! `SmartTables v3` (0 `f64`, формулы тождественны `Z3` `QF_LRA`/`QF_NRA`, инварианты I8 и I9).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use normacore_core::{ExactRational, PhysicalQuantity, convert_exact};

use crate::eval::value::{EvalError as E, EvalVal as V, RuntimeValue as Rv};
use crate::ir::{
    AxisKey, LiteralValue as Lit, ModifierOp as Op, SimplicialDiagonal, TableAxis, TableEntry,
};

/// Угол прямоугольной ячейки 2D-сетки `[x0, x1] × [y0, y1]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GridCorner {
    /// Левый нижний угол `(x0, y0)`.
    BottomLeft,
    /// Правый нижний угол `(x1, y0)`.
    BottomRight,
    /// Левый верхний угол `(x0, y1)`.
    TopLeft,
    /// Правый верхний угол `(x1, y1)`.
    TopRight,
}

/// Шаблон реально задействованных вершин 2D-интерполяции и их весов (сумма весов строго `1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stencil2D {
    /// Две вершины диагонали ячейки симплекса.
    Edge([(GridCorner, ExactRational); 2]),
    /// Три вершины активного треугольника (`Interpolate2DSimplicial`, `QF_LRA`).
    Triangle([(GridCorner, ExactRational); 3]),
    /// Четыре вершины прямоугольника (`Interpolate2DBilinear`, `QF_NRA`).
    Quad([(GridCorner, ExactRational); 4]),
}

impl Stencil2D {
    /// Возвращает срез пар `(угол, вес)` для всех участвующих вершин.
    #[must_use]
    pub const fn as_slice(&self) -> &[(GridCorner, ExactRational)] {
        match self {
            Self::Edge(p) => p,
            Self::Triangle(p) => p,
            Self::Quad(p) => p,
        }
    }
}

/// Режим 2D-интерполяции на сетке.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grid2DMode {
    /// Кусочно-линейная симплициальная интерполяция (`QF_LRA`).
    Simplicial(SimplicialDiagonal),
    /// Билинейная интерполяция по четырём углам (`QF_NRA`).
    Bilinear,
}

/// Итог поиска и вычисления точки на 1D- или 2D-сетке.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridHit<T> {
    /// Точное попадание в узел сетки (ячейка возвращается целиком).
    Exact(T),
    /// Точное рациональное значение, полученное 1D- или 2D-интерполяцией.
    Interpolated(ExactRational),
}

/// Результат поиска координаты `target` в отсортированном `BTreeSet` (узел, скобка или дыра).
enum AxisBracket {
    Exact(ExactRational),
    Between(ExactRational, ExactRational),
    Gap,
}

/// Вычисляет безразмерный параметр `t = (coord - lo) / (hi - lo)` с защитой от нуля.
pub fn unit_param(
    coord: &ExactRational,
    lo: &ExactRational,
    hi: &ExactRational,
) -> Result<ExactRational, E> {
    let span = hi - lo;
    if span.is_zero() {
        return Err(E::DivisionByZero);
    }
    Ok((coord - lo).checked_div(&span)?)
}

/// Точная линейная 1D-интерполяция `z0 + (x - x0) / (x1 - x0) * (z1 - z0)` в $\mathbb{Q}$.
pub fn interpolate_1d(
    x: &ExactRational,
    x0: &ExactRational,
    x1: &ExactRational,
    z0: &ExactRational,
    z1: &ExactRational,
) -> Result<ExactRational, E> {
    let t = unit_param(x, x0, x1)?;
    Ok(z0 + &(&t * &(z1 - z0)))
}

/// Строит шаблон весов для симплициальной 2D-интерполяции (`QF_LRA`).
#[must_use]
pub fn simplicial_stencil(
    u: &ExactRational,
    v: &ExactRational,
    diagonal: SimplicialDiagonal,
) -> Stencil2D {
    use GridCorner as C;
    let one = ExactRational::one();
    match diagonal {
        SimplicialDiagonal::Main => match u.cmp(v) {
            Ordering::Equal => {
                Stencil2D::Edge([(C::BottomLeft, &one - u), (C::TopRight, u.clone())])
            }
            Ordering::Greater => Stencil2D::Triangle([
                (C::BottomLeft, &one - u),
                (C::BottomRight, u - v),
                (C::TopRight, v.clone()),
            ]),
            Ordering::Less => Stencil2D::Triangle([
                (C::BottomLeft, &one - v),
                (C::TopLeft, v - u),
                (C::TopRight, u.clone()),
            ]),
        },
        SimplicialDiagonal::Anti => {
            let uv = u + v;
            match uv.cmp(&one) {
                Ordering::Equal => {
                    Stencil2D::Edge([(C::BottomRight, u.clone()), (C::TopLeft, v.clone())])
                }
                Ordering::Less => Stencil2D::Triangle([
                    (C::BottomLeft, &one - &uv),
                    (C::BottomRight, u.clone()),
                    (C::TopLeft, v.clone()),
                ]),
                Ordering::Greater => Stencil2D::Triangle([
                    (C::BottomRight, &one - v),
                    (C::TopLeft, &one - u),
                    (C::TopRight, &uv - &one),
                ]),
            }
        }
    }
}

/// Строит шаблон весов для билинейной 2D-интерполяции по всем 4 вершинам (`QF_NRA`).
#[must_use]
pub fn bilinear_stencil(u: &ExactRational, v: &ExactRational) -> Stencil2D {
    use GridCorner as C;
    let one = ExactRational::one();
    let (mu, mv) = (&one - u, &one - v);
    Stencil2D::Quad([
        (C::BottomLeft, &mu * &mv),
        (C::BottomRight, u * &mv),
        (C::TopLeft, &mu * v),
        (C::TopRight, u * v),
    ])
}

/// Вычисляет взвешенную сумму по `Stencil2D` в `K_3 + Err` (`Err` доминирует над `Missing`).
#[must_use]
pub fn eval_stencil_2d<F>(stencil: &Stencil2D, mut fetch_z: F) -> V<ExactRational>
where
    F: FnMut(GridCorner) -> V<ExactRational>,
{
    let (mut acc, mut has_missing) = (ExactRational::zero(), false);
    for (corner, weight) in stencil.as_slice() {
        match fetch_z(*corner) {
            V::Err(e) => return V::Err(e),
            V::Missing => has_missing = true,
            V::Ok(z) if !has_missing => acc = &acc + &(weight * &z),
            V::Ok(_) => {}
        }
    }
    if has_missing { V::Missing } else { V::Ok(acc) }
}

/// Собирает 1D-срез с проверкой дублей (`TableOverlap`) и вычисляет точку `x`.
#[must_use]
pub fn eval_1d_slice<T: Copy, F: FnMut(T) -> V<ExactRational>>(
    table_id: &str,
    x: &ExactRational,
    entries: impl IntoIterator<Item = Result<(ExactRational, T), E>>,
    eval_num: F,
) -> V<GridHit<T>> {
    let mut nodes = BTreeMap::new();
    for item in entries {
        let (coord, val) = match item {
            Ok(p) => p,
            Err(e) => return V::Err(e),
        };
        if nodes.insert(coord, val).is_some() {
            return V::Err(E::TableOverlap(table_id.to_owned()));
        }
    }
    if let Some(&exact) = nodes.get(x) {
        return V::Ok(GridHit::Exact(exact));
    }
    let lo = nodes.range(..x).next_back();
    let hi = nodes.range((Bound::Excluded(x), Bound::Unbounded)).next();
    let (Some((x0, &v0)), Some((x1, &v1))) = (lo, hi) else {
        return V::Err(E::TableGap(table_id.to_owned()));
    };
    eval_1d_pair(x, x0, x1, (Some(v0), Some(v1)), table_id, eval_num).map(GridHit::Interpolated)
}

/// Собирает 2D-сетку с проверкой дублей (`TableOverlap`) и вычисляет точку `(x, y)`.
#[must_use]
pub fn eval_2d_slice<T: Copy, F: FnMut(T) -> V<ExactRational>>(
    table_id: &str,
    target_xy: (&ExactRational, &ExactRational),
    mode: Grid2DMode,
    entries: impl IntoIterator<Item = Result<((ExactRational, ExactRational), T), E>>,
    mut eval_num: F,
) -> V<GridHit<T>> {
    use AxisBracket as B;
    use GridCorner as C;
    let (mut xs, mut ys, mut cells) = (BTreeSet::new(), BTreeSet::new(), BTreeMap::new());
    for item in entries {
        let ((cx, cy), val) = match item {
            Ok(p) => p,
            Err(e) => return V::Err(e),
        };
        xs.insert(cx.clone());
        ys.insert(cy.clone());
        if cells.insert((cx, cy), val).is_some() {
            return V::Err(E::TableOverlap(table_id.to_owned()));
        }
    }
    let (x, y) = target_xy;
    let gap = || V::Err(E::TableGap(table_id.to_owned()));
    let at = |cx: &ExactRational, cy: &ExactRational| cells.get(&(cx.clone(), cy.clone())).copied();
    match (bracket_set(&xs, x), bracket_set(&ys, y)) {
        (B::Gap, _) | (_, B::Gap) => gap(),
        (B::Exact(xk), B::Exact(ym)) => at(&xk, &ym).map_or_else(gap, |v| V::Ok(GridHit::Exact(v))),
        (B::Between(x0, x1), B::Exact(ym)) => eval_1d_pair(
            x,
            &x0,
            &x1,
            (at(&x0, &ym), at(&x1, &ym)),
            table_id,
            eval_num,
        )
        .map(GridHit::Interpolated),
        (B::Exact(xk), B::Between(y0, y1)) => eval_1d_pair(
            y,
            &y0,
            &y1,
            (at(&xk, &y0), at(&xk, &y1)),
            table_id,
            eval_num,
        )
        .map(GridHit::Interpolated),
        (B::Between(x0, x1), B::Between(y0, y1)) => {
            let (u, v) = match (unit_param(x, &x0, &x1), unit_param(y, &y0, &y1)) {
                (Ok(u), Ok(v)) => (u, v),
                (Err(e), _) | (_, Err(e)) => return V::Err(e),
            };
            let stencil = match mode {
                Grid2DMode::Simplicial(diag) => simplicial_stencil(&u, &v, diag),
                Grid2DMode::Bilinear => bilinear_stencil(&u, &v),
            };
            eval_stencil_2d(&stencil, |c| {
                let (kx, ky) = match c {
                    C::BottomLeft => (&x0, &y0),
                    C::BottomRight => (&x1, &y0),
                    C::TopLeft => (&x0, &y1),
                    C::TopRight => (&x1, &y1),
                };
                at(kx, ky).map_or_else(|| V::Err(E::TableGap(table_id.to_owned())), &mut eval_num)
            })
            .map(GridHit::Interpolated)
        }
    }
}

/// Ищет точный узел или ближайшую скобку `lo < target < hi` в `BTreeSet` за $O(\log N)$.
fn bracket_set(coords: &BTreeSet<ExactRational>, target: &ExactRational) -> AxisBracket {
    if coords.contains(target) {
        return AxisBracket::Exact(target.clone());
    }
    let lo = coords.range(..target).next_back();
    let hi = coords
        .range((Bound::Excluded(target), Bound::Unbounded))
        .next();
    match (lo, hi) {
        (Some(a), Some(b)) => AxisBracket::Between(a.clone(), b.clone()),
        _ => AxisBracket::Gap,
    }
}

/// Вычисляет 1D-интерполяцию по паре соседних узлов в алгебре `K_3 + Err`.
fn eval_1d_pair<T, F: FnMut(T) -> V<ExactRational>>(
    coord: &ExactRational,
    c0: &ExactRational,
    c1: &ExactRational,
    pair: (Option<T>, Option<T>),
    table_id: &str,
    mut eval_num: F,
) -> V<ExactRational> {
    let (Some(left_v), Some(right_v)) = pair else {
        return V::Err(E::TableGap(table_id.to_owned()));
    };
    match (eval_num(left_v), eval_num(right_v)) {
        (V::Err(e), _) | (_, V::Err(e)) => V::Err(e),
        (V::Missing, _) | (_, V::Missing) => V::Missing,
        (V::Ok(a), V::Ok(b)) => interpolate_1d(coord, c0, c1, &a, &b).map_or_else(V::Err, V::Ok),
    }
}

/// Переводит числовой `RuntimeValue` в `ExactRational` в единице оси `axis.unit`.
pub(crate) fn axis_arg_to_rational(arg: &Rv, axis: &TableAxis) -> Result<ExactRational, E> {
    if let Some(target) = axis.unit {
        return arg.convert_to_unit(target);
    }
    match arg {
        Rv::Rational(v) => Ok(v.clone()),
        Rv::Int(n) => Ok(ExactRational::from_i64(*n)),
        Rv::Quantity {
            value,
            quantity,
            unit,
        } if is_dimless_or_count(*quantity) => Ok(unit.to_canonical_affine().to_canonical(value)),
        other => Err(type_err("table_domain_rational", format!("{other:?}"))),
    }
}

/// Извлекает целое `i64` для `IntRange`; `Ok(None)` означает целое вне диапазона `i64`.
pub(crate) fn axis_arg_to_int(arg: &Rv, axis: &TableAxis) -> Result<Option<i64>, E> {
    let rat = match arg {
        Rv::Int(n) => return Ok(Some(*n)),
        Rv::Rational(r) => r.clone(),
        Rv::Quantity {
            value,
            quantity: PhysicalQuantity::Dimensionless | PhysicalQuantity::Count,
            unit,
        } => match axis.unit {
            Some(target) => arg.convert_to_unit(target)?,
            None => unit.to_canonical_affine().to_canonical(value),
        },
        other => return Err(type_err("table_domain_int", format!("{other:?}"))),
    };
    if !rat.is_integer() {
        return Err(type_err("table_domain_int", format!("нецелое: {rat:?}")));
    }
    Ok(to_i64_if_fits(&rat))
}

/// Извлекает координату узла сетки `ExactRational` из `entry.keys[idx]`.
pub(crate) fn entry_axis_coord(
    entry: &TableEntry,
    idx: usize,
    axis: &TableAxis,
) -> Result<ExactRational, E> {
    let Some(AxisKey::Exact(lit)) = entry.keys.get(idx) else {
        return Err(type_err(
            "interp_axis_key",
            format!("не ключ узла на {}", axis.name),
        ));
    };
    key_lit_to_rational(lit, axis)
}

/// Извлекает числовое значение литерала ключа в единице `axis.unit`.
pub(crate) fn key_lit_to_rational(lit: &Lit, axis: &TableAxis) -> Result<ExactRational, E> {
    match lit {
        Lit::Rational(v) => Ok(v.clone()),
        Lit::Int(n) => Ok(ExactRational::from_i64(*n)),
        Lit::Quantity {
            value,
            quantity,
            unit,
        } => match axis.unit {
            Some(target) => Ok(convert_exact(value, *unit, target)?),
            None if is_dimless_or_count(*quantity) => {
                Ok(unit.to_canonical_affine().to_canonical(value))
            }
            None => Err(type_err(
                "axis_key_rational",
                format!("{quantity:?} без единицы оси"),
            )),
        },
        other => Err(type_err("axis_key_rational", format!("{other:?}"))),
    }
}

/// Применяет `Scale`/`Add`/`Clamp` к одному `ExactRational`.
pub(crate) fn apply_rational_modifier(
    id: &str,
    v: &ExactRational,
    op: &Op,
) -> Result<ExactRational, E> {
    match op {
        Op::Scale(k) => Ok(v * k),
        Op::Add(d) => Ok(v + d),
        Op::Clamp { min, max } => {
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                return Err(E::EmptyClampedRange(id.to_owned()));
            }
            let out = min
                .as_ref()
                .map_or_else(|| v.clone(), |lo| v.clone().max(lo.clone()));
            Ok(max
                .as_ref()
                .map_or_else(|| out.clone(), |hi| out.clone().min(hi.clone())))
        }
        Op::OverrideCell(_) => Ok(v.clone()),
    }
}

/// Применяет `Scale`/`Add`/`Clamp` к границам диапазона `[min_w, max_w]`.
pub(crate) fn apply_range_modifier(
    id: &str,
    min_w: ExactRational,
    max_w: ExactRational,
    op: &Op,
) -> Result<(ExactRational, ExactRational), E> {
    match op {
        Op::Scale(k) => {
            let (a, b) = (&min_w * k, &max_w * k);
            Ok(if a <= b { (a, b) } else { (b, a) })
        }
        Op::Add(d) => Ok((&min_w + d, &max_w + d)),
        Op::Clamp { min, max } => {
            let lo = if let Some(c) = min {
                min_w.max(c.clone())
            } else {
                min_w
            };
            let hi = if let Some(c) = max {
                max_w.min(c.clone())
            } else {
                max_w
            };
            if lo > hi {
                return Err(E::EmptyClampedRange(id.to_owned()));
            }
            Ok((lo, hi))
        }
        Op::OverrideCell(_) => Ok((min_w, max_w)),
    }
}

/// Сужает целое `ExactRational` в `i64`, если `den == 1` и значение помещается в `i64`.
pub(crate) fn to_i64_if_fits(r: &ExactRational) -> Option<i64> {
    let (num, 1) = r.as_small_parts()? else {
        return None;
    };
    i64::try_from(num).ok()
}

/// Проверяет попадание `val` в рациональный интервал с учётом строгости границ.
pub(crate) fn in_rational_range(
    val: &ExactRational,
    min: &ExactRational,
    max: &ExactRational,
    inc_min: bool,
    inc_max: bool,
) -> bool {
    (if inc_min { val >= min } else { val > min }) && (if inc_max { val <= max } else { val < max })
}

/// Проверяет, является ли размерность безразмерной, уклоном или счётным количеством.
pub(crate) const fn is_dimless_or_count(q: PhysicalQuantity) -> bool {
    matches!(
        q,
        PhysicalQuantity::Dimensionless | PhysicalQuantity::Slope | PhysicalQuantity::Count
    )
}

/// Формирует `EvalError::TypeMismatch`.
pub(crate) const fn type_err(op: &'static str, details: String) -> E {
    E::TypeMismatch { op, details }
}
