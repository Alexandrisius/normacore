//! Модуль `2D`-проекций и полигональных операций на `i_overlay 9` (`i64`-движок, `f64`):
//! Ядро 1 (`HorizontalBetweenFootprints`) и Ядро 3 (невыпуклые `2.5D`-призмы `IfcSpace`).

use glam::DVec3;
use glamx::DPose3;
use i_overlay::core::{fill_rule::FillRule, overlay_rule::OverlayRule};
use i_overlay::float::overlay::FloatOverlay;
use serde::{Deserialize, Serialize};

use crate::types::{
    Aabb3, GeoError, MAX_FOOTPRINT_COORD_M, MAX_FOOTPRINT_VERTICES, is_valid_pose, validated_serde,
};

/// Проверяет конечность `2D`-координаты и защиту от переполнения адаптера `i_overlay` (`2^500`).
fn is_safe_coord_2d(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_FOOTPRINT_COORD_M
}

/// Замкнутый `2D`-контур проекции (внешний контур `CCW` + опциональные вырезы-дыры `CW`, метры `f64`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Footprint2D {
    /// Внешний контур полигона (`CCW`, не менее 3 вершин).
    outer: Vec<[f64; 2]>,
    /// Внутренние отверстия/атриумы (`CW`).
    holes: Vec<Vec<[f64; 2]>>,
}
validated_serde!(map Footprint2D, |f: Self| Self::try_new(f.outer, f.holes));

impl Footprint2D {
    /// Валидирует координаты, контуры (`>= 3`), `MAX_FOOTPRINT_VERTICES` и нормализует `CCW`/`CW`.
    pub fn try_new(
        mut outer: Vec<[f64; 2]>,
        mut holes: Vec<Vec<[f64; 2]>>,
    ) -> Result<Self, GeoError> {
        if outer.len() < 3 || holes.iter().any(|h| h.len() < 3) {
            return Err(GeoError::InvalidGeometry(
                "контур Footprint2D требует >= 3 вершин",
            ));
        }
        let total = holes
            .iter()
            .fold(outer.len(), |acc, h| acc.saturating_add(h.len()));
        if total > MAX_FOOTPRINT_VERTICES {
            return Err(GeoError::BudgetExceeded(
                "превышен лимит вершин Footprint2D",
            ));
        }
        if outer
            .iter()
            .chain(holes.iter().flatten())
            .any(|p| !is_safe_coord_2d(p[0]) || !is_safe_coord_2d(p[1]))
        {
            return Err(GeoError::InvalidGeometry(
                "координаты Footprint2D неконечны или превышают MAX_FOOTPRINT_COORD_M",
            ));
        }
        // Гарантируем каноническую ориентацию: внешний контур `CCW`, дыры `CW`.
        if contour_signed_area(&outer) < 0.0 {
            outer.reverse();
        }
        for hole in &mut holes {
            if contour_signed_area(hole) > 0.0 {
                hole.reverse();
            }
        }
        Ok(Self { outer, holes })
    }
    /// Возвращает внешний контур полигона (`CCW`, не менее 3 вершин).
    #[must_use]
    pub fn outer(&self) -> &[[f64; 2]] {
        &self.outer
    }
    /// Возвращает срез внутренних отверстий/атриумов (`CW`).
    #[must_use]
    pub fn holes(&self) -> &[Vec<[f64; 2]>] {
        &self.holes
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
        let holes_a: f64 = self
            .holes
            .iter()
            .map(|h| contour_signed_area(h).abs())
            .sum();
        (contour_signed_area(&self.outer).abs() - holes_a).max(0.0)
    }
    /// Проверяет принадлежность `2D`-точки `pt` полигону (чёт-нечёт по лучу, с учётом дыр).
    #[must_use]
    pub fn contains_point_2d(&self, pt: [f64; 2]) -> bool {
        point_in_ring(pt, &self.outer) && !self.holes.iter().any(|h| point_in_ring(pt, h))
    }
    /// Возвращает ограничивающий `2D`-прямоугольник `(min_xy, max_xy)`.
    #[must_use]
    pub fn bounds_2d(&self) -> ([f64; 2], [f64; 2]) {
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for &[x, y] in &self.outer {
            (lo, hi) = ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)]);
        }
        (lo, hi)
    }
}

/// Строит точную **невыпуклую** `2D`-проекцию XY меша через объединение невертикальных
/// треугольников (`|n.z| = 2 * Area_2D > 1e-9`) в `i_overlay 9` (`i64`-движок).
pub fn project_trimesh_footprint(
    vertices: &[DVec3],
    indices: &[[u32; 3]],
    pose: &DPose3,
) -> Result<Vec<Footprint2D>, GeoError> {
    if !is_valid_pose(pose) {
        return Err(GeoError::InvalidGeometry(
            "неконечная или ненормированная поза DPose3",
        ));
    }
    let get_pt = |raw: u32| {
        usize::try_from(raw)
            .ok()
            .and_then(|i| vertices.get(i))
            .map(|&v| pose.transform_point(v))
            .ok_or(GeoError::InvalidGeometry("выход индекса вершины"))
    };
    let mut tris_2d: Vec<Vec<[f64; 2]>> = Vec::new();
    for &tri in indices {
        let (p0, p1, p2) = (get_pt(tri[0])?, get_pt(tri[1])?, get_pt(tri[2])?);
        if !(p0.is_finite()
            && p1.is_finite()
            && p2.is_finite()
            && is_safe_coord_2d(p0.x)
            && is_safe_coord_2d(p0.y)
            && is_safe_coord_2d(p1.x)
            && is_safe_coord_2d(p1.y)
            && is_safe_coord_2d(p2.x)
            && is_safe_coord_2d(p2.y))
        {
            return Err(GeoError::InvalidGeometry(
                "вершины меша неконечны или превышают MAX_FOOTPRINT_COORD_M",
            ));
        }
        // Берём только невертикальные грани (`|n.z| = 2 * Area_2D > 1e-9`, Fail-Closed против `NaN`).
        if (p1 - p0).cross(p2 - p0).z.abs() > 1e-9 {
            let mut ring = vec![[p0.x, p0.y], [p1.x, p1.y], [p2.x, p2.y]];
            if contour_signed_area(&ring) < 0.0 {
                ring.reverse();
            }
            tris_2d.push(ring);
        }
    }
    if tris_2d.is_empty() {
        return Ok(Vec::new());
    }
    let empty: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&tris_2d, &empty);
    shapes_to_footprints(overlay.overlay(OverlayRule::Subject, FillRule::NonZero))
}

/// Вычисляет точную площадь пересечения двух наборов `Footprint2D` через `i_overlay 9` (`i64`, `NonZero`).
pub fn overlay_intersection_area(
    subj: &[Footprint2D],
    clip: &[Footprint2D],
) -> Result<f64, GeoError> {
    if subj.is_empty() || clip.is_empty() {
        return Ok(0.0);
    }
    let bad = subj.iter().chain(clip).any(|fp| {
        fp.outer
            .iter()
            .chain(fp.holes.iter().flatten())
            .any(|p| !is_safe_coord_2d(p[0]) || !is_safe_coord_2d(p[1]))
    });
    if bad {
        return Err(GeoError::InvalidGeometry(
            "координаты Footprint2D превышают MAX_FOOTPRINT_COORD_M",
        ));
    }
    let s_shapes: Vec<Vec<Vec<[f64; 2]>>> = subj.iter().map(Footprint2D::as_contours).collect();
    let c_shapes: Vec<Vec<Vec<[f64; 2]>>> = clip.iter().map(Footprint2D::as_contours).collect();
    let mut overlay = FloatOverlay::<[f64; 2], i64>::from_subj_and_clip(&s_shapes, &c_shapes);
    let fps = shapes_to_footprints(overlay.overlay(OverlayRule::Intersect, FillRule::NonZero))?;
    Ok(fps.iter().map(Footprint2D::area).sum())
}

/// Минимальное горизонтальное расстояние XY между двумя `Footprint2D` (`0.0` при касании/перекрытии).
pub fn horizontal_footprint_distance(a: &Footprint2D, b: &Footprint2D) -> Result<f64, GeoError> {
    // Быстрое отсечение по 2D `AABB`: при строгом разделении пересечение гарантированно пусто.
    let ((a_min, a_max), (b_min, b_max)) = (a.bounds_2d(), b.bounds_2d());
    let aabb_separated =
        a_max[0] < b_min[0] || b_max[0] < a_min[0] || a_max[1] < b_min[1] || b_max[1] < a_min[1];
    if !aabb_separated
        && (overlay_intersection_area(std::slice::from_ref(a), std::slice::from_ref(b))? > 0.0
            || a.outer.iter().any(|&pt| b.contains_point_2d(pt))
            || b.outer.iter().any(|&pt| a.contains_point_2d(pt)))
    {
        return Ok(0.0);
    }
    let (mut best_sq, contours_a, contours_b) = (f64::INFINITY, a.as_contours(), b.as_contours());
    for ca in &contours_a {
        for cb in &contours_b {
            for i in 0..ca.len() {
                let (a0, a1) = (ca[i], ca[(i + 1) % ca.len()]);
                for j in 0..cb.len() {
                    let (b0, b1) = (cb[j], cb[(j + 1) % cb.len()]);
                    if segments_intersect_2d(a0, a1, b0, b1) {
                        return Ok(0.0);
                    }
                    best_sq = best_sq.min(segment_to_segment_dist_sq(a0, a1, b0, b1));
                }
            }
        }
    }
    if !best_sq.is_finite() {
        return Err(GeoError::InvalidGeometry(
            "не удалось вычислить 2D-расстояние",
        ));
    }
    Ok(best_sq.sqrt())
}

/// Преобразует результат `i_overlay` (`Shapes<[f64; 2]>`) в валидированный `Vec<Footprint2D>`.
fn shapes_to_footprints(shapes: Vec<Vec<Vec<[f64; 2]>>>) -> Result<Vec<Footprint2D>, GeoError> {
    shapes
        .into_iter()
        .filter_map(|shape| {
            let mut rings = shape.into_iter();
            let outer = rings.next().filter(|r| r.len() >= 3)?;
            Some(Footprint2D::try_new(
                outer,
                rings.filter(|h| h.len() >= 3).collect(),
            ))
        })
        .collect()
}

/// Вычисляет знаковую площадь замкнутого `2D`-контура со сдвигом к `ring[0]` (`CCW > 0`).
#[must_use]
pub fn contour_signed_area(ring: &[[f64; 2]]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let origin = ring[0];
    let mut sum = 0.0;
    for i in 0..ring.len() {
        let (p0, p1) = (ring[i], ring[(i + 1) % ring.len()]);
        sum +=
            (p0[0] - origin[0]) * (p1[1] - origin[1]) - (p1[0] - origin[0]) * (p0[1] - origin[1]);
    }
    sum * 0.5
}

/// Проверяет попадание `2D`-точки внутрь простого кольца методом пересечения луча.
fn point_in_ring(pt: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let (mut inside, n) = (false, ring.len());
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if (a[1] > pt[1]) != (b[1] > pt[1])
            && pt[0] < a[0] + (pt[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
        {
            inside = !inside;
        }
    }
    inside
}
/// Ориентированная площадь (`2D` cross product) для проверки пересечения отрезков.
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
    let (d1, d2) = (cross_2d(a0, a1, b0), cross_2d(a0, a1, b1));
    let (d3, d4) = (cross_2d(b0, b1, a0), cross_2d(b0, b1, a1));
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
    let t = if len_sq <= 1e-24 {
        0.0
    } else {
        (((p[0] - a[0]) * vx + (p[1] - a[1]) * vy) / len_sq).clamp(0.0, 1.0)
    };
    let (dx, dy) = (p[0] - (a[0] + t * vx), p[1] - (a[1] + t * vy));
    dx * dx + dy * dy
}
/// Вычисляет квадрат минимального расстояния между двумя непересекающимися отрезками в XY.
fn segment_to_segment_dist_sq(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> f64 {
    point_to_segment_dist_sq(a0, b0, b1)
        .min(point_to_segment_dist_sq(a1, b0, b1))
        .min(point_to_segment_dist_sq(b0, a0, a1))
        .min(point_to_segment_dist_sq(b1, a0, a1))
}
