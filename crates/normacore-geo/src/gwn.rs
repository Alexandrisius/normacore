//! Обобщённое число намотки (`GWN`, `f64`, Van Oosterom–Strackee) для защиты от полого
//! `TriMesh` в `parry3d-f64`, выделения компонент `IFC` и оценки глубины проникновения.

use crate::model::BlasMesh;
use crate::primitives::{Aabb3, AnalyticPrimitive};
use crate::types::GeoError::{self, InvalidGeometry, MeshTooManyComponents};
use crate::types::MAX_COMPONENTS_PER_MESH as MAX_COMP;
use crate::types::{GeoResult, IndeterminateReason, is_valid_pose};
use glam::DVec3;
use glamx::DPose3;
use parry3d_f64::{query::PointQuery, shape::Triangle};
use std::collections::HashMap;
use std::ops::ControlFlow;

/// Порог `|GWN|`, начиная с которого точка классифицируется как строго внутренняя.
pub const GWN_INSIDE_THRESHOLD: f64 = 0.75;
/// Порог `|GWN|`, ниже или равный которому точка классифицируется как строго внешняя.
pub const GWN_OUTSIDE_THRESHOLD: f64 = 0.25;
const ON_SURFACE_EPS_M: f64 = 1e-9; // Допуск расстояния до треугольника для `OnSurface` (м).
const ON_SURFACE_EPS_SQ: f64 = ON_SURFACE_EPS_M * ON_SURFACE_EPS_M; // Квадрат допуска (м²).
const MIN_VERTEX_DIST_M: f64 = 1e-15; // Минимальная длина вектора до вершины при расчёте угла (м).
const WELD_INV_STEP_M: f64 = 1_000_000.0; // Обратный шаг квантования сваривания (`1 / 1e-6 м`).
const MAX_MESH_SAMPLES: usize = 256; // Лимит подвыборки вершин и точек рёбер в `intersection_box`.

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
        GwnEval::Value(v) if v.is_finite() && v.abs() >= GWN_INSIDE_THRESHOLD => GwnClass::Inside,
        GwnEval::Value(v) if v.is_finite() && v.abs() <= GWN_OUTSIDE_THRESHOLD => GwnClass::Outside,
        GwnEval::OnSurface | GwnEval::Value(_) => GwnClass::IndeterminateBand,
    }
}
/// Выделяет по 1 вершине (минимальный `vertex_idx`) от каждой связной компоненты меша.
/// Сваривает совпадающие вершины (`1e-6 м`); при числе компонент > `MAX_COMPONENTS_PER_MESH` — ошибка.
pub fn extract_component_samples(
    vertices: &[DVec3],
    indices: &[[u32; 3]],
) -> Result<Vec<DVec3>, GeoError> {
    if vertices.is_empty() || indices.is_empty() || vertices.iter().any(|v| !v.is_finite()) {
        return Err(InvalidGeometry("пустой или неконечный меш"));
    }
    let v_len = vertices.len();
    let idx_of = |raw: u32| {
        let idx = usize::try_from(raw).ok().filter(|&k| k < v_len);
        idx.ok_or(InvalidGeometry("индекс вершины вне диапазона"))
    };
    let (mut used, mut parent) = (vec![false; v_len], (0..v_len).collect::<Vec<_>>());
    // Объединяем вершины треугольников в `Union-Find` (корень = минимальный `vertex_idx`).
    for tri in indices {
        let (i0, i1, i2) = (idx_of(tri[0])?, idx_of(tri[1])?, idx_of(tri[2])?);
        (used[i0], used[i1], used[i2]) = (true, true, true);
        dsu_union(&mut parent, i0, i1);
        dsu_union(&mut parent, i1, i2);
    }
    // Свариваем геометрически совпадающие задействованные вершины по сетке `1e-6 м`.
    let mut weld_map: HashMap<[i64; 3], usize> = HashMap::new();
    for (idx, &vert) in vertices.iter().enumerate().filter(|&(i, _)| used[i]) {
        if let Some(prev) = weld_map.insert(vert.to_array().map(quantize_coord), idx) {
            dsu_union(&mut parent, prev, idx);
        }
    }
    // Корень компоненты — минимальный `vertex_idx`, поэтому проход детерминирован.
    let (mut samples, mut actual) = (Vec::new(), 0usize);
    for (idx, &vert) in vertices.iter().enumerate() {
        if used[idx] && parent[idx] == idx {
            actual = actual.saturating_add(1);
            if actual <= MAX_COMP {
                samples.push(vert);
            }
        }
    }
    if actual > MAX_COMP {
        return Err(MeshTooManyComponents {
            actual,
            max: MAX_COMP,
        });
    }
    Ok(samples)
}
/// Вычисляет `GWN` в точке `point` по нормированной формуле Van Oosterom–Strackee с защитой `OnSurface`.
#[must_use]
pub fn winding_number_eval(point: DVec3, vertices: &[DVec3], indices: &[[u32; 3]]) -> GwnEval {
    winding_number_inner::<true>(point, vertices, indices)
}
/// Внутреннее ядро `GWN`: нормированный Van Oosterom–Strackee и опциональный `AABB`-фильтр поверхности.
fn winding_number_inner<const SURF: bool>(pt: DVec3, vs: &[DVec3], tris: &[[u32; 3]]) -> GwnEval {
    if !pt.is_finite() {
        return GwnEval::Value(f64::NAN);
    }
    let (mut omega, eps) = (0.0_f64, DVec3::splat(ON_SURFACE_EPS_M));
    for &tri in tris {
        let Some((v0, v1, v2)) = fetch_finite_triangle(vs, tri) else {
            return GwnEval::Value(f64::NAN);
        };
        // Быстрый 6-сравненный `AABB`-фильтр отсекает далёкие треугольники до `project_local_point`.
        if SURF && point_in_box(pt, v0.min(v1).min(v2) - eps, v0.max(v1).max(v2) + eps) {
            let proj = Triangle::new(v0, v1, v2).project_local_point(pt, false);
            if (pt - proj.point).length_squared() <= ON_SURFACE_EPS_SQ {
                return GwnEval::OnSurface;
            }
        }
        let (r0, r1, r2) = (v0 - pt, v1 - pt, v2 - pt);
        let (l0, l1, l2) = (r0.length(), r1.length(), r2.length());
        if l0 <= MIN_VERTEX_DIST_M || l1 <= MIN_VERTEX_DIST_M || l2 <= MIN_VERTEX_DIST_M {
            return GwnEval::OnSurface;
        }
        // Нормировка на единичную сферу исключает `O(L^3)` переполнение и потерю точности.
        let (u0, u1, u2) = (r0 / l0, r1 / l1, r2 / l2);
        let (num, den) = (
            u0.dot(u1.cross(u2)),
            1.0 + u0.dot(u1) + u1.dot(u2) + u2.dot(u0),
        );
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
/// Двусторонняя проверка вложенности пары форм (защита от полого `TriMesh` в `parry3d-f64`).
/// Приоритет: `Inside` -> `Exact(true)`, `IndeterminateBand` -> `Indeterminate`, иначе `Exact(false)`.
#[must_use]
pub fn check_hollow_containment(
    a: HollowShape<'_>,
    pose_a: &DPose3,
    b: HollowShape<'_>,
    pose_b: &DPose3,
) -> GeoResult<bool> {
    if !(is_valid_pose(pose_a) && is_valid_pose(pose_b)) {
        return GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput);
    }
    let mut saw_indet = false;
    for (src, src_p, dst, dst_p) in [(b, pose_b, a, pose_a), (a, pose_a, b, pose_b)] {
        let res = src.for_each_component_world_sample(src_p, |pt| {
            match classify_gwn(dst.eval_world_point(dst_p, pt)) {
                GwnClass::Inside => ControlFlow::Break(()),
                cl => {
                    saw_indet |= cl == GwnClass::IndeterminateBand;
                    ControlFlow::Continue(())
                }
            }
        });
        if res.is_break() {
            return GeoResult::Exact(true);
        }
    }
    if saw_indet {
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    } else {
        GeoResult::Exact(false)
    }
}
/// Нижняя оценка объёмной глубины проникновения (`depth_m >= 0.0`) с учётом `contact_pen_m`.
/// Попадание на поверхность `GwnEval::OnSurface` даёт вклад `0.0` (не `Indeterminate`).
#[must_use]
pub fn volumetric_penetration_lower_bound(
    a: HollowShape<'_>,
    pose_a: &DPose3,
    b: HollowShape<'_>,
    pose_b: &DPose3,
    contact_pen_m: f64,
) -> GeoResult<f64> {
    if !(is_valid_pose(pose_a) && is_valid_pose(pose_b) && contact_pen_m.is_finite())
        || contact_pen_m < 0.0
    {
        return GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput);
    }
    let aabb_of = |shape: HollowShape<'_>, pose: &DPose3| match shape {
        HollowShape::Mesh(mesh) => mesh.world_aabb(pose),
        HollowShape::Analytic(prim) => prim.world_aabb(pose),
    };
    let (Ok(aabb_a), Ok(aabb_b)) = (aabb_of(a, pose_a), aabb_of(b, pose_b)) else {
        return GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput);
    };
    let Some(ibox) = aabb_a.intersection_box(&aabb_b) else {
        return GeoResult::Exact(contact_pen_m);
    };
    let (mut best, mut saw_amb) = (0.0_f64, false);
    // Отбрасываем неконечные оценки расстояния (`NaN`/`inf`), сохраняя `best >= 0.0`.
    let fin = |val: f64| if val.is_finite() { val } else { 0.0 };
    for (src, src_p, dst, dst_p) in [(a, pose_a, b, pose_b), (b, pose_b, a, pose_a)] {
        for pt in collect_penetration_probes(src, src_p, &ibox) {
            let eval = dst.eval_world_point(dst_p, pt);
            match (eval, classify_gwn(eval)) {
                (GwnEval::OnSurface, _) | (_, GwnClass::Outside) => {}
                (_, GwnClass::Inside) => best = best.max(fin(dst.surface_distance(dst_p, pt))),
                (_, GwnClass::IndeterminateBand) => saw_amb = true,
            }
        }
    }
    // Страховка для пересечения крупных граней, когда все рёбра лежат вне `intersection_box`.
    let ctr = ibox.center();
    let ea = a.eval_world_point(pose_a, ctr);
    let eb = b.eval_world_point(pose_b, ctr);
    let (ca, cb) = (classify_gwn(ea), classify_gwn(eb));
    let is_amb = |ev, cl| !matches!(ev, GwnEval::OnSurface) && cl == GwnClass::IndeterminateBand;
    if ca == GwnClass::Inside && cb == GwnClass::Inside {
        let da = a.surface_distance(pose_a, ctr);
        best = best.max(fin(da.max(b.surface_distance(pose_b, ctr))));
    } else if (is_amb(ea, ca) && cb != GwnClass::Outside)
        || (is_amb(eb, cb) && ca != GwnClass::Outside)
    {
        saw_amb = true;
    }
    let depth = best.max(contact_pen_m);
    if depth <= 0.0 && saw_amb {
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    } else {
        GeoResult::Exact(depth)
    }
}

impl HollowShape<'_> {
    /// Обходит мировые опорные точки формы (`Mesh` — напрямую по `component_samples` без `Vec`).
    fn for_each_component_world_sample(
        self,
        pose: &DPose3,
        mut visit: impl FnMut(DVec3) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        match self {
            Self::Mesh(mesh) => mesh
                .component_samples()
                .iter()
                .try_for_each(|&pt| visit(pose.transform_point(pt))),
            Self::Analytic(prim) => prim
                .sample_world_points(pose)
                .into_iter()
                .try_for_each(visit),
        }
    }
    /// Оценивает положение мировой точки `pt` относительно формы `self` в формате `GwnEval`.
    fn eval_world_point(self, pose: &DPose3, pt: DVec3) -> GwnEval {
        if !pt.is_finite() {
            return GwnEval::Value(f64::NAN);
        }
        match self {
            Self::Mesh(mesh) => {
                let local_pt = pose.inverse_transform_point(pt);
                if !local_pt.is_finite() {
                    return GwnEval::Value(f64::NAN);
                }
                // Быстрая `BVH`-проверка близости к поверхности за `O(log M)` до суммирования углов.
                let proj = mesh.trimesh().project_local_point(local_pt, false);
                if (local_pt - proj.point).length_squared() <= ON_SURFACE_EPS_SQ {
                    return GwnEval::OnSurface;
                }
                winding_number_inner::<false>(local_pt, mesh.vertices(), mesh.indices())
            }
            Self::Analytic(p) => {
                GwnEval::Value(f64::from(u8::from(p.contains_world_point(pose, pt))))
            }
        }
    }
    /// Возвращает строго неотрицательное расстояние от `pt` до поверхности формы (`project_point`).
    fn surface_distance(self, pose: &DPose3, pt: DVec3) -> f64 {
        match self {
            Self::Mesh(mesh) => (pt - mesh.trimesh().project_point(pose, pt, false).point).length(),
            Self::Analytic(prim) => prim.surface_distance_to_world_point(pose, pt),
        }
    }
}

/// Проверяет попадание точки `pt` в замкнутый параллелепипед `[lo, hi]` (6 сравнений `f64`).
fn point_in_box(pt: DVec3, lo: DVec3, hi: DVec3) -> bool {
    pt.x >= lo.x && pt.x <= hi.x && pt.y >= lo.y && pt.y <= hi.y && pt.z >= lo.z && pt.z <= hi.z
}
/// Проверяет замкнутое пересечение параллелепипедов `[a0, a1]` и `[b0, b1]` (6 сравнений `f64`).
fn boxes_overlap(a0: DVec3, a1: DVec3, b0: DVec3, b1: DVec3) -> bool {
    a0.x <= b1.x && a1.x >= b0.x && a0.y <= b1.y && a1.y >= b0.y && a0.z <= b1.z && a1.z >= b0.z
}
/// Объединяет компоненты `lhs` и `rhs` в `Union-Find`, сохраняя минимальный `vertex_idx` в корне.
fn dsu_union(parent: &mut [usize], lhs: usize, rhs: usize) {
    let find = |par: &mut [usize], mut i: usize| {
        while par[i] != i {
            par[i] = par[par[i]];
            i = par[i];
        }
        i
    };
    let (rl, rr) = (find(parent, lhs), find(parent, rhs));
    parent[rl.max(rr)] = rl.min(rr);
}
/// Безопасно извлекает три конечные вершины треугольника `[u32; 3]` без паник.
fn fetch_finite_triangle(vertices: &[DVec3], tri: [u32; 3]) -> Option<(DVec3, DVec3, DVec3)> {
    let v0 = *vertices.get(usize::try_from(tri[0]).ok()?)?;
    let v1 = *vertices.get(usize::try_from(tri[1]).ok()?)?;
    let v2 = *vertices.get(usize::try_from(tri[2]).ok()?)?;
    (v0.is_finite() && v1.is_finite() && v2.is_finite()).then_some((v0, v1, v2))
}
/// Преобразует конечную координату `f64` в квантованный `i64` (`1e-6 м`) без `as`-кастов.
fn quantize_coord(coord: f64) -> i64 {
    let scaled = (coord * WELD_INV_STEP_M).round();
    let (bits, neg) = (scaled.to_bits(), scaled.is_sign_negative());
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
    let (dir, lo, hi, mut t_min, mut t_max) =
        (seg1 - seg0, aabb.min(), aabb.max(), 0.0_f64, 1.0_f64);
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
    let mut pts = Vec::new();
    let _ = shape.for_each_component_world_sample(pose, |pt| {
        pts.push(pt);
        ControlFlow::Continue(())
    });
    let (lo, hi) = (ibox.min(), ibox.max());
    match shape {
        HollowShape::Analytic(prim) => {
            let (la, ha) = (lo.to_array(), hi.to_array());
            let corners = (0_u8..8).map(|mask| {
                let c = [0, 1, 2].map(|k| if mask & (1 << k) == 0 { la[k] } else { ha[k] });
                DVec3::from_array(c)
            });
            let cands = std::iter::once(ibox.center()).chain(corners);
            pts.extend(cands.filter(|&pt| prim.contains_world_point(pose, pt)));
        }
        HollowShape::Mesh(mesh) => {
            let (verts, tp) = (mesh.vertices(), |vert: DVec3| pose.transform_point(vert));
            // Отбираем мировые вершины внутри `ibox` и равномерно прореживаем до `MAX_MESH_SAMPLES`.
            let in_box: Vec<DVec3> = verts
                .iter()
                .map(|&vert| tp(vert))
                .filter(|&w| point_in_box(w, lo, hi))
                .collect();
            let (n_in, take) = (in_box.len(), in_box.len().min(MAX_MESH_SAMPLES));
            let (last, denom) = (n_in.saturating_sub(1), take.saturating_sub(1).max(1));
            pts.extend((0..take).map(|slot| in_box[slot.saturating_mul(last) / denom]));
            let mut added: usize = 0;
            for &tri in mesh.indices() {
                if added >= MAX_MESH_SAMPLES {
                    break;
                }
                let Some((v0, v1, v2)) = fetch_finite_triangle(verts, tri) else {
                    continue;
                };
                let (p0, p1, p2) = (tp(v0), tp(v1), tp(v2));
                let finite = p0.is_finite() && p1.is_finite() && p2.is_finite();
                if !finite || !boxes_overlap(p0.min(p1).min(p2), p0.max(p1).max(p2), lo, hi) {
                    continue;
                }
                let (base, ctr) = (pts.len(), (p0 + p1 + p2) * (1.0 / 3.0));
                let edges = [(p0, p1), (p1, p2), (p2, p0)]
                    .into_iter()
                    .filter_map(|(e0, e1)| segment_aabb_midpoint(e0, e1, ibox));
                let lim = MAX_MESH_SAMPLES.saturating_sub(added);
                let in_ctr = point_in_box(ctr, lo, hi).then_some(ctr);
                pts.extend(in_ctr.into_iter().chain(edges).take(lim));
                added = added.saturating_add(pts.len() - base);
            }
        }
    }
    pts
}
