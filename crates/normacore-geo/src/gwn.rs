//! Обобщённое число намотки (`GWN`, `f64`, Van Oosterom–Strackee) для защиты от полого
//! `TriMesh` в `parry3d-f64`, выделения компонент `IFC` triangle soup и оценки глубины проникновения.

use std::collections::HashMap;

use glam::DVec3;
use glamx::DPose3;
use parry3d_f64::query::PointQuery;
use parry3d_f64::shape::Triangle;

use crate::model::BlasMesh;
use crate::primitives::{Aabb3, AnalyticPrimitive};
use crate::types::{GeoError, GeoResult, IndeterminateReason, MAX_COMPONENTS_PER_MESH};

/// Порог `|GWN|`, начиная с которого точка классифицируется как строго внутренняя.
pub const GWN_INSIDE_THRESHOLD: f64 = 0.75;
/// Порог `|GWN|`, ниже или равный которому точка классифицируется как строго внешняя.
pub const GWN_OUTSIDE_THRESHOLD: f64 = 0.25;

/// Квадрат допуска расстояния до треугольника (`(1e-9 м)²`) для `GwnEval::OnSurface`.
const ON_SURFACE_EPS_SQ: f64 = 1e-18;
/// Минимально допустимая длина вектора до вершины при расчёте телесного угла (м).
const MIN_VERTEX_DIST_M: f64 = 1e-15;
/// Обратный шаг квантования вершин при сваривании (`1 / 1e-6 м`).
const WELD_INV_STEP_M: f64 = 1_000_000.0;
/// Лимит подвыборки вершин и точек рёбер/центроидов в `intersection_box`.
const MAX_MESH_SAMPLES: usize = 256;

/// Результат вычисления обобщённого числа намотки (`GWN`) в точке.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GwnEval {
    /// Значение `GWN` (или `NaN` при некорректных входных данных).
    Value(f64),
    /// Точка лежит на поверхности меша (расстояние до треугольника `<= 1e-9 м`).
    OnSurface,
}

/// Трёхзначная `Fail-Closed` классификация значения `GWN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GwnClass {
    /// Точка уверенно внутри тела (`|GWN| >= 0.75`).
    Inside,
    /// Точка уверенно снаружи тела (`|GWN| <= 0.25`).
    Outside,
    /// Неопределённая полоса (`0.25 < |GWN| < 0.75`, `OnSurface` или неконечное значение).
    IndeterminateBand,
}

/// Унифицированная форма для двусторонней проверки полой оболочки (`TriMesh` и `Analytic`).
#[derive(Debug, Clone, Copy)]
pub enum HollowShape<'a> {
    /// Треугольный меш Tier B (`BlasMesh`).
    Mesh(&'a BlasMesh),
    /// Аналитический выпуклый примитив Tier A (`AnalyticPrimitive`).
    Analytic(AnalyticPrimitive),
}

/// Классифицирует `GwnEval` в `Inside`, `Outside` или `IndeterminateBand`.
#[must_use]
pub fn classify_gwn(eval: GwnEval) -> GwnClass {
    match eval {
        GwnEval::Value(val) if val.is_finite() => {
            let mag = val.abs();
            if mag >= GWN_INSIDE_THRESHOLD {
                GwnClass::Inside
            } else if mag <= GWN_OUTSIDE_THRESHOLD {
                GwnClass::Outside
            } else {
                GwnClass::IndeterminateBand
            }
        }
        GwnEval::OnSurface | GwnEval::Value(_) => GwnClass::IndeterminateBand,
    }
}

/// Выделяет по 1 реальной вершине (минимальный `vertex_idx`) от каждой связной компоненты меша.
/// Сваривает совпадающие вершины через `[i64; 3]` (`1e-6 м`) в `std::collections::HashMap`;
/// при числе компонент > `MAX_COMPONENTS_PER_MESH` возвращает `GeoError::MeshTooManyComponents`.
pub fn extract_component_samples(
    vertices: &[DVec3],
    indices: &[[u32; 3]],
) -> Result<Vec<DVec3>, GeoError> {
    if vertices.is_empty() || indices.is_empty() {
        return Err(GeoError::InvalidGeometry("пустые вершины или треугольники"));
    }
    if vertices.iter().any(|v| !v.is_finite()) {
        return Err(GeoError::InvalidGeometry("неконечные координаты вершин"));
    }
    let v_len = vertices.len();
    let idx_of = |raw: u32| {
        usize::try_from(raw)
            .ok()
            .filter(|&i| i < v_len)
            .ok_or(GeoError::InvalidGeometry("индекс вершины вне диапазона"))
    };
    let mut used = vec![false; v_len];
    let mut parent: Vec<usize> = (0..v_len).collect();
    // Объединяем вершины треугольников в `Union-Find` (корень = минимальный `vertex_idx`).
    for tri in indices {
        let (i0, i1, i2) = (idx_of(tri[0])?, idx_of(tri[1])?, idx_of(tri[2])?);
        (used[i0], used[i1], used[i2]) = (true, true, true);
        dsu_union(&mut parent, i0, i1);
        dsu_union(&mut parent, i1, i2);
    }
    // Свариваем геометрически совпадающие задействованные вершины по сетке `1e-6 м`.
    let mut weld_map: HashMap<[i64; 3], usize> = HashMap::new();
    for (idx, &is_used) in used.iter().enumerate() {
        if !is_used {
            continue;
        }
        let pt = vertices[idx];
        let key = [
            quantize_coord(pt.x),
            quantize_coord(pt.y),
            quantize_coord(pt.z),
        ];
        if let Some(prev) = weld_map.insert(key, idx) {
            dsu_union(&mut parent, prev, idx);
        }
    }
    // Корень компоненты — минимальный `vertex_idx`, поэтому проход даёт детерминированный порядок.
    let mut samples = Vec::new();
    let mut actual: usize = 0;
    for (idx, &is_used) in used.iter().enumerate() {
        if is_used && parent[idx] == idx {
            actual = actual.saturating_add(1);
            if actual <= MAX_COMPONENTS_PER_MESH {
                samples.push(vertices[idx]);
            }
        }
    }
    if actual > MAX_COMPONENTS_PER_MESH {
        return Err(GeoError::MeshTooManyComponents {
            actual,
            max: MAX_COMPONENTS_PER_MESH,
        });
    }
    Ok(samples)
}

/// Вычисляет `GWN` в локальной точке `point` по формуле Van Oosterom–Strackee в `f64`
/// с защитой `<= 1e-9 м` до замкнутого треугольника (`GwnEval::OnSurface`).
#[must_use]
pub fn winding_number_eval(point: DVec3, vertices: &[DVec3], indices: &[[u32; 3]]) -> GwnEval {
    if !point.is_finite() {
        return GwnEval::Value(f64::NAN);
    }
    let mut omega = 0.0_f64;
    for &tri in indices {
        let Some((v0, v1, v2)) = fetch_triangle(vertices, tri) else {
            return GwnEval::Value(f64::NAN);
        };
        if !(v0.is_finite() && v1.is_finite() && v2.is_finite()) {
            return GwnEval::Value(f64::NAN);
        }
        // Проекция на замкнутый треугольник исключает нестабильность `atan2(±0.0, <= 0)`.
        let proj = Triangle::new(v0, v1, v2).project_local_point(point, false);
        if (point - proj.point).length_squared() <= ON_SURFACE_EPS_SQ {
            return GwnEval::OnSurface;
        }
        let (rel0, rel1, rel2) = (v0 - point, v1 - point, v2 - point);
        let (len0, len1, len2) = (rel0.length(), rel1.length(), rel2.length());
        if len0 <= MIN_VERTEX_DIST_M || len1 <= MIN_VERTEX_DIST_M || len2 <= MIN_VERTEX_DIST_M {
            return GwnEval::OnSurface;
        }
        let num = rel0.dot(rel1.cross(rel2));
        let den = len0 * len1 * len2
            + rel0.dot(rel1) * len2
            + rel1.dot(rel2) * len0
            + rel2.dot(rel0) * len1;
        omega += 2.0 * num.atan2(den);
    }
    GwnEval::Value(omega / (4.0 * std::f64::consts::PI))
}

/// Возвращает скалярное значение `GWN` в точке `point` (`GwnEval::OnSurface` -> `0.5`).
#[must_use]
pub fn winding_number_point(point: DVec3, vertices: &[DVec3], indices: &[[u32; 3]]) -> f64 {
    match winding_number_eval(point, vertices, indices) {
        GwnEval::Value(val) => val,
        GwnEval::OnSurface => 0.5,
    }
}

/// Проверяет двустороннюю вложенность пары форм (защита от полого `TriMesh` в `parry3d-f64`).
/// Приоритет компонент: `Inside` -> `Exact(true)`, иначе `IndeterminateBand` ->
/// `Indeterminate(AmbiguousWindingNumber)`, иначе `Exact(false)`.
#[must_use]
pub fn check_hollow_containment(
    a: HollowShape<'_>,
    pose_a: &DPose3,
    b: HollowShape<'_>,
    pose_b: &DPose3,
) -> GeoResult<bool> {
    if !pose_a.is_finite() || !pose_b.is_finite() {
        return GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput);
    }
    let mut saw_indeterminate = false;
    for (src, src_pose, dst, dst_pose) in [(b, pose_b, a, pose_a), (a, pose_a, b, pose_b)] {
        for world_pt in src.component_world_samples(src_pose) {
            match classify_gwn(dst.eval_world_point(dst_pose, world_pt)) {
                GwnClass::Inside => return GeoResult::Exact(true),
                GwnClass::IndeterminateBand => saw_indeterminate = true,
                GwnClass::Outside => {}
            }
        }
    }
    if saw_indeterminate {
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    } else {
        GeoResult::Exact(false)
    }
}

/// Вычисляет неотрицательную нижнюю оценку объёмной глубины проникновения `depth_m >= 0.0`.
/// Объединяет `contact_pen_m` и глубину проникновения точек в пересечении мировых `AABB`;
/// попадание на поверхность `GwnEval::OnSurface` даёт вклад `0.0` (не `Indeterminate`).
#[must_use]
pub fn volumetric_penetration_lower_bound(
    a: HollowShape<'_>,
    pose_a: &DPose3,
    b: HollowShape<'_>,
    pose_b: &DPose3,
    contact_pen_m: f64,
) -> GeoResult<f64> {
    if !(pose_a.is_finite() && pose_b.is_finite() && contact_pen_m.is_finite())
        || contact_pen_m < 0.0
    {
        return GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput);
    }
    let aabb_of = |s: HollowShape<'_>, p: &DPose3| match s {
        HollowShape::Mesh(m) => m.world_aabb(p),
        HollowShape::Analytic(pr) => pr.world_aabb(p),
    };
    let (Ok(aabb_a), Ok(aabb_b)) = (aabb_of(a, pose_a), aabb_of(b, pose_b)) else {
        return GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput);
    };
    let Some(ibox) = aabb_a.intersection_box(&aabb_b) else {
        return GeoResult::Exact(contact_pen_m);
    };
    let mut best = 0.0_f64;
    let mut saw_ambiguous = false;
    for (src, src_pose, dst, dst_pose) in [(a, pose_a, b, pose_b), (b, pose_b, a, pose_a)] {
        for pt in collect_penetration_probes(src, src_pose, &ibox) {
            let eval = dst.eval_world_point(dst_pose, pt);
            if matches!(eval, GwnEval::OnSurface) {
                continue;
            }
            match classify_gwn(eval) {
                GwnClass::Inside => {
                    let d = dst.surface_distance(dst_pose, pt);
                    best = if d.is_finite() { best.max(d) } else { best };
                }
                GwnClass::IndeterminateBand => saw_ambiguous = true,
                GwnClass::Outside => {}
            }
        }
    }
    // Страховка для пересечения крупных граней, когда все рёбра лежат вне `intersection_box`.
    let center = ibox.center();
    if classify_gwn(a.eval_world_point(pose_a, center)) == GwnClass::Inside
        && classify_gwn(b.eval_world_point(pose_b, center)) == GwnClass::Inside
    {
        let cd = a
            .surface_distance(pose_a, center)
            .max(b.surface_distance(pose_b, center));
        best = if cd.is_finite() { best.max(cd) } else { best };
    }
    let depth = best.max(contact_pen_m);
    if depth > 0.0 {
        GeoResult::Exact(depth)
    } else if saw_ambiguous {
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    } else {
        GeoResult::Exact(0.0)
    }
}

impl HollowShape<'_> {
    /// Возвращает базовые мировые опорные точки (`component_samples` или `sample_world_points`).
    fn component_world_samples(self, pose: &DPose3) -> Vec<DVec3> {
        match self {
            Self::Mesh(m) => m
                .component_samples()
                .iter()
                .map(|&p| pose.transform_point(p))
                .collect(),
            Self::Analytic(p) => p.sample_world_points(pose),
        }
    }

    /// Оценивает положение мировой точки `pt` относительно формы `self` в формате `GwnEval`.
    fn eval_world_point(self, pose: &DPose3, pt: DVec3) -> GwnEval {
        if !pt.is_finite() {
            return GwnEval::Value(f64::NAN);
        }
        match self {
            Self::Mesh(m) => {
                winding_number_eval(pose.inverse_transform_point(pt), m.vertices(), m.indices())
            }
            Self::Analytic(p) => {
                let inside = p.contains_world_point(pose, pt);
                GwnEval::Value(if inside { 1.0 } else { 0.0 })
            }
        }
    }

    /// Возвращает строго неотрицательное расстояние от `pt` до поверхности формы (`project_point`).
    fn surface_distance(self, pose: &DPose3, pt: DVec3) -> f64 {
        match self {
            Self::Mesh(m) => (pt - m.trimesh().project_point(pose, pt, false).point).length(),
            Self::Analytic(p) => p.surface_distance_to_world_point(pose, pt),
        }
    }
}

/// Объединяет компоненты `lhs` и `rhs` в `Union-Find`, сохраняя минимальный `vertex_idx` в корне.
fn dsu_union(parent: &mut [usize], lhs: usize, rhs: usize) {
    let find = |par: &mut [usize], mut idx: usize| {
        while par[idx] != idx {
            let grand = par[par[idx]];
            par[idx] = grand;
            idx = grand;
        }
        idx
    };
    let (rl, rr) = (find(parent, lhs), find(parent, rhs));
    if rl < rr {
        parent[rr] = rl;
    } else {
        parent[rl] = rr;
    }
}

/// Безопасно извлекает три вершины треугольника `[u32; 3]` без паник.
fn fetch_triangle(vertices: &[DVec3], tri: [u32; 3]) -> Option<(DVec3, DVec3, DVec3)> {
    let v0 = *vertices.get(usize::try_from(tri[0]).ok()?)?;
    let v1 = *vertices.get(usize::try_from(tri[1]).ok()?)?;
    let v2 = *vertices.get(usize::try_from(tri[2]).ok()?)?;
    Some((v0, v1, v2))
}

/// Преобразует конечную координату `f64` в квантованный `i64` (`1e-6 м`) без `as`-кастов.
fn quantize_coord(coord: f64) -> i64 {
    let scaled = (coord * WELD_INV_STEP_M).round();
    if scaled.abs() < 0.5 {
        return 0;
    }
    let bits = scaled.to_bits();
    let neg = (bits >> 63) != 0;
    let Some(exp) = ((bits >> 52) & 0x7FF).checked_sub(1023) else {
        return 0;
    };
    if exp > 62 {
        return if neg { i64::MIN } else { i64::MAX };
    }
    let mant = (bits & 0x000F_FFFF_FFFF_FFFF) | (1_u64 << 52);
    let mag = if exp < 52 {
        mant >> (52 - exp)
    } else {
        mant << (exp - 52)
    };
    let signed = i64::try_from(mag).unwrap_or(i64::MAX);
    if neg { -signed } else { signed }
}

/// Возвращает середину участка отрезка `[seg0, seg1]` внутри `aabb` (slab-тест Liang–Barsky).
fn segment_aabb_midpoint(seg0: DVec3, seg1: DVec3, aabb: &Aabb3) -> Option<DVec3> {
    let (dir, lo, hi) = (seg1 - seg0, aabb.min(), aabb.max());
    let (mut t_min, mut t_max) = (0.0_f64, 1.0_f64);
    for (orig, delta, lo_v, hi_v) in [
        (seg0.x, dir.x, lo.x, hi.x),
        (seg0.y, dir.y, lo.y, hi.y),
        (seg0.z, dir.z, lo.z, hi.z),
    ] {
        if delta.abs() <= MIN_VERTEX_DIST_M {
            if orig < lo_v || orig > hi_v {
                return None;
            }
            continue;
        }
        let (t0, t1) = ((lo_v - orig) / delta, (hi_v - orig) / delta);
        (t_min, t_max) = (t_min.max(t0.min(t1)), t_max.min(t0.max(t1)));
        if t_min > t_max {
            return None;
        }
    }
    Some(seg0 + dir * t_min.midpoint(t_max))
}

/// Собирает мировые контрольные точки `shape` для оценки глубины проникновения в `ibox`.
fn collect_penetration_probes(shape: HollowShape<'_>, pose: &DPose3, ibox: &Aabb3) -> Vec<DVec3> {
    let mut pts = shape.component_world_samples(pose);
    let (lo, hi) = (ibox.min(), ibox.max());
    match shape {
        HollowShape::Analytic(prim) => {
            let corners = (0_u8..8).map(|m| {
                DVec3::new(
                    if m & 1 == 0 { lo.x } else { hi.x },
                    if m & 2 == 0 { lo.y } else { hi.y },
                    if m & 4 == 0 { lo.z } else { hi.z },
                )
            });
            pts.extend(
                std::iter::once(ibox.center())
                    .chain(corners)
                    .filter(|&pt| prim.contains_world_point(pose, pt)),
            );
        }
        HollowShape::Mesh(mesh) => {
            let verts = mesh.vertices();
            let tp = |v: DVec3| pose.transform_point(v);
            let take = verts.len().min(MAX_MESH_SAMPLES);
            let (last, denom) = (verts.len().saturating_sub(1), take.saturating_sub(1).max(1));
            pts.extend((0..take).map(|slot| tp(verts[slot.saturating_mul(last) / denom])));
            let mut added: usize = 0;
            for &tri in mesh.indices() {
                if added >= MAX_MESH_SAMPLES {
                    break;
                }
                let Some((v0, v1, v2)) = fetch_triangle(verts, tri) else {
                    continue;
                };
                let (p0, p1, p2) = (tp(v0), tp(v1), tp(v2));
                if !Aabb3::from_points(&[p0, p1, p2]).is_ok_and(|ta| ta.intersects(ibox)) {
                    continue;
                }
                let centroid = (p0 + p1 + p2) * (1.0 / 3.0);
                if Aabb3::from_points(&[centroid]).is_ok_and(|c| c.intersects(ibox)) {
                    pts.push(centroid);
                    added += 1;
                }
                for (e0, e1) in [(p0, p1), (p1, p2), (p2, p0)] {
                    if added < MAX_MESH_SAMPLES
                        && let Some(edge_pt) = segment_aabb_midpoint(e0, e1, ibox)
                    {
                        pts.push(edge_pt);
                        added += 1;
                    }
                }
            }
        }
    }
    pts
}
