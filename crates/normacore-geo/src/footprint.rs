//! Общий модуль `2D`-проекций и полигональных операций на `i_overlay 9` (`i64`-движок, `f64`).
//!
//! Используется в Ядре 1 (`HorizontalBetweenFootprints`) и в Ядре 3 (невыпуклые `2.5D`-призмы
//! Г-/П-образных помещений, валидация наложений `IfcSpace` и «мокрое над жилым»).

use glam::DVec3;
use glamx::DPose3;
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::overlay::FloatOverlay;
use serde::{Deserialize, Serialize};

use crate::types::{Aabb3, GeoError, MAX_FOOTPRINT_VERTICES};

/// Замкнутый `2D`-контур проекции (внешний контур CCW + опциональные вырезы-дыры CW, метры `f64`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Footprint2D {
    /// Внешний контур полигона (CCW, не менее 3 вершин).
    pub outer: Vec<[f64; 2]>,
    /// Внутренние отверстия/атриумы (CW).
    pub holes: Vec<Vec<[f64; 2]>>,
}

impl Footprint2D {
    /// Валидирует конечность координат, непустоту внешнего контура и лимит `MAX_FOOTPRINT_VERTICES`.
    pub fn try_new(outer: Vec<[f64; 2]>, holes: Vec<Vec<[f64; 2]>>) -> Result<Self, GeoError> {
        if outer.len() < 3 {
            return Err(GeoError::InvalidGeometry(
                "Footprint2D требует минимум 3 вершины внешнего контура",
            ));
        }
        let mut total = outer.len();
        for h in &holes {
            if h.len() < 3 {
                return Err(GeoError::InvalidGeometry(
                    "дыра в Footprint2D требует минимум 3 вершины",
                ));
            }
            total = total.saturating_add(h.len());
        }
        if total > MAX_FOOTPRINT_VERTICES {
            return Err(GeoError::BudgetExceeded(
                "превышен лимит вершин Footprint2D",
            ));
        }
        let all_finite = outer
            .iter()
            .chain(holes.iter().flatten())
            .all(|p| p[0].is_finite() && p[1].is_finite());
        if !all_finite {
            return Err(GeoError::InvalidGeometry(
                "неконечные координаты в Footprint2D",
            ));
        }
        Ok(Self { outer, holes })
    }

    /// Строит прямоугольный `Footprint2D` по горизонтальной проекции XY `Aabb3`.
    #[must_use]
    pub fn from_aabb(aabb: &Aabb3) -> Self {
        let (lo, hi) = (aabb.min(), aabb.max());
        Self {
            outer: vec![[lo.x, lo.y], [hi.x, lo.y], [hi.x, hi.y], [lo.x, hi.y]],
            holes: Vec::new(),
        }
    }

    /// Преобразует полигон в список контуров `Vec<Vec<[f64; 2]>>` для `i_overlay`.
    #[must_use]
    pub fn as_contours(&self) -> Vec<Vec<[f64; 2]>> {
        let mut res = Vec::with_capacity(1 + self.holes.len());
        res.push(self.outer.clone());
        res.extend(self.holes.iter().cloned());
        res
    }

    /// Вычисляет суммарную площадь полигона за вычетом отверстий (м², `>= 0`).
    #[must_use]
    pub fn area(&self) -> f64 {
        let outer_a = contour_signed_area(&self.outer).abs();
        let holes_a: f64 = self
            .holes
            .iter()
            .map(|h| contour_signed_area(h).abs())
            .sum();
        (outer_a - holes_a).max(0.0)
    }

    /// Проверяет принадлежность `2D`-точки `pt` полигону (чёт-нечёт по лучу, с учётом дыр).
    #[must_use]
    pub fn contains_point_2d(&self, pt: [f64; 2]) -> bool {
        if !point_in_ring(pt, &self.outer) {
            return false;
        }
        !self.holes.iter().any(|h| point_in_ring(pt, h))
    }

    /// Возвращает ограничивающий `2D`-прямоугольник `(min_xy, max_xy)`.
    #[must_use]
    pub fn bounds_2d(&self) -> ([f64; 2], [f64; 2]) {
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for &[x, y] in &self.outer {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        ([min_x, min_y], [max_x, max_y])
    }
}

/// Строит точную **невыпуклую** `2D`-проекцию XY треугольного меша через объединение
/// невертикальных треугольников (`|n.z| > 1e-6`) в `i_overlay 9` (`i64`-движок).
pub fn project_trimesh_footprint(
    vertices: &[DVec3],
    indices: &[[u32; 3]],
    pose: &DPose3,
) -> Result<Vec<Footprint2D>, GeoError> {
    if !pose.is_finite() {
        return Err(GeoError::InvalidGeometry("неконечная поза DPose3"));
    }
    let mut tris_2d: Vec<Vec<[f64; 2]>> = Vec::new();
    for tri in indices {
        let Some(&v0) = vertices.get(tri[0] as usize) else {
            return Err(GeoError::InvalidGeometry("выход индекса вершины"));
        };
        let Some(&v1) = vertices.get(tri[1] as usize) else {
            return Err(GeoError::InvalidGeometry("выход индекса вершины"));
        };
        let Some(&v2) = vertices.get(tri[2] as usize) else {
            return Err(GeoError::InvalidGeometry("выход индекса вершины"));
        };
        let (p0, p1, p2) = (
            pose.transform_point(v0),
            pose.transform_point(v1),
            pose.transform_point(v2),
        );
        let n = (p1 - p0).cross(p2 - p0);
        // Отбрасываем строго вертикальные стены (их 2D-проекция имеет нулевую площадь).
        if n.z.abs() <= 1e-9 {
            continue;
        }
        let mut ring = vec![[p0.x, p0.y], [p1.x, p1.y], [p2.x, p2.y]];
        if contour_signed_area(&ring) < 0.0 {
            ring.reverse();
        }
        tris_2d.push(ring);
    }
    if tris_2d.is_empty() {
        return Ok(Vec::new());
    }
    let empty: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&tris_2d, &empty);
    let shapes = overlay.overlay(OverlayRule::Subject, FillRule::NonZero);
    shapes_to_footprints(shapes)
}

/// Вычисляет точную площадь пересечения двух наборов `Footprint2D` через `i_overlay 9` (`i64`).
pub fn overlay_intersection_area(
    subj: &[Footprint2D],
    clip: &[Footprint2D],
) -> Result<f64, GeoError> {
    if subj.is_empty() || clip.is_empty() {
        return Ok(0.0);
    }
    let s_shapes: Vec<Vec<Vec<[f64; 2]>>> = subj.iter().map(Footprint2D::as_contours).collect();
    let c_shapes: Vec<Vec<Vec<[f64; 2]>>> = clip.iter().map(Footprint2D::as_contours).collect();
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&s_shapes, &c_shapes);
    let inter = overlay.overlay(OverlayRule::Intersect, FillRule::EvenOdd);
    let fps = shapes_to_footprints(inter)?;
    Ok(fps.iter().map(Footprint2D::area).sum())
}

/// Вычисляет минимальное горизонтальное расстояние в плоскости XY между двумя `Footprint2D`.
///
/// Возвращает `0.0`, если полигоны пересекаются, касаются или один лежит внутри другого.
pub fn horizontal_footprint_distance(a: &Footprint2D, b: &Footprint2D) -> Result<f64, GeoError> {
    if overlay_intersection_area(std::slice::from_ref(a), std::slice::from_ref(b))? > 0.0 {
        return Ok(0.0);
    }
    if a.outer.iter().any(|&p| b.contains_point_2d(p))
        || b.outer.iter().any(|&p| a.contains_point_2d(p))
    {
        return Ok(0.0);
    }
    let mut best_sq = f64::INFINITY;
    let contours_a = a.as_contours();
    let contours_b = b.as_contours();
    for ca in &contours_a {
        for cb in &contours_b {
            for i in 0..ca.len() {
                let (a0, a1) = (ca[i], ca[(i + 1) % ca.len()]);
                for j in 0..cb.len() {
                    let (b0, b1) = (cb[j], cb[(j + 1) % cb.len()]);
                    if segments_intersect_2d(a0, a1, b0, b1) {
                        return Ok(0.0);
                    }
                    let d2 = segment_to_segment_dist_sq(a0, a1, b0, b1);
                    if d2 < best_sq {
                        best_sq = d2;
                    }
                }
            }
        }
    }
    if !best_sq.is_finite() {
        return Err(GeoError::InvalidGeometry(
            "не удалось вычислить 2D-расстояние между контурами",
        ));
    }
    Ok(best_sq.sqrt())
}

/// Преобразует результат `i_overlay` (`Shapes<[f64; 2]>`) в валидированный `Vec<Footprint2D>`.
fn shapes_to_footprints(shapes: Vec<Vec<Vec<[f64; 2]>>>) -> Result<Vec<Footprint2D>, GeoError> {
    let mut out = Vec::with_capacity(shapes.len());
    for mut shape in shapes {
        if shape.is_empty() {
            continue;
        }
        let outer = shape.remove(0);
        if outer.len() < 3 {
            continue;
        }
        let holes: Vec<Vec<[f64; 2]>> = shape.into_iter().filter(|h| h.len() >= 3).collect();
        out.push(Footprint2D::try_new(outer, holes)?);
    }
    Ok(out)
}

/// Вычисляет знаковую площадь замкнутого `2D`-контура по формуле Гаусса (CCW > 0).
#[must_use]
pub fn contour_signed_area(ring: &[[f64; 2]]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..ring.len() {
        let p = ring[i];
        let q = ring[(i + 1) % ring.len()];
        sum += p[0] * q[1] - q[0] * p[1];
    }
    sum * 0.5
}

/// Проверяет попадание `2D`-точки внутрь простого кольца методом пересечения луча.
fn point_in_ring(pt: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if (a[1] > pt[1]) != (b[1] > pt[1]) {
            let x_cross = a[0] + (pt[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if pt[0] < x_cross {
                inside = !inside;
            }
        }
    }
    inside
}

/// Ориентированная площадь (2D cross product) для проверки пересечения отрезков.
fn cross_2d(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Проверяет, лежит ли точка `p` на замкнутом отрезке `[a, b]` (при коллинеарности).
fn on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    p[0] >= a[0].min(b[0]) - 1e-12
        && p[0] <= a[0].max(b[0]) + 1e-12
        && p[1] >= a[1].min(b[1]) - 1e-12
        && p[1] <= a[1].max(b[1]) + 1e-12
}

/// Проверяет замкнутое пересечение двух отрезков `[a0, a1]` и `[b0, b1]` в плоскости XY.
fn segments_intersect_2d(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> bool {
    let d1 = cross_2d(a0, a1, b0);
    let d2 = cross_2d(a0, a1, b1);
    let d3 = cross_2d(b0, b1, a0);
    let d4 = cross_2d(b0, b1, a1);
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    (d1.abs() <= 1e-12 && on_segment_2d(b0, a0, a1))
        || (d2.abs() <= 1e-12 && on_segment_2d(b1, a0, a1))
        || (d3.abs() <= 1e-12 && on_segment_2d(a0, b0, b1))
        || (d4.abs() <= 1e-12 && on_segment_2d(a1, b0, b1))
}

/// Вычисляет квадрат расстояния от точки `p` до отрезка `[a, b]` в плоскости XY.
fn point_to_segment_dist_sq(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (vx, vy) = (b[0] - a[0], b[1] - a[1]);
    let len_sq = vx * vx + vy * vy;
    if len_sq <= 1e-24 {
        let (dx, dy) = (p[0] - a[0], p[1] - a[1]);
        return dx * dx + dy * dy;
    }
    let t = (((p[0] - a[0]) * vx + (p[1] - a[1]) * vy) / len_sq).clamp(0.0, 1.0);
    let (qx, qy) = (a[0] + t * vx, a[1] + t * vy);
    let (dx, dy) = (p[0] - qx, p[1] - qy);
    dx * dx + dy * dy
}

/// Вычисляет квадрат минимального расстояния между двумя непересекающимися отрезками в XY.
fn segment_to_segment_dist_sq(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> f64 {
    point_to_segment_dist_sq(a0, b0, b1)
        .min(point_to_segment_dist_sq(a1, b0, b1))
        .min(point_to_segment_dist_sq(b0, a0, a1))
        .min(point_to_segment_dist_sq(b1, a0, a1))
}
