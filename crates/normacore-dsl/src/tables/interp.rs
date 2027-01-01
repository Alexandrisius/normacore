//! Точная рациональная 1D/2D интерполяция (`O(M)` 1-проход + `SipHash`) `SmartTables v3`
//! (0 `f64`, формулы тождественны `Z3` `QF_LRA`/`QF_NRA`, инварианты I8 и I9).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use normacore_core::ExactRational;

use crate::eval::value::{EvalError as E, EvalVal as V};
use crate::ir::SimplicialDiagonal;
use crate::tables::axis_ops::check_rational_bits;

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

/// Однопроходный трекер скобки `(exact | lo < target < hi | gap)` без `BTreeSet` и `O(M log M)`.
#[derive(Default)]
struct BracketTracker {
    exact: bool,
    lo: Option<ExactRational>,
    hi: Option<ExactRational>,
}

impl BracketTracker {
    /// Обновляет скобку по координате `c` относительно `target` (клон только при улучшении рекорда).
    fn observe(&mut self, c: &ExactRational, target: &ExactRational) {
        match c.cmp(target) {
            Ordering::Equal => self.exact = true,
            Ordering::Less => {
                if self.lo.as_ref().is_none_or(|best| c > best) {
                    self.lo = Some(c.clone());
                }
            }
            Ordering::Greater => {
                if self.hi.as_ref().is_none_or(|best| c < best) {
                    self.hi = Some(c.clone());
                }
            }
        }
    }

    /// Преобразует накопленное состояние в `AxisBracket`.
    fn finish(self, target: &ExactRational) -> AxisBracket {
        if self.exact {
            AxisBracket::Exact(target.clone())
        } else if let (Some(a), Some(b)) = (self.lo, self.hi) {
            AxisBracket::Between(a, b)
        } else {
            AxisBracket::Gap
        }
    }
}

/// Результат однопроходного поиска координаты `target` (узел, скобка или дыра).
enum AxisBracket {
    Exact(ExactRational),
    Between(ExactRational, ExactRational),
    Gap,
}

/// Вычисляет безразмерный параметр `t = (coord - lo) / (hi - lo)` с контролем битности и нуля.
pub fn unit_param(
    coord: &ExactRational,
    lo: &ExactRational,
    hi: &ExactRational,
) -> Result<ExactRational, E> {
    check_rational_bits(coord)?;
    check_rational_bits(lo)?;
    check_rational_bits(hi)?;
    let span = hi - lo;
    if span.is_zero() {
        return Err(E::DivisionByZero);
    }
    let t = (coord - lo).checked_div(&span)?;
    check_rational_bits(&t)?;
    Ok(t)
}

/// Точная линейная 1D-интерполяция `z0 + (x - x0) / (x1 - x0) * (z1 - z0)` в $\mathbb{Q}$.
pub fn interpolate_1d(
    x: &ExactRational,
    x0: &ExactRational,
    x1: &ExactRational,
    z0: &ExactRational,
    z1: &ExactRational,
) -> Result<ExactRational, E> {
    check_rational_bits(z0)?;
    check_rational_bits(z1)?;
    let t = unit_param(x, x0, x1)?;
    let out = z0 + &(&t * &(z1 - z0));
    check_rational_bits(&out)?;
    Ok(out)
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

/// Вычисляет взвешенную сумму по `Stencil2D` в `K_3 + Err` с контролем битности `BigRational`.
#[must_use]
pub fn eval_stencil_2d<F>(stencil: &Stencil2D, mut fetch_z: F) -> V<ExactRational>
where
    F: FnMut(GridCorner) -> V<ExactRational>,
{
    let (mut acc, mut has_missing) = (ExactRational::zero(), false);
    for (corner, weight) in stencil.as_slice() {
        if let Err(e) = check_rational_bits(weight) {
            return V::Err(e);
        }
        match fetch_z(*corner) {
            V::Err(e) => return V::Err(e),
            V::Missing => has_missing = true,
            V::Ok(z) => {
                if let Err(e) = check_rational_bits(&z) {
                    return V::Err(e);
                }
                if !has_missing {
                    let term = weight * &z;
                    if let Err(e) = check_rational_bits(&term) {
                        return V::Err(e);
                    }
                    acc = &acc + &term;
                    if let Err(e) = check_rational_bits(&acc) {
                        return V::Err(e);
                    }
                }
            }
        }
    }
    if has_missing { V::Missing } else { V::Ok(acc) }
}

/// Однопроходно проверяет дубли (`TableOverlap`) и вычисляет 1D-точку `x` за $O(M)$.
#[must_use]
pub fn eval_1d_slice<T: Copy, F: FnMut(T) -> V<ExactRational>>(
    table_id: &str,
    x: &ExactRational,
    entries: impl IntoIterator<Item = Result<(ExactRational, T), E>>,
    eval_num: F,
) -> V<GridHit<T>> {
    let mut seen: HashSet<ExactRational> = HashSet::new();
    let mut exact: Option<T> = None;
    let mut lo: Option<(ExactRational, T)> = None;
    let mut hi: Option<(ExactRational, T)> = None;
    for item in entries {
        let (coord, val) = match item {
            Ok(p) => p,
            Err(e) => return V::Err(e),
        };
        match coord.cmp(x) {
            Ordering::Equal => exact = Some(val),
            Ordering::Less if lo.as_ref().is_none_or(|(b, _)| coord > *b) => {
                lo = Some((coord.clone(), val));
            }
            Ordering::Greater if hi.as_ref().is_none_or(|(b, _)| coord < *b) => {
                hi = Some((coord.clone(), val));
            }
            Ordering::Less | Ordering::Greater => {}
        }
        if !seen.insert(coord) {
            return V::Err(E::TableOverlap(table_id.to_owned()));
        }
    }
    // Освобождаем `seen` ДО рекурсивного `eval_num` (`Cell::Formula`), предотвращая Memory Amplification.
    drop(seen);
    if let Some(hit) = exact {
        return V::Ok(GridHit::Exact(hit));
    }
    let (Some((x0, v0)), Some((x1, v1))) = (lo, hi) else {
        return V::Err(E::TableGap(table_id.to_owned()));
    };
    eval_1d_pair(x, &x0, &x1, (Some(v0), Some(v1)), table_id, eval_num).map(GridHit::Interpolated)
}

/// Однопроходно строит `SipHash`-сетку с проверкой дублей и вычисляет 2D-точку `(x, y)` за $O(M)$.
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
    let (x, y) = target_xy;
    let (mut bx, mut by) = (BracketTracker::default(), BracketTracker::default());
    let mut cells: HashMap<(ExactRational, ExactRational), T> = HashMap::new();
    for item in entries {
        let ((cx, cy), val) = match item {
            Ok(p) => p,
            Err(e) => return V::Err(e),
        };
        bx.observe(&cx, x);
        by.observe(&cy, y);
        if cells.insert((cx, cy), val).is_some() {
            return V::Err(E::TableOverlap(table_id.to_owned()));
        }
    }
    let gap = || V::Err(E::TableGap(table_id.to_owned()));
    match (bx.finish(x), by.finish(y)) {
        (B::Gap, _) | (_, B::Gap) => gap(),
        (B::Exact(xk), B::Exact(yk)) => cells
            .get(&(xk, yk))
            .copied()
            .map_or_else(gap, |c| V::Ok(GridHit::Exact(c))),
        (B::Between(x0, x1), B::Exact(yk)) => {
            let pair = (
                cells.get(&(x0.clone(), yk.clone())).copied(),
                cells.get(&(x1.clone(), yk)).copied(),
            );
            drop(cells);
            eval_1d_pair(x, &x0, &x1, pair, table_id, eval_num).map(GridHit::Interpolated)
        }
        (B::Exact(xk), B::Between(y0, y1)) => {
            let pair = (
                cells.get(&(xk.clone(), y0.clone())).copied(),
                cells.get(&(xk, y1.clone())).copied(),
            );
            drop(cells);
            eval_1d_pair(y, &y0, &y1, pair, table_id, eval_num).map(GridHit::Interpolated)
        }
        (B::Between(x0, x1), B::Between(y0, y1)) => {
            let corners = [
                cells.get(&(x0.clone(), y0.clone())).copied(),
                cells.get(&(x1.clone(), y0.clone())).copied(),
                cells.get(&(x0.clone(), y1.clone())).copied(),
                cells.get(&(x1.clone(), y1.clone())).copied(),
            ];
            // Освобождаем всю сетку `cells` ДО рекурсивного `eval_num` (`Cell::Formula`).
            drop(cells);
            let (u, v) = match (unit_param(x, &x0, &x1), unit_param(y, &y0, &y1)) {
                (Ok(u), Ok(v)) => (u, v),
                (Err(e), _) | (_, Err(e)) => return V::Err(e),
            };
            let stencil = match mode {
                Grid2DMode::Simplicial(diag) => simplicial_stencil(&u, &v, diag),
                Grid2DMode::Bilinear => bilinear_stencil(&u, &v),
            };
            eval_stencil_2d(&stencil, |c| {
                let slot = match c {
                    C::BottomLeft => corners[0],
                    C::BottomRight => corners[1],
                    C::TopLeft => corners[2],
                    C::TopRight => corners[3],
                };
                slot.map_or_else(|| V::Err(E::TableGap(table_id.to_owned())), &mut eval_num)
            })
            .map(GridHit::Interpolated)
        }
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
    let (Some(n0), Some(n1)) = pair else {
        return V::Err(E::TableGap(table_id.to_owned()));
    };
    match (eval_num(n0), eval_num(n1)) {
        (V::Err(e), _) | (_, V::Err(e)) => V::Err(e),
        (V::Missing, _) | (_, V::Missing) => V::Missing,
        (V::Ok(z0), V::Ok(z1)) => {
            interpolate_1d(coord, c0, c1, &z0, &z1).map_or_else(V::Err, V::Ok)
        }
    }
}
