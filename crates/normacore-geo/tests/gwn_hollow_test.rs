//! Комплексные интеграционные и `proptest`-тесты базового геометрического ядра `normacore-geo`:
//! `Aabb3`, `AnalyticPrimitive`, `compute_shard_rtc`, `Footprint2D` (`i_overlay 9` / `i64`),
//! робастного `GWN` на полых/вывернутых/дырявых `TriMesh` и `SO(3)`-инвариантности в госкоординатах.

use std::error::Error;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, SQRT_2, TAU};
use std::fmt::{Debug, Display};

use glam::{DQuat, DVec3, EulerRot};
use glamx::DPose3;
use normacore_core::{EntityId, GeometryQuality};
use normacore_geo::{
    Aabb3, AnalyticPrimitive, BlasId, BlasMesh, Footprint2D, GWN_INSIDE_THRESHOLD,
    GWN_OUTSIDE_THRESHOLD, GeoElementKind, GeoError, GeoResult, GwnClass, GwnEval, HollowShape,
    IndeterminateReason, MAX_COMPONENTS_PER_MESH, MAX_FOOTPRINT_VERTICES, MAX_MEMORY_BUDGET_BYTES,
    MAX_MEMORY_BUDGET_ENTRIES, MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY, MemoryBudget,
    ShardCoordMode, StoreyId, TlasEntry, TlasPart, TlasPartKind, check_hollow_containment,
    classify_gwn, compute_shard_rtc, contour_signed_area, extract_component_samples,
    horizontal_footprint_distance, is_valid_pose, overlay_intersection_area,
    project_trimesh_footprint, volumetric_penetration_lower_bound, winding_number_eval,
    winding_number_point,
};
use parry3d_f64::query::distance as parry_distance;
use parry3d_f64::shape::{Cuboid as ParryCuboid, Cylinder as ParryCylinder};
use proptest::prelude::*;

/// Тип результата интеграционных тестов без `unwrap`/`expect`/`panic!`.
type TestResult = Result<(), Box<dyn Error>>;

/// Типичные госкоординаты площадки федерации (метры, `f64`).
const STATE_ORIGIN: DVec3 = DVec3::new(500_000.0, 6_000_000.0, 150.0);

/// Проверяет близость двух конечных `f64` с допуском `eps` (избегая `clippy::float_cmp`).
fn assert_near(actual: f64, expected: f64, eps: f64, context: &str) -> TestResult {
    if !actual.is_finite() || !expected.is_finite() {
        return Err(
            format!("{context}: неконечное значение actual={actual}, expected={expected}").into(),
        );
    }
    let delta = (actual - expected).abs();
    if delta > eps {
        return Err(format!(
            "{context}: ожидалось {expected}, получено {actual} (|Δ|={delta} > {eps})"
        )
        .into());
    }
    Ok(())
}

/// Проверяет близость двух `DVec3` по евклидовой норме с допуском `eps`.
fn assert_vec_near(actual: DVec3, expected: DVec3, eps: f64, context: &str) -> TestResult {
    if !actual.is_finite() || !expected.is_finite() {
        return Err(
            format!("{context}: неконечный вектор actual={actual}, expected={expected}").into(),
        );
    }
    let delta = (actual - expected).length();
    if delta > eps {
        return Err(format!(
            "{context}: ожидался вектор {expected}, получен {actual} (|Δ|={delta} > {eps})"
        )
        .into());
    }
    Ok(())
}

/// Извлекает точное значение `GeoResult::Exact(value)` либо возвращает диагностическую ошибку.
fn expect_exact<T: Debug>(result: GeoResult<T>, context: &str) -> Result<T, Box<dyn Error>> {
    match result {
        GeoResult::Exact(value) => Ok(value),
        other => Err(format!("{context}: ожидался GeoResult::Exact, получено {other:?}").into()),
    }
}

/// Проверяет, что результат завершился ошибкой `GeoError::InvalidGeometry`.
fn assert_invalid_geometry<T: Debug>(result: Result<T, GeoError>, context: &str) -> TestResult {
    match result {
        Err(GeoError::InvalidGeometry(_)) => Ok(()),
        other => Err(
            format!("{context}: ожидалась GeoError::InvalidGeometry, получено {other:?}").into(),
        ),
    }
}

/// Преобразует ошибку с `Display` в `TestCaseError::fail` для `proptest!`.
fn prop_err<E: Display>(err: E) -> TestCaseError {
    TestCaseError::fail(format!("{err}"))
}

/// Преобразует `Debug`-ошибку (`parry3d_f64::query::Unsupported`) в `TestCaseError::fail`.
fn prop_dbg_err<E: Debug>(err: E) -> TestCaseError {
    TestCaseError::fail(format!("{err:?}"))
}

/// Строит замкнутый параллелепипед `[min, max]` с 8 вершинами и 12 `CCW`-треугольниками (нормали наружу).
fn make_box_mesh(min: DVec3, max: DVec3) -> (Vec<DVec3>, Vec<[u32; 3]>) {
    // 8 вершин прямоугольного параллелепипеда (нижний и верхний контуры).
    let vertices = vec![
        DVec3::new(min.x, min.y, min.z),
        DVec3::new(max.x, min.y, min.z),
        DVec3::new(max.x, max.y, min.z),
        DVec3::new(min.x, max.y, min.z),
        DVec3::new(min.x, min.y, max.z),
        DVec3::new(max.x, min.y, max.z),
        DVec3::new(max.x, max.y, max.z),
        DVec3::new(min.x, max.y, max.z),
    ];
    // 12 треугольников: +Z, -Z, +X, -X, +Y, -Y (внешние нормали `CCW`).
    let indices = vec![
        [4, 5, 6],
        [4, 6, 7],
        [0, 3, 2],
        [0, 2, 1],
        [1, 2, 6],
        [1, 6, 5],
        [0, 4, 7],
        [0, 7, 3],
        [3, 7, 6],
        [3, 6, 2],
        [0, 1, 5],
        [0, 5, 4],
    ];
    (vertices, indices)
}

/// Строит валидированный `BlasMesh` из замкнутого параллелепипеда `[min, max]`.
fn make_box_blas(min: DVec3, max: DVec3) -> Result<BlasMesh, GeoError> {
    let (vertices, indices) = make_box_mesh(min, max);
    let samples = extract_component_samples(&vertices, &indices)?;
    BlasMesh::try_from_parts(0.0, vertices, indices, samples)
}

/// Инвертирует ориентацию всех треугольников меша (выворачивает нормали внутрь).
fn invert_winding(indices: &[[u32; 3]]) -> Vec<[u32; 3]> {
    indices.iter().map(|&[i0, i1, i2]| [i0, i2, i1]).collect()
}

/// Строит замкнутую невыпуклую `3D`-призму в форме буквы `Г` (`[0,2]×[0,1] ∪ [0,1]×[1,2]`, площадь `3 м²`).
fn make_l_prism_mesh(z_min: f64, z_max: f64) -> (Vec<DVec3>, Vec<[u32; 3]>) {
    // 6 вершин внешнего контура буквы `Г` (CCW) на нижней и верхней отметках.
    let profile = [
        [0.0, 0.0],
        [2.0, 0.0],
        [2.0, 1.0],
        [1.0, 1.0],
        [1.0, 2.0],
        [0.0, 2.0],
    ];
    let mut vertices = Vec::with_capacity(12);
    for [px, py] in profile {
        vertices.push(DVec3::new(px, py, z_min));
    }
    for [px, py] in profile {
        vertices.push(DVec3::new(px, py, z_max));
    }
    // 4 верхних (`+Z`), 4 нижних (`-Z`) и 12 боковых треугольников (нормали наружу).
    let mut indices = vec![
        [6, 7, 8],
        [6, 8, 9],
        [6, 9, 10],
        [6, 10, 11],
        [0, 2, 1],
        [0, 3, 2],
        [0, 4, 3],
        [0, 5, 4],
    ];
    for edge in 0_u32..6_u32 {
        let next = (edge + 1) % 6;
        indices.push([edge, next, 6 + next]);
        indices.push([edge, 6 + next, 6 + edge]);
    }
    (vertices, indices)
}

/// Строит `BlasMesh` невыпуклой `3D`-призмы в форме буквы `Г`.
fn make_l_prism_blas(z_min: f64, z_max: f64) -> Result<BlasMesh, GeoError> {
    let (vertices, indices) = make_l_prism_mesh(z_min, z_max);
    let samples = extract_component_samples(&vertices, &indices)?;
    BlasMesh::try_from_parts(0.0, vertices, indices, samples)
}

/// Строит прямоугольный `Footprint2D` по координатам `[x0, x1] × [y0, y1]`.
fn make_rect_footprint(x0: f64, y0: f64, x1: f64, y1: f64) -> Result<Footprint2D, GeoError> {
    Footprint2D::try_new(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], Vec::new())
}

/// Строит правильный `count`-угольник заданного радиуса для проверки лимита `MAX_FOOTPRINT_VERTICES`.
fn make_regular_polygon(count: u32, radius: f64) -> Vec<[f64; 2]> {
    let denom = f64::from(count);
    (0_u32..count)
        .map(|idx| {
            let angle = TAU * f64::from(idx) / denom;
            [radius * angle.cos(), radius * angle.sin()]
        })
        .collect()
}

/// Генерирует `count` попарно несвязных треугольников с шагом `1.0 м` по оси `X`.
fn make_disconnected_triangles(count: u32) -> (Vec<DVec3>, Vec<[u32; 3]>) {
    let capacity = usize::try_from(count).unwrap_or(0);
    let mut vertices = Vec::with_capacity(capacity.saturating_mul(3));
    let mut indices = Vec::with_capacity(capacity);
    for idx in 0_u32..count {
        let base_x = f64::from(idx);
        let first = idx * 3;
        vertices.push(DVec3::new(base_x, 0.0, 0.0));
        vertices.push(DVec3::new(base_x + 0.25, 0.0, 0.0));
        vertices.push(DVec3::new(base_x, 0.25, 0.0));
        indices.push([first, first + 1, first + 2]);
    }
    (vertices, indices)
}

/// Применяет твёрдотельное преобразование `rigid` и прогоняет позицию через госкоординаты `STATE_ORIGIN` и `compute_shard_rtc`.
fn apply_rigid_and_state_rtc(
    pose: DPose3,
    rigid: DPose3,
    local_offset: DVec3,
) -> Result<DPose3, GeoError> {
    let moved = rigid * pose;
    let rtc = compute_shard_rtc(
        STATE_ORIGIN,
        local_offset,
        ShardCoordMode::GeoreferencedWorld,
    )?;
    // Моделируем хранение координаты шарда в госкоординатах `IFC` и вычитание единого `rtc`.
    let world_ifc = moved.translation + STATE_ORIGIN - local_offset;
    let fed_translation = world_ifc - rtc;
    Ok(DPose3::from_parts(fed_translation, moved.rotation))
}

/// Применяет твёрдотельное преобразование `rigid` и госкоординатный `RTC`-цикл к одиночной точке.
fn transform_point_via_state_rtc(
    point: DVec3,
    rigid: DPose3,
    local_offset: DVec3,
) -> Result<DVec3, GeoError> {
    let moved = rigid.transform_point(point);
    let rtc = compute_shard_rtc(
        STATE_ORIGIN,
        local_offset,
        ShardCoordMode::GeoreferencedWorld,
    )?;
    let world_ifc = moved + STATE_ORIGIN - local_offset;
    Ok(world_ifc - rtc)
}

/// Стратегия генерации произвольного единичного кватерниона в `SO(3)`.
fn arb_so3_quat() -> impl Strategy<Value = DQuat> {
    (-PI..=PI, -FRAC_PI_2..=FRAC_PI_2, -PI..=PI).prop_map(|(yaw, pitch, roll)| {
        DQuat::from_euler(EulerRot::ZYX, yaw, pitch, roll).normalize()
    })
}

/// Стратегия генерации локального `3D`-сдвига в метрах `[-50, 50]^3`.
fn arb_local_shift() -> impl Strategy<Value = DVec3> {
    (
        -50.0_f64..=50.0_f64,
        -50.0_f64..=50.0_f64,
        -50.0_f64..=50.0_f64,
    )
        .prop_map(|(sx, sy, sz)| DVec3::new(sx, sy, sz))
}

/// Стратегия генерации малого локального смещения шарда `local_origin_offset`.
fn arb_shard_offset() -> impl Strategy<Value = DVec3> {
    (
        -25.0_f64..=25.0_f64,
        -25.0_f64..=25.0_f64,
        -10.0_f64..=10.0_f64,
    )
        .prop_map(|(ox, oy, oz)| DVec3::new(ox, oy, oz))
}

// =================================================================================================
// 1. Aabb3: валидация, объединение, пересечение, расширение, дистанция, нарезка, serde_json
// =================================================================================================

/// Проверяет корректное создание `Aabb3` (обычный и вырожденный точечный) и базовые геттеры.
#[test]
fn aabb3_try_new_valid_and_degenerate_point() -> TestResult {
    let box_std = Aabb3::try_new(DVec3::new(-1.0, 2.0, 3.0), DVec3::new(5.0, 6.0, 9.0))?;
    assert_vec_near(box_std.min(), DVec3::new(-1.0, 2.0, 3.0), 1e-15, "min")?;
    assert_vec_near(box_std.max(), DVec3::new(5.0, 6.0, 9.0), 1e-15, "max")?;
    assert_vec_near(box_std.center(), DVec3::new(2.0, 4.0, 6.0), 1e-15, "center")?;
    assert_vec_near(
        box_std.extents(),
        DVec3::new(6.0, 4.0, 6.0),
        1e-15,
        "extents",
    )?;

    // Вырожденный точечный `Aabb3` с `min == max` допустим по инварианту `min <= max`.
    let point_box = Aabb3::try_new(DVec3::new(4.0, -2.0, 1.5), DVec3::new(4.0, -2.0, 1.5))?;
    assert_vec_near(point_box.extents(), DVec3::ZERO, 1e-15, "zero extents")?;
    assert_vec_near(
        point_box.center(),
        DVec3::new(4.0, -2.0, 1.5),
        1e-15,
        "point center",
    )?;
    Ok(())
}

/// Проверяет отказ `Aabb3::try_new` на `NaN`, `Inf`, `-Inf` и перевёрнутых границах `min > max`.
#[test]
fn aabb3_try_new_rejects_nan_inf_and_inverted_bounds() -> TestResult {
    let valid_min = DVec3::new(0.0, 0.0, 0.0);
    let valid_max = DVec3::new(1.0, 1.0, 1.0);

    // Неконечные координаты в `min` и `max`.
    assert_invalid_geometry(
        Aabb3::try_new(DVec3::new(f64::NAN, 0.0, 0.0), valid_max),
        "NaN in min.x",
    )?;
    assert_invalid_geometry(
        Aabb3::try_new(valid_min, DVec3::new(1.0, f64::NAN, 1.0)),
        "NaN in max.y",
    )?;
    assert_invalid_geometry(
        Aabb3::try_new(DVec3::new(0.0, 0.0, f64::NEG_INFINITY), valid_max),
        "-Inf in min.z",
    )?;
    assert_invalid_geometry(
        Aabb3::try_new(valid_min, DVec3::new(f64::INFINITY, 1.0, 1.0)),
        "+Inf in max.x",
    )?;

    // Инвертированные границы `min > max` по каждой оси.
    assert_invalid_geometry(
        Aabb3::try_new(DVec3::new(2.0, 0.0, 0.0), valid_max),
        "min.x > max.x",
    )?;
    assert_invalid_geometry(
        Aabb3::try_new(DVec3::new(0.0, 2.0, 0.0), valid_max),
        "min.y > max.y",
    )?;
    assert_invalid_geometry(
        Aabb3::try_new(DVec3::new(0.0, 0.0, 2.0), valid_max),
        "min.z > max.z",
    )?;
    Ok(())
}

/// Проверяет `Aabb3::from_points` на облаке точек, пустом срезе и неконечных координатах.
#[test]
fn aabb3_from_points_valid_and_errors() -> TestResult {
    let cloud = [
        DVec3::new(3.0, -4.0, 2.0),
        DVec3::new(-5.0, 1.0, 7.0),
        DVec3::new(0.5, 8.0, -2.5),
    ];
    let fitted = Aabb3::from_points(&cloud)?;
    assert_vec_near(fitted.min(), DVec3::new(-5.0, -4.0, -2.5), 1e-15, "min")?;
    assert_vec_near(fitted.max(), DVec3::new(3.0, 8.0, 7.0), 1e-15, "max")?;

    assert_invalid_geometry(Aabb3::from_points(&[]), "empty points")?;
    assert_invalid_geometry(
        Aabb3::from_points(&[DVec3::new(f64::NAN, 0.0, 0.0)]),
        "first point NaN",
    )?;
    assert_invalid_geometry(
        Aabb3::from_points(&[DVec3::ZERO, DVec3::new(0.0, f64::INFINITY, 0.0)]),
        "second point Inf",
    )?;
    Ok(())
}

/// Проверяет `Aabb3::union`: охват обоих боксов, коммутативность и идемпотентность.
#[test]
fn aabb3_union_encloses_both_and_commutes() -> TestResult {
    let first = Aabb3::try_new(DVec3::new(-2.0, 0.0, 1.0), DVec3::new(1.0, 3.0, 4.0))?;
    let second = Aabb3::try_new(DVec3::new(0.0, -5.0, 2.0), DVec3::new(6.0, 2.0, 10.0))?;

    let union_forward = first.union(&second);
    let union_reversed = second.union(&first);
    assert_eq!(union_forward, union_reversed);
    assert_eq!(first.union(&first), first);
    assert_vec_near(
        union_forward.min(),
        DVec3::new(-2.0, -5.0, 1.0),
        1e-15,
        "min",
    )?;
    assert_vec_near(
        union_forward.max(),
        DVec3::new(6.0, 3.0, 10.0),
        1e-15,
        "max",
    )?;
    Ok(())
}

/// Проверяет `Aabb3::intersects` и `Aabb3::intersection_box` при перекрытии, касании и разнесении.
#[test]
fn aabb3_intersects_and_intersection_box_overlap_touch_disjoint() -> TestResult {
    let base = Aabb3::try_new(DVec3::ZERO, DVec3::splat(2.0))?;
    let overlapping = Aabb3::try_new(DVec3::new(1.0, 0.5, -1.0), DVec3::new(4.0, 1.5, 1.0))?;
    assert!(base.intersects(&overlapping));
    let inter = base
        .intersection_box(&overlapping)
        .ok_or("ожидался непустой intersection_box")?;
    assert_vec_near(inter.min(), DVec3::new(1.0, 0.5, 0.0), 1e-15, "inter.min")?;
    assert_vec_near(inter.max(), DVec3::new(2.0, 1.5, 1.0), 1e-15, "inter.max")?;

    // Касание гранью `x = 2.0` считается замкнутым пересечением.
    let face_touch = Aabb3::try_new(DVec3::new(2.0, 0.0, 0.0), DVec3::new(4.0, 2.0, 2.0))?;
    assert!(base.intersects(&face_touch));
    let face_box = base
        .intersection_box(&face_touch)
        .ok_or("касание гранью обязано вернуть плоский intersection_box")?;
    assert_near(face_box.extents().x, 0.0, 1e-15, "face thickness")?;

    // Касание в одной вершине `(2, 2, 2)`.
    let corner_touch = Aabb3::try_new(DVec3::splat(2.0), DVec3::splat(3.0))?;
    assert!(base.intersects(&corner_touch));
    let corner_box = base
        .intersection_box(&corner_touch)
        .ok_or("касание вершиной обязано вернуть точечный intersection_box")?;
    assert_vec_near(corner_box.extents(), DVec3::ZERO, 1e-15, "corner extents")?;

    // Разнесённый по оси `Y` параллелепипед.
    let disjoint = Aabb3::try_new(DVec3::new(0.0, 2.01, 0.0), DVec3::new(2.0, 4.0, 2.0))?;
    assert!(!base.intersects(&disjoint));
    assert!(base.intersection_box(&disjoint).is_none());
    Ok(())
}

/// Проверяет `Aabb3::expanded` на нулевом/положительном отступе и отказ на отрицательных/`NaN`/`Inf`.
#[test]
fn aabb3_expanded_valid_and_rejects_negative_or_non_finite() -> TestResult {
    let base = Aabb3::try_new(DVec3::new(1.0, 2.0, 3.0), DVec3::new(4.0, 5.0, 6.0))?;
    assert_eq!(base.expanded(0.0)?, base);

    let grown = base.expanded(0.25)?;
    assert_vec_near(grown.min(), DVec3::new(0.75, 1.75, 2.75), 1e-15, "min")?;
    assert_vec_near(grown.max(), DVec3::new(4.25, 5.25, 6.25), 1e-15, "max")?;

    assert_invalid_geometry(base.expanded(-0.01), "negative margin")?;
    assert_invalid_geometry(base.expanded(f64::NAN), "NaN margin")?;
    assert_invalid_geometry(base.expanded(f64::INFINITY), "Inf margin")?;
    Ok(())
}

/// Проверяет `Aabb3::min_distance_to` для пересекающихся, осевых и `3D`-диагональных пар.
#[test]
fn aabb3_min_distance_to_overlap_axis_and_diagonal() -> TestResult {
    let origin_box = Aabb3::try_new(DVec3::ZERO, DVec3::ONE)?;
    let touching = Aabb3::try_new(DVec3::new(1.0, 0.0, 0.0), DVec3::new(2.0, 1.0, 1.0))?;
    assert_near(origin_box.min_distance_to(&touching), 0.0, 1e-15, "touch")?;

    let axis_sep = Aabb3::try_new(DVec3::new(4.0, 0.0, 0.0), DVec3::new(5.0, 1.0, 1.0))?;
    assert_near(origin_box.min_distance_to(&axis_sep), 3.0, 1e-15, "axis")?;

    // Разнесение `(dx=3, dy=4, dz=12)` даёт точную пифагорову гипотенузу `13.0 м`.
    let diag_sep = Aabb3::try_new(DVec3::new(4.0, 5.0, 13.0), DVec3::new(5.0, 6.0, 14.0))?;
    assert_near(origin_box.min_distance_to(&diag_sep), 13.0, 1e-15, "diag")?;
    assert_near(
        diag_sep.min_distance_to(&origin_box),
        13.0,
        1e-15,
        "diag symmetric",
    )?;
    Ok(())
}

/// Проверяет нарезку 120-метрового стояка (`12` сегментов `<= 10 м`) и горизонтальной трубы `55 м`.
#[test]
fn aabb3_split_long_axis_120m_riser_splits_into_12_segments() -> TestResult {
    let riser = Aabb3::try_new(DVec3::ZERO, DVec3::new(0.2, 0.2, 120.0))?;
    let segments = riser.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(segments.len(), 12);

    // Проверяем длину каждого сегмента, стыковку без зазоров и точное покрытие исходного стояка.
    let mut covered = segments[0];
    for (idx, seg) in segments.iter().enumerate() {
        assert!(
            seg.extents().z <= MAX_SEGMENT_LEN_M + 1e-12,
            "сегмент #{idx} длиннее лимита: {}",
            seg.extents().z
        );
        assert_near(seg.extents().x, 0.2, 1e-15, "riser x")?;
        assert_near(seg.extents().y, 0.2, 1e-15, "riser y")?;
        if idx > 0 {
            assert_near(
                segments[idx - 1].max().z,
                seg.min().z,
                1e-12,
                "adjacent z seam",
            )?;
        }
        covered = covered.union(seg);
    }
    assert_vec_near(covered.min(), riser.min(), 1e-12, "covered min")?;
    assert_vec_near(covered.max(), riser.max(), 1e-12, "covered max")?;

    // Горизонтальная труба `55 м` вдоль оси `X` должна нарезаться на `6` сегментов (`<= 10 м`).
    let horiz_pipe = Aabb3::try_new(DVec3::ZERO, DVec3::new(55.0, 0.15, 0.15))?;
    let x_segments = horiz_pipe.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(x_segments.len(), 6);
    for seg in &x_segments {
        assert!(seg.extents().x <= MAX_SEGMENT_LEN_M + 1e-12);
    }
    Ok(())
}

/// Проверяет, что куб `15×15×15`, плита `20×20×0.2` и короткий стояк `8 м` НЕ нарезаются.
#[test]
fn aabb3_split_long_axis_cube_and_slab_not_split() -> TestResult {
    let cube = Aabb3::try_new(DVec3::ZERO, DVec3::splat(15.0))?;
    let cube_segs = cube.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(cube_segs, vec![cube]);

    let slab = Aabb3::try_new(DVec3::ZERO, DVec3::new(20.0, 20.0, 0.2))?;
    let slab_segs = slab.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(slab_segs, vec![slab]);

    let short_riser = Aabb3::try_new(DVec3::ZERO, DVec3::new(0.2, 0.2, 8.0))?;
    let short_segs = short_riser.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(short_segs, vec![short_riser]);
    Ok(())
}

/// Проверяет упор 1000-метровой трубы в лимит `max_segments = 64` и отказ на битых аргументах.
#[test]
fn aabb3_split_long_axis_1000m_pipe_caps_at_max_segments_64() -> TestResult {
    let long_pipe = Aabb3::try_new(DVec3::ZERO, DVec3::new(0.3, 1_000.0, 0.3))?;
    let segments = long_pipe.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(segments.len(), MAX_SEGMENTS_PER_ENTITY);

    // Первый и последний сегменты обязаны точно совпадать с концами исходной трубы.
    assert_near(segments[0].min().y, 0.0, 1e-12, "start y")?;
    let last_seg = segments
        .last()
        .ok_or("список сегментов не может быть пустым")?;
    assert_near(last_seg.max().y, 1_000.0, 1e-12, "end y")?;

    // Некорректные параметры нарезки отклоняются.
    assert_invalid_geometry(long_pipe.split_long_axis(0.0, 64), "zero max_len")?;
    assert_invalid_geometry(long_pipe.split_long_axis(-5.0, 64), "neg max_len")?;
    assert_invalid_geometry(long_pipe.split_long_axis(f64::NAN, 64), "NaN max_len")?;
    assert_invalid_geometry(long_pipe.split_long_axis(f64::INFINITY, 64), "Inf max_len")?;
    assert_invalid_geometry(long_pipe.split_long_axis(10.0, 0), "zero max_segments")?;
    Ok(())
}

/// Проверяет `serde_json` round-trip и отклонение битого JSON с `min > max` для `Aabb3`.
#[test]
fn aabb3_serde_json_valid_roundtrip_and_rejects_inverted_min_max() -> TestResult {
    let original = Aabb3::try_new(DVec3::new(-3.5, 1.25, 0.0), DVec3::new(7.5, 4.75, 12.0))?;
    let encoded = serde_json::to_string(&original)?;
    let decoded: Aabb3 = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, original);

    // Битые JSON-объекты с `min > max` по осям `X`, `Y`, `Z` обязаны отклоняться.
    for broken_json in [
        r#"{"min":[5.0,0.0,0.0],"max":[1.0,2.0,3.0]}"#,
        r#"{"min":[0.0,5.0,0.0],"max":[1.0,2.0,3.0]}"#,
        r#"{"min":[0.0,0.0,5.0],"max":[1.0,2.0,3.0]}"#,
    ] {
        let parsed = serde_json::from_str::<Aabb3>(broken_json);
        assert!(
            parsed.is_err(),
            "битый JSON {broken_json} обязан отклоняться десериализатором Aabb3"
        );
    }
    Ok(())
}

// =================================================================================================
// 2. AnalyticPrimitive: Cylinder (плоские торцы), Cuboid, world_aabb, валидация и serde_json
// =================================================================================================

/// Проверяет, что `AnalyticPrimitive::Cylinder` имеет плоские торцы (в отличие от `Capsule`!).
#[test]
fn analytic_cylinder_has_flat_caps_unlike_capsule() -> TestResult {
    let half_height = 2.0;
    let radius = 1.0;
    let cyl = AnalyticPrimitive::try_cylinder(half_height, radius)?;
    let pose = DPose3::IDENTITY;

    // Точки строго за плоскими торцами по оси `±Y` обязаны быть СНАРУЖИ (у `Capsule` были бы внутри!).
    let above_cap = DVec3::new(0.0, half_height + 0.01, 0.0);
    let below_cap = DVec3::new(0.0, -(half_height + 0.01), 0.0);
    assert!(!cyl.contains_world_point(&pose, above_cap));
    assert!(!cyl.contains_world_point(&pose, below_cap));
    assert_near(
        cyl.surface_distance_to_world_point(&pose, above_cap),
        0.01,
        1e-12,
        "distance above flat cap",
    )?;

    // Угловые точки `(radius * 0.99, ±half_height * 0.99)` у кромки плоского торца обязаны быть ВНУТРИ!
    let top_corner = DVec3::new(radius * 0.99, half_height * 0.99, 0.0);
    let bot_corner = DVec3::new(radius * 0.99, -half_height * 0.99, 0.0);
    let diag_corner = DVec3::new(
        radius * 0.99 / SQRT_2,
        half_height * 0.99,
        radius * 0.99 / SQRT_2,
    );
    assert!(cyl.contains_world_point(&pose, top_corner));
    assert!(cyl.contains_world_point(&pose, bot_corner));
    assert!(cyl.contains_world_point(&pose, diag_corner));

    // Точка снаружи боковой цилиндрической стенки.
    let outside_side = DVec3::new(radius + 0.01, 0.0, 0.0);
    assert!(!cyl.contains_world_point(&pose, outside_side));
    assert_near(
        cyl.surface_distance_to_world_point(&pose, outside_side),
        0.01,
        1e-12,
        "distance outside cylinder side",
    )?;
    Ok(())
}

/// Проверяет плоские торцы `Cylinder` при повороте оси `Y -> Z` (вертикальный стояк в `Z-up`).
#[test]
fn analytic_cylinder_rotated_and_translated_flat_caps() -> TestResult {
    let half_height = 1.5;
    let radius = 0.4;
    let cyl = AnalyticPrimitive::try_cylinder(half_height, radius)?;
    let origin = DVec3::new(10.0, -4.0, 3.0);
    let pose = DPose3::from_parts(origin, DQuat::from_rotation_x(FRAC_PI_2));

    // После поворота на +90° вокруг `X` локальная ось `+Y` переходит в мировую ось `+Z`.
    assert!(!cyl.contains_world_point(&pose, origin + DVec3::new(0.0, 0.0, half_height + 0.01)));
    assert!(cyl.contains_world_point(
        &pose,
        origin + DVec3::new(radius * 0.99, 0.0, half_height * 0.99)
    ));
    assert!(cyl.contains_world_point(
        &pose,
        origin + DVec3::new(0.0, -radius * 0.99, -half_height * 0.99)
    ));
    Ok(())
}

/// Проверяет, что `Cylinder::world_aabb` под наклоном 45° строго теснее грубой сферы и охватывает весь цилиндр.
#[test]
fn analytic_cylinder_world_aabb_tilted_45_deg_tighter_than_sphere() -> TestResult {
    let half_height = 2.0;
    let radius = 0.5;
    let cyl = AnalyticPrimitive::try_cylinder(half_height, radius)?;
    let center = DVec3::new(10.0, -5.0, 3.0);
    let pose = DPose3::from_parts(center, DQuat::from_rotation_z(FRAC_PI_4));

    let aabb = cyl.world_aabb(&pose)?;
    let half_ext = aabb.extents() * 0.5;

    // Грубая ограничивающая сфера имеет радиус `sqrt(h^2 + r^2) ≈ 2.06155 м`.
    let sphere_radius = half_height.hypot(radius);
    assert!(half_ext.x < sphere_radius - 0.2);
    assert!(half_ext.y < sphere_radius - 0.2);
    assert!(half_ext.z < sphere_radius - 1.5);

    // Сверяемся с точной аналитической проекцией: `sx = sy = (h + r) / sqrt(2)`, `sz = r`.
    let expected_xy = (half_height + radius) / SQRT_2;
    assert_near(half_ext.x, expected_xy, 1e-12, "tilted cylinder half_x")?;
    assert_near(half_ext.y, expected_xy, 1e-12, "tilted cylinder half_y")?;
    assert_near(half_ext.z, radius, 1e-12, "tilted cylinder half_z")?;

    // Все точки на окружностях обоих плоских торцов обязаны лежать внутри `world_aabb`.
    let steps = 64_u32;
    let mut sample_min = DVec3::splat(f64::INFINITY);
    let mut sample_max = DVec3::splat(f64::NEG_INFINITY);
    for sign in [-1.0_f64, 1.0_f64] {
        for idx in 0_u32..steps {
            let theta = TAU * f64::from(idx) / f64::from(steps);
            let local_pt = DVec3::new(
                radius * theta.cos(),
                sign * half_height,
                radius * theta.sin(),
            );
            let world_pt = pose.transform_point(local_pt);
            assert!(world_pt.x >= aabb.min().x - 1e-12 && world_pt.x <= aabb.max().x + 1e-12);
            assert!(world_pt.y >= aabb.min().y - 1e-12 && world_pt.y <= aabb.max().y + 1e-12);
            assert!(world_pt.z >= aabb.min().z - 1e-12 && world_pt.z <= aabb.max().z + 1e-12);
            sample_min = sample_min.min(world_pt);
            sample_max = sample_max.max(world_pt);
        }
    }
    // Границы `world_aabb` тесно прилегают к реальному облаку точек торцов.
    assert_vec_near(sample_min, aabb.min(), 1e-2, "tight min bound")?;
    assert_vec_near(sample_max, aabb.max(), 1e-2, "tight max bound")?;
    Ok(())
}

/// Проверяет `Cuboid::contains_world_point` и `surface_distance_to_world_point` в единичной позе.
#[test]
fn analytic_cuboid_contains_and_surface_distance_identity() -> TestResult {
    let cuboid = AnalyticPrimitive::try_cuboid(DVec3::new(2.0, 3.0, 4.0))?;
    let pose = DPose3::IDENTITY;

    assert!(cuboid.contains_world_point(&pose, DVec3::ZERO));
    assert!(cuboid.contains_world_point(&pose, DVec3::new(1.99, -2.99, 3.99)));
    assert!(!cuboid.contains_world_point(&pose, DVec3::new(2.01, 0.0, 0.0)));
    assert!(!cuboid.contains_world_point(&pose, DVec3::new(f64::NAN, 0.0, 0.0)));

    // Снаружи напротив грани `x = 2` и напротив ребра `(dx = 3, dy = 4, dz = 0)`.
    assert_near(
        cuboid.surface_distance_to_world_point(&pose, DVec3::new(5.0, 0.0, 0.0)),
        3.0,
        1e-12,
        "outside face",
    )?;
    assert_near(
        cuboid.surface_distance_to_world_point(&pose, DVec3::new(5.0, 7.0, 4.0)),
        5.0,
        1e-12,
        "outside edge",
    )?;
    // Изнутри (`project_point(..., false)` проецирует на ближайшую грань `x = ±2`).
    assert_near(
        cuboid.surface_distance_to_world_point(&pose, DVec3::new(1.5, 0.0, 0.0)),
        0.5,
        1e-12,
        "inside to nearest face",
    )?;
    assert_near(
        cuboid.surface_distance_to_world_point(&pose, DVec3::ZERO),
        2.0,
        1e-12,
        "center to nearest face",
    )?;
    Ok(())
}

/// Проверяет `Cuboid::contains_world_point` и `surface_distance_to_world_point` под произвольным `3D`-поворотом.
#[test]
fn analytic_cuboid_rotated_contains_and_surface_distance() -> TestResult {
    let cuboid = AnalyticPrimitive::try_cuboid(DVec3::new(1.5, 0.5, 2.5))?;
    let rot = DQuat::from_euler(EulerRot::ZYX, 0.7, -0.4, 1.1).normalize();
    let pose = DPose3::from_parts(DVec3::new(-7.0, 12.0, 3.5), rot);

    // Внутренняя и внешняя точки, построенные в локальном базисе кубоида.
    let inside_world = pose.transform_point(DVec3::new(1.4, -0.45, 2.4));
    let outside_world = pose.transform_point(DVec3::new(1.5 + 0.75, 0.0, 0.0));
    let corner_outside = pose.transform_point(DVec3::new(1.5 + 3.0, 0.5 + 4.0, 2.5));

    assert!(cuboid.contains_world_point(&pose, inside_world));
    assert!(!cuboid.contains_world_point(&pose, outside_world));
    assert_near(
        cuboid.surface_distance_to_world_point(&pose, outside_world),
        0.75,
        1e-12,
        "rotated face gap",
    )?;
    assert_near(
        cuboid.surface_distance_to_world_point(&pose, corner_outside),
        5.0,
        1e-12,
        "rotated edge gap",
    )?;
    Ok(())
}

/// Проверяет, что `Cuboid::world_aabb` под произвольным поворотом совпадает с `Aabb3` его 8 вершин.
#[test]
fn analytic_cuboid_world_aabb_under_arbitrary_rotation() -> TestResult {
    let he = DVec3::new(1.2, 2.4, 0.8);
    let cuboid = AnalyticPrimitive::try_cuboid(he)?;
    let rot = DQuat::from_euler(EulerRot::ZYX, 0.95, 0.62, -1.25).normalize();
    let pose = DPose3::from_parts(DVec3::new(4.0, -3.0, 9.0), rot);

    let world_box = cuboid.world_aabb(&pose)?;
    let mut corners = Vec::with_capacity(8);
    for sx in [-1.0_f64, 1.0_f64] {
        for sy in [-1.0_f64, 1.0_f64] {
            for sz in [-1.0_f64, 1.0_f64] {
                corners.push(pose.transform_point(DVec3::new(sx * he.x, sy * he.y, sz * he.z)));
            }
        }
    }
    let exact_from_corners = Aabb3::from_points(&corners)?;
    assert_vec_near(world_box.min(), exact_from_corners.min(), 1e-12, "min")?;
    assert_vec_near(world_box.max(), exact_from_corners.max(), 1e-12, "max")?;
    Ok(())
}

/// Проверяет отказ `try_cylinder`/`try_cuboid` на `<= 0`/`NaN`/`Inf` и отказ `world_aabb` на неконечной позе.
#[test]
fn analytic_try_cylinder_and_try_cuboid_reject_non_positive_and_non_finite() -> TestResult {
    for bad in [0.0, -0.0, -0.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_invalid_geometry(AnalyticPrimitive::try_cylinder(bad, 1.0), "bad half_height")?;
        assert_invalid_geometry(AnalyticPrimitive::try_cylinder(1.0, bad), "bad radius")?;
        assert_invalid_geometry(
            AnalyticPrimitive::try_cuboid(DVec3::new(bad, 1.0, 1.0)),
            "bad he.x",
        )?;
        assert_invalid_geometry(
            AnalyticPrimitive::try_cuboid(DVec3::new(1.0, bad, 1.0)),
            "bad he.y",
        )?;
        assert_invalid_geometry(
            AnalyticPrimitive::try_cuboid(DVec3::new(1.0, 1.0, bad)),
            "bad he.z",
        )?;
    }

    let cyl = AnalyticPrimitive::try_cylinder(1.0, 0.5)?;
    let nan_pose = DPose3::from_translation(DVec3::new(f64::NAN, 0.0, 0.0));
    assert_invalid_geometry(cyl.world_aabb(&nan_pose), "non-finite pose in world_aabb")?;
    assert!(!cyl.contains_world_point(&nan_pose, DVec3::ZERO));
    Ok(())
}

/// Проверяет геттеры, конвертацию в `parry3d-f64`, `local_aabb` и `sample_world_points`.
#[test]
fn analytic_accessors_local_aabb_and_sample_points() -> TestResult {
    let cyl = AnalyticPrimitive::try_cylinder(2.0, 0.5)?;
    let (cyl_h, cyl_r) = cyl
        .as_cylinder()
        .ok_or("ожидался AnalyticPrimitive::Cylinder")?;
    assert_near(cyl_h, 2.0, 1e-15, "cylinder half_height")?;
    assert_near(cyl_r, 0.5, 1e-15, "cylinder radius")?;
    assert_eq!(cyl.as_cuboid(), None);
    assert!(cyl.to_parry_cylinder().is_some());
    assert!(cyl.to_parry_cuboid().is_none());
    assert_vec_near(
        cyl.local_aabb().extents(),
        DVec3::new(1.0, 4.0, 1.0),
        1e-15,
        "cyl local_aabb",
    )?;

    let cub = AnalyticPrimitive::try_cuboid(DVec3::new(1.0, 2.0, 3.0))?;
    let cub_he = cub
        .as_cuboid()
        .ok_or("ожидался AnalyticPrimitive::Cuboid")?;
    assert_vec_near(
        cub_he,
        DVec3::new(1.0, 2.0, 3.0),
        1e-15,
        "cuboid half_extents",
    )?;
    assert_eq!(cub.as_cylinder(), None);
    assert!(cub.to_parry_cuboid().is_some());
    assert!(cub.to_parry_cylinder().is_none());
    assert_vec_near(
        cub.local_aabb().extents(),
        DVec3::new(2.0, 4.0, 6.0),
        1e-15,
        "cub local_aabb",
    )?;

    // Все репрезентативные точки `sample_world_points` лежат строго внутри своего примитива.
    let pose = DPose3::from_parts(
        DVec3::new(3.0, -2.0, 5.0),
        DQuat::from_rotation_y(0.6).normalize(),
    );
    let cyl_pts = cyl.sample_world_points(&pose);
    assert_eq!(cyl_pts.len(), 3);
    assert!(
        cyl_pts
            .iter()
            .all(|&pt| cyl.contains_world_point(&pose, pt))
    );

    let cub_pts = cub.sample_world_points(&pose);
    assert_eq!(cub_pts.len(), 7);
    assert!(
        cub_pts
            .iter()
            .all(|&pt| cub.contains_world_point(&pose, pt))
    );
    Ok(())
}

/// Проверяет `serde_json` round-trip и валидирующую десериализацию `AnalyticPrimitive`.
#[test]
fn analytic_serde_json_valid_roundtrip_and_rejects_invalid() -> TestResult {
    let cyl = AnalyticPrimitive::try_cylinder(1.75, 0.25)?;
    let cyl_json = serde_json::to_string(&cyl)?;
    let cyl_dec: AnalyticPrimitive = serde_json::from_str(&cyl_json)?;
    assert_eq!(cyl_dec, cyl);

    let cub = AnalyticPrimitive::try_cuboid(DVec3::new(0.5, 1.5, 2.5))?;
    let cub_json = serde_json::to_string(&cub)?;
    let cub_dec: AnalyticPrimitive = serde_json::from_str(&cub_json)?;
    assert_eq!(cub_dec, cub);

    // Невалидные параметры `<= 0` обязаны отклоняться при десериализации из JSON.
    for broken_json in [
        r#"{"Cylinder":{"half_height":0.0,"radius":1.0}}"#,
        r#"{"Cylinder":{"half_height":1.0,"radius":-0.25}}"#,
        r#"{"Cuboid":{"half_extents":[1.0,0.0,1.0]}}"#,
        r#"{"Cuboid":{"half_extents":[1.0,1.0,-2.0]}}"#,
    ] {
        let parsed = serde_json::from_str::<AnalyticPrimitive>(broken_json);
        assert!(
            parsed.is_err(),
            "битый JSON {broken_json} обязан отклоняться десериализатором AnalyticPrimitive"
        );
    }
    Ok(())
}

// =================================================================================================
// 3. compute_shard_rtc: GeoreferencedWorld, LocalRelative и отказы на неконечных входах
// =================================================================================================

/// Проверяет `compute_shard_rtc` в режиме `GeoreferencedWorld` на госкоординатах `(500_000, 6_000_000, 150)`.
#[test]
fn compute_shard_rtc_georeferenced_world_state_coords() -> TestResult {
    let local_offset = DVec3::new(12.5, -4.25, 0.5);
    let rtc = compute_shard_rtc(
        STATE_ORIGIN,
        local_offset,
        ShardCoordMode::GeoreferencedWorld,
    )?;
    let expected_rtc = DVec3::new(499_987.5, 6_000_004.25, 149.5);
    assert_vec_near(rtc, expected_rtc, 1e-12, "georeferenced rtc")?;

    // Перевод мировой точки из госкоординат `p_fed = p_ifc - rtc` сохраняет субмикронную точность.
    let p_ifc = STATE_ORIGIN + DVec3::new(3.125, -7.5, 2.25);
    let p_fed = p_ifc - rtc;
    let expected_fed = local_offset + DVec3::new(3.125, -7.5, 2.25);
    assert_vec_near(p_fed, expected_fed, 1e-9, "p_fed from state coords")?;
    Ok(())
}

/// Проверяет `compute_shard_rtc` в режиме `LocalRelative` (`rtc = -local_origin_offset`).
#[test]
fn compute_shard_rtc_local_relative_ignores_federation_origin() -> TestResult {
    let local_offset = DVec3::new(10.0, 20.0, -3.5);
    let rtc = compute_shard_rtc(STATE_ORIGIN, local_offset, ShardCoordMode::LocalRelative)?;
    assert_vec_near(rtc, -local_offset, 1e-15, "local relative rtc")?;

    // В локальном шарде `p_fed = p_ifc - rtc = p_ifc + local_origin_offset`.
    let p_ifc = DVec3::new(1.5, 2.5, 3.5);
    assert_vec_near(p_ifc - rtc, p_ifc + local_offset, 1e-15, "local p_fed")?;
    Ok(())
}

/// Проверяет отказ `compute_shard_rtc` на `NaN`, `+Inf` и `-Inf` в обоих режимах.
#[test]
fn compute_shard_rtc_rejects_non_finite_inputs() -> TestResult {
    for mode in [
        ShardCoordMode::GeoreferencedWorld,
        ShardCoordMode::LocalRelative,
    ] {
        assert_invalid_geometry(
            compute_shard_rtc(DVec3::new(f64::NAN, 0.0, 0.0), DVec3::ZERO, mode),
            "NaN origin",
        )?;
        assert_invalid_geometry(
            compute_shard_rtc(DVec3::new(0.0, f64::INFINITY, 0.0), DVec3::ZERO, mode),
            "+Inf origin",
        )?;
        assert_invalid_geometry(
            compute_shard_rtc(STATE_ORIGIN, DVec3::new(0.0, 0.0, f64::NAN), mode),
            "NaN offset",
        )?;
        assert_invalid_geometry(
            compute_shard_rtc(STATE_ORIGIN, DVec3::new(f64::NEG_INFINITY, 0.0, 0.0), mode),
            "-Inf offset",
        )?;
    }
    Ok(())
}

/// Проверяет отказ `compute_shard_rtc` при арифметическом переполнении `federation_origin - offset`.
#[test]
fn compute_shard_rtc_rejects_overflow_difference() -> TestResult {
    let huge_pos = DVec3::new(f64::MAX, 0.0, 0.0);
    let huge_neg = DVec3::new(-f64::MAX, 0.0, 0.0);
    assert_invalid_geometry(
        compute_shard_rtc(huge_pos, huge_neg, ShardCoordMode::GeoreferencedWorld),
        "overflow rtc",
    )?;
    Ok(())
}

// =================================================================================================
// 4. Footprint2D и i_overlay 9 (i64): невыпуклая Г-комната, атриум, дистанции и лимиты
// =================================================================================================

/// Проверяет точную невыпуклую проекцию `3D` Г-образной комнаты (`area ≈ 3.0 м²`, не `convex hull`!).
#[test]
fn footprint_l_shaped_room_projection_non_convex_area_and_cutout() -> TestResult {
    let (vertices, indices) = make_l_prism_mesh(0.0, 3.0);
    let footprints = project_trimesh_footprint(&vertices, &indices, &DPose3::IDENTITY)?;
    assert_eq!(footprints.len(), 1);

    let l_room = &footprints[0];
    assert_eq!(l_room.holes().len(), 0);
    // Площадь буквы `Г` равна `3.0 м²` (у `convex hull` было бы `3.5 м²`, у `AABB` — `4.0 м²`).
    assert_near(l_room.area(), 3.0, 1e-6, "L-room area")?;

    // Точки внутри обоих плеч `Г`-буквы принадлежат проекции, а точка в вырезе `(1.5, 1.5)` — снаружи!
    assert!(l_room.contains_point_2d([0.5, 0.5]));
    assert!(l_room.contains_point_2d([1.5, 0.5]));
    assert!(l_room.contains_point_2d([0.5, 1.5]));
    assert!(!l_room.contains_point_2d([1.5, 1.5]));

    // Прямоугольник `[1.2, 1.8]^2` в вырезе не пересекает Г-комнату и отстоит ровно на `0.2 м`.
    let cutout_rect = make_rect_footprint(1.2, 1.2, 1.8, 1.8)?;
    let inter_area = overlay_intersection_area(
        std::slice::from_ref(l_room),
        std::slice::from_ref(&cutout_rect),
    )?;
    assert_near(inter_area, 0.0, 1e-12, "cutout intersection area")?;

    let dist = horizontal_footprint_distance(l_room, &cutout_rect)?;
    assert!(dist > 0.0, "ожидалась строго положительная дистанция");
    assert_near(dist, 0.2, 1e-6, "cutout horizontal distance")?;
    Ok(())
}

/// Проверяет частичное перекрытие Г-комнаты и инвариантность площади при повороте `3D`-призмы вокруг `Z`.
#[test]
fn footprint_l_shaped_room_partial_overlap_and_rotated_projection() -> TestResult {
    let (vertices, indices) = make_l_prism_mesh(0.0, 3.0);
    let footprints = project_trimesh_footprint(&vertices, &indices, &DPose3::IDENTITY)?;
    let l_room = footprints.first().ok_or("ожидался контур Г-комнаты")?;

    // Квадрат `[0.5, 1.5]^2` перекрывает три четверти своей площади (`0.75 м²`, без выреза `[1, 1.5]^2`).
    let overlapping_sq = make_rect_footprint(0.5, 0.5, 1.5, 1.5)?;
    let area = overlay_intersection_area(
        std::slice::from_ref(l_room),
        std::slice::from_ref(&overlapping_sq),
    )?;
    assert_near(area, 0.75, 1e-6, "partial L-room overlap")?;
    assert_near(
        horizontal_footprint_distance(l_room, &overlapping_sq)?,
        0.0,
        1e-12,
        "overlapping distance",
    )?;

    // Поворот призмы на произвольный угол вокруг `Z` и сдвиг сохраняют невыпуклую площадь `3.0 м²`.
    let rotated_pose = DPose3::from_parts(
        DVec3::new(100.0, -50.0, 12.0),
        DQuat::from_rotation_z(37.0_f64.to_radians()),
    );
    let rotated_fps = project_trimesh_footprint(&vertices, &indices, &rotated_pose)?;
    assert_eq!(rotated_fps.len(), 1);
    assert_near(rotated_fps[0].area(), 3.0, 1e-5, "rotated L-room area")?;
    Ok(())
}

/// Проверяет отбрасывание чисто вертикальных граней и обработку ошибок в `project_trimesh_footprint`.
#[test]
fn footprint_project_vertical_only_mesh_and_error_cases() -> TestResult {
    // Два треугольника строго вертикальной стены в плоскости `y = 0` (`n.z == 0`).
    let wall_verts = vec![
        DVec3::new(0.0, 0.0, 0.0),
        DVec3::new(4.0, 0.0, 0.0),
        DVec3::new(4.0, 0.0, 3.0),
        DVec3::new(0.0, 0.0, 3.0),
    ];
    let wall_tris = vec![[0, 1, 2], [0, 2, 3]];
    let projected = project_trimesh_footprint(&wall_verts, &wall_tris, &DPose3::IDENTITY)?;
    assert_eq!(projected.len(), 0);

    // Неконечная поза и выход индекса за границы вершин.
    let nan_pose = DPose3::from_translation(DVec3::new(f64::NAN, 0.0, 0.0));
    assert_invalid_geometry(
        project_trimesh_footprint(&wall_verts, &wall_tris, &nan_pose),
        "non-finite pose",
    )?;
    assert_invalid_geometry(
        project_trimesh_footprint(&wall_verts, &[[0, 1, 99]], &DPose3::IDENTITY),
        "out-of-bounds vertex index",
    )?;
    Ok(())
}

/// Проверяет полигон с отверстием-атриумом (`holes`): площадь, `contains_point_2d`, `overlay` и дистанцию.
#[test]
fn footprint_polygon_with_atrium_hole_area_containment_and_distance() -> TestResult {
    // Внешний контур `[0, 10]^2` (CCW) и внутренний атриум `[3, 7]^2` (CW).
    let outer = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
    let hole = vec![[3.0, 3.0], [3.0, 7.0], [7.0, 7.0], [7.0, 3.0]];
    let atrium_floor = Footprint2D::try_new(outer, vec![hole])?;

    assert_near(atrium_floor.area(), 84.0, 1e-12, "floor minus atrium")?;
    assert!(atrium_floor.contains_point_2d([1.0, 1.0]));
    assert!(!atrium_floor.contains_point_2d([5.0, 5.0]));
    assert!(!atrium_floor.contains_point_2d([12.0, 5.0]));

    // Квадрат `[4, 6]^2` целиком внутри пустого атриума не пересекает пол и отстоит от кромки на `1.0 м`.
    let inside_atrium = make_rect_footprint(4.0, 4.0, 6.0, 6.0)?;
    let zero_overlap = overlay_intersection_area(
        std::slice::from_ref(&atrium_floor),
        std::slice::from_ref(&inside_atrium),
    )?;
    assert_near(zero_overlap, 0.0, 1e-12, "inside atrium overlap")?;
    assert_near(
        horizontal_footprint_distance(&atrium_floor, &inside_atrium)?,
        1.0,
        1e-6,
        "distance to atrium wall",
    )?;

    // Полоса `[2, 8] × [4, 6]` пересекает обе стороны вокруг атриума: `6*2 - 4*2 = 4.0 м²`.
    let strip = make_rect_footprint(2.0, 4.0, 8.0, 6.0)?;
    let strip_area = overlay_intersection_area(
        std::slice::from_ref(&atrium_floor),
        std::slice::from_ref(&strip),
    )?;
    assert_near(strip_area, 4.0, 1e-6, "strip crossing atrium")?;
    Ok(())
}

/// Проверяет `horizontal_footprint_distance` для разнесённых по оси и диагонали контуров.
#[test]
fn footprint_horizontal_distance_separated_axis_and_diagonal() -> TestResult {
    let rect_a = make_rect_footprint(0.0, 0.0, 2.0, 2.0)?;
    let rect_axis = make_rect_footprint(5.0, 0.0, 7.0, 2.0)?;
    assert_near(
        horizontal_footprint_distance(&rect_a, &rect_axis)?,
        3.0,
        1e-12,
        "axis separation",
    )?;
    assert_near(
        horizontal_footprint_distance(&rect_axis, &rect_a)?,
        3.0,
        1e-12,
        "axis symmetry",
    )?;

    // Диагональное смещение `(dx = 3, dy = 4)` даёт `5.0 м`.
    let rect_diag = make_rect_footprint(5.0, 6.0, 6.0, 7.0)?;
    assert_near(
        horizontal_footprint_distance(&rect_a, &rect_diag)?,
        5.0,
        1e-12,
        "diagonal separation",
    )?;
    Ok(())
}

/// Проверяет `horizontal_footprint_distance == 0.0` при касании, вложенности и крестообразном наложении.
#[test]
fn footprint_horizontal_distance_touching_edge_vertex_and_nested() -> TestResult {
    let base = make_rect_footprint(0.0, 0.0, 2.0, 2.0)?;
    let edge_touch = make_rect_footprint(2.0, 0.0, 4.0, 2.0)?;
    let vertex_touch = make_rect_footprint(2.0, 2.0, 4.0, 4.0)?;
    let nested = make_rect_footprint(0.4, 0.4, 1.6, 1.6)?;

    assert_near(
        horizontal_footprint_distance(&base, &edge_touch)?,
        0.0,
        1e-12,
        "edge touch",
    )?;
    assert_near(
        horizontal_footprint_distance(&base, &vertex_touch)?,
        0.0,
        1e-12,
        "vertex touch",
    )?;
    assert_near(
        horizontal_footprint_distance(&base, &nested)?,
        0.0,
        1e-12,
        "nested",
    )?;
    assert_near(
        horizontal_footprint_distance(&nested, &base)?,
        0.0,
        1e-12,
        "nested reversed",
    )?;

    // Крестообразное наложение: ни одна вершина одного прямоугольника не лежит внутри другого!
    let horiz_bar = make_rect_footprint(-3.0, -1.0, 3.0, 1.0)?;
    let vert_bar = make_rect_footprint(-1.0, -3.0, 1.0, 3.0)?;
    let cross_area = overlay_intersection_area(
        std::slice::from_ref(&horiz_bar),
        std::slice::from_ref(&vert_bar),
    )?;
    assert_near(cross_area, 4.0, 1e-6, "cross overlap area")?;
    assert_near(
        horizontal_footprint_distance(&horiz_bar, &vert_bar)?,
        0.0,
        1e-12,
        "cross overlap distance",
    )?;
    Ok(())
}

/// Проверяет `Footprint2D::from_aabb`, `bounds_2d`, знаковую площадь `contour_signed_area` и пустые срезы.
#[test]
fn footprint_from_aabb_bounds_2d_and_contour_signed_area() -> TestResult {
    let aabb = Aabb3::try_new(DVec3::new(-2.0, 1.0, 0.0), DVec3::new(3.0, 5.0, 10.0))?;
    let fp = Footprint2D::from_aabb(&aabb);
    assert_near(fp.area(), 20.0, 1e-12, "from_aabb area")?;
    let (b_min, b_max) = fp.bounds_2d();
    assert_near(b_min[0], -2.0, 1e-15, "bounds min x")?;
    assert_near(b_min[1], 1.0, 1e-15, "bounds min y")?;
    assert_near(b_max[0], 3.0, 1e-15, "bounds max x")?;
    assert_near(b_max[1], 5.0, 1e-15, "bounds max y")?;

    // Знаковая площадь: `CCW > 0`, `CW < 0`, менее 3 вершин -> `0.0`.
    let ccw = [[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]];
    let cw = [[0.0, 0.0], [0.0, 3.0], [4.0, 3.0], [4.0, 0.0]];
    assert_near(contour_signed_area(&ccw), 12.0, 1e-12, "CCW area")?;
    assert_near(contour_signed_area(&cw), -12.0, 1e-12, "CW area")?;
    assert_near(
        contour_signed_area(&[[0.0, 0.0], [1.0, 1.0]]),
        0.0,
        1e-15,
        "degenerate ring",
    )?;
    assert_near(
        overlay_intersection_area(&[], std::slice::from_ref(&fp))?,
        0.0,
        1e-15,
        "empty subj",
    )?;
    Ok(())
}

/// Проверяет отказ `Footprint2D::try_new` при числе вершин `< 3` и неконечных координатах.
#[test]
fn footprint_try_new_rejects_too_few_vertices_and_non_finite() -> TestResult {
    assert_invalid_geometry(
        Footprint2D::try_new(vec![[0.0, 0.0], [1.0, 0.0]], Vec::new()),
        "outer < 3 vertices",
    )?;
    assert_invalid_geometry(
        Footprint2D::try_new(
            vec![[0.0, 0.0], [5.0, 0.0], [5.0, 5.0]],
            vec![vec![[1.0, 1.0], [2.0, 1.0]]],
        ),
        "hole < 3 vertices",
    )?;
    assert_invalid_geometry(
        Footprint2D::try_new(vec![[0.0, 0.0], [f64::NAN, 0.0], [1.0, 1.0]], Vec::new()),
        "NaN in outer",
    )?;
    assert_invalid_geometry(
        Footprint2D::try_new(
            vec![[0.0, 0.0], [5.0, 0.0], [5.0, 5.0]],
            vec![vec![[1.0, 1.0], [2.0, f64::INFINITY], [1.0, 2.0]]],
        ),
        "Inf in hole",
    )?;
    Ok(())
}

/// Проверяет соблюдение лимита вершин `MAX_FOOTPRINT_VERTICES` (вкл. суммарно внешний контур + дыры).
#[test]
fn footprint_try_new_enforces_max_footprint_vertices_limit() -> TestResult {
    let max_u32 = u32::try_from(MAX_FOOTPRINT_VERTICES)?;
    let exact_ring = make_regular_polygon(max_u32, 10.0);
    let ok_fp = Footprint2D::try_new(exact_ring, Vec::new())?;
    assert_eq!(ok_fp.outer().len(), MAX_FOOTPRINT_VERTICES);

    // Превышение на 1 вершину во внешнем контуре -> `GeoError::BudgetExceeded`.
    let too_many_outer = make_regular_polygon(max_u32 + 1, 10.0);
    assert!(matches!(
        Footprint2D::try_new(too_many_outer, Vec::new()),
        Err(GeoError::BudgetExceeded(_))
    ));

    // Внешний контур и дыра по отдельности ниже лимита, но суммарно `> MAX_FOOTPRINT_VERTICES`.
    let outer_part = make_regular_polygon(max_u32 - 2, 10.0);
    let hole_part = vec![[1.0, 1.0], [1.0, 2.0], [2.0, 2.0]];
    assert!(matches!(
        Footprint2D::try_new(outer_part, vec![hole_part]),
        Err(GeoError::BudgetExceeded(_))
    ));
    Ok(())
}

// =================================================================================================
// 5. gwn.rs: замкнутый/вывернутый/дырявый меш, triangle soup, компоненты, 4 пары и глубина
// =================================================================================================

/// Проверяет `winding_number_point` и `classify_gwn` на замкнутом кубе (внутри `≈ 1.0`, снаружи `≈ 0.0`).
#[test]
fn gwn_closed_cube_inside_and_outside_points() -> TestResult {
    let (verts, tris) = make_box_mesh(DVec3::splat(-1.0), DVec3::splat(1.0));

    for inside_pt in [
        DVec3::ZERO,
        DVec3::new(0.7, -0.4, 0.85),
        DVec3::new(-0.99, 0.99, -0.99),
    ] {
        let gwn_val = winding_number_point(inside_pt, &verts, &tris);
        assert_near(gwn_val, 1.0, 1e-12, "inside closed cube")?;
        assert_eq!(
            classify_gwn(winding_number_eval(inside_pt, &verts, &tris)),
            GwnClass::Inside
        );
    }

    for outside_pt in [
        DVec3::new(3.0, 0.0, 0.0),
        DVec3::new(1.001, 0.0, 0.0),
        DVec3::new(-2.5, 4.0, -1.5),
    ] {
        let gwn_val = winding_number_point(outside_pt, &verts, &tris);
        assert_near(gwn_val, 0.0, 1e-12, "outside closed cube")?;
        assert_eq!(
            classify_gwn(winding_number_eval(outside_pt, &verts, &tris)),
            GwnClass::Outside
        );
    }
    Ok(())
}

/// Проверяет `GwnEval::OnSurface` и `GwnClass::IndeterminateBand` на грани, ребре, вершине и в `5e-10 м`.
#[test]
fn gwn_closed_cube_face_edge_vertex_on_surface() -> TestResult {
    let (verts, tris) = make_box_mesh(DVec3::splat(-1.0), DVec3::splat(1.0));

    let boundary_points = [
        ("face", DVec3::new(1.0, 0.25, -0.3)),
        ("edge", DVec3::new(1.0, 1.0, 0.1)),
        ("vertex", DVec3::new(1.0, 1.0, 1.0)),
        ("within 1e-9 eps", DVec3::new(1.0 + 5e-10, 0.0, 0.0)),
    ];
    for (label, pt) in boundary_points {
        let eval = winding_number_eval(pt, &verts, &tris);
        assert_eq!(
            eval,
            GwnEval::OnSurface,
            "точка '{label}' обязана давать GwnEval::OnSurface"
        );
        assert_eq!(classify_gwn(eval), GwnClass::IndeterminateBand);
        assert_near(winding_number_point(pt, &verts, &tris), 0.5, 1e-15, label)?;
    }
    Ok(())
}

/// Проверяет `Fail-Closed` обработку неконечных точек/вершин и выхода индекса за границы в `GWN`.
#[test]
fn gwn_non_finite_and_out_of_range_inputs_classify_indeterminate() {
    let (verts, tris) = make_box_mesh(DVec3::splat(-1.0), DVec3::splat(1.0));

    for bad_pt in [
        DVec3::new(f64::NAN, 0.0, 0.0),
        DVec3::new(0.0, f64::INFINITY, 0.0),
    ] {
        let eval = winding_number_eval(bad_pt, &verts, &tris);
        assert_eq!(classify_gwn(eval), GwnClass::IndeterminateBand);
    }

    // Некорректный индекс треугольника и неконечная вершина меша.
    assert_eq!(
        classify_gwn(winding_number_eval(DVec3::ZERO, &verts, &[[0, 1, 99]])),
        GwnClass::IndeterminateBand
    );
    let mut bad_verts = verts;
    bad_verts[0] = DVec3::new(f64::NAN, 0.0, 0.0);
    assert_eq!(
        classify_gwn(winding_number_eval(DVec3::ZERO, &bad_verts, &tris)),
        GwnClass::IndeterminateBand
    );
}

/// Проверяет точные границы классификации `GWN_INSIDE_THRESHOLD (0.75)` и `GWN_OUTSIDE_THRESHOLD (0.25)`.
#[test]
fn gwn_classify_threshold_boundaries() {
    assert_eq!(
        classify_gwn(GwnEval::Value(GWN_INSIDE_THRESHOLD)),
        GwnClass::Inside
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(-GWN_INSIDE_THRESHOLD)),
        GwnClass::Inside
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(GWN_OUTSIDE_THRESHOLD)),
        GwnClass::Outside
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(-GWN_OUTSIDE_THRESHOLD)),
        GwnClass::Outside
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(0.26)),
        GwnClass::IndeterminateBand
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(-0.5)),
        GwnClass::IndeterminateBand
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(0.74)),
        GwnClass::IndeterminateBand
    );
    assert_eq!(
        classify_gwn(GwnEval::OnSurface),
        GwnClass::IndeterminateBand
    );
    assert_eq!(
        classify_gwn(GwnEval::Value(f64::NAN)),
        GwnClass::IndeterminateBand
    );
}

/// Проверяет куб с вывернутыми нормалями: внутри `w ≈ -1.0`, но `classify_gwn` и `check_hollow_containment` дают `Inside`/`Exact(true)`.
#[test]
fn gwn_inverted_normals_cube_gives_minus_one_and_classifies_inside() -> TestResult {
    let (verts, tris) = make_box_mesh(DVec3::splat(-2.0), DVec3::splat(2.0));
    let inverted_tris = invert_winding(&tris);

    let gwn_center = winding_number_point(DVec3::ZERO, &verts, &inverted_tris);
    assert_near(gwn_center, -1.0, 1e-12, "inverted cube center GWN")?;
    assert_eq!(
        classify_gwn(winding_number_eval(DVec3::ZERO, &verts, &inverted_tris)),
        GwnClass::Inside
    );
    assert_near(
        winding_number_point(DVec3::new(5.0, 0.0, 0.0), &verts, &inverted_tris),
        0.0,
        1e-12,
        "inverted cube outside GWN",
    )?;

    // Вложенный куб внутри меша с вывернутыми нормалями всё равно детектируется как `Exact(true)`.
    let samples = extract_component_samples(&verts, &inverted_tris)?;
    let inverted_outer = BlasMesh::try_from_parts(0.0, verts, inverted_tris, samples)?;
    let inner_box = make_box_blas(DVec3::splat(-0.5), DVec3::splat(0.5))?;
    let contained = check_hollow_containment(
        HollowShape::Mesh(&inverted_outer),
        &DPose3::IDENTITY,
        HollowShape::Mesh(&inner_box),
        &DPose3::IDENTITY,
    );
    assert_eq!(contained, GeoResult::Exact(true));
    Ok(())
}

/// Проверяет дырявый куб без 1 верхней грани: точка возле дыры попадает в `0.25 < |w| < 0.75` -> `AmbiguousWindingNumber`.
#[test]
fn gwn_leaky_mesh_missing_one_face_triggers_indeterminate_band() -> TestResult {
    let (verts, mut tris) = make_box_mesh(DVec3::splat(-2.0), DVec3::splat(2.0));
    // Удаляем 2 треугольника верхней грани `+Z` (первые два треугольника в `make_box_mesh`).
    tris.drain(0..2);

    // В центре отсутствующей грани `(0, 0, 2)` расстояние до оставшихся 5 граней равно `2 м`, а `w == 0.5`.
    let hole_center = DVec3::new(0.0, 0.0, 2.0);
    let w_at_hole = winding_number_point(hole_center, &verts, &tris);
    assert!(
        w_at_hole.abs() > GWN_OUTSIDE_THRESHOLD && w_at_hole.abs() < GWN_INSIDE_THRESHOLD,
        "ожидалось 0.25 < |w| < 0.75 в проёме, получено {w_at_hole}"
    );
    assert_near(w_at_hole, 0.5, 1e-12, "exact 0.5 in center of missing face")?;
    assert_eq!(
        classify_gwn(winding_number_eval(hole_center, &verts, &tris)),
        GwnClass::IndeterminateBand
    );

    // Точка чуть глубже внутрь от дыры `(0, 0, 1.8)` также лежит в неопределённой полосе.
    let near_hole = DVec3::new(0.0, 0.0, 1.8);
    assert_eq!(
        classify_gwn(winding_number_eval(near_hole, &verts, &tris)),
        GwnClass::IndeterminateBand
    );

    // Проверочный куб с опорной вершиной ровно в центре дыры `(0, 0, 2)` даёт `Fail-Closed Indeterminate`.
    let samples = extract_component_samples(&verts, &tris)?;
    let leaky_wall = BlasMesh::try_from_parts(0.0, verts, tris, samples)?;
    let probe_cube = make_box_blas(DVec3::new(0.0, 0.0, 2.0), DVec3::new(0.1, 0.1, 2.1))?;
    let res = check_hollow_containment(
        HollowShape::Mesh(&leaky_wall),
        &DPose3::IDENTITY,
        HollowShape::Mesh(&probe_cube),
        &DPose3::IDENTITY,
    );
    assert_eq!(
        res,
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    );
    Ok(())
}

/// Проверяет дырявый куб без 2 граней (`+Z` и `-Z`): в центре `w ≈ 2/3` -> `AmbiguousWindingNumber`.
#[test]
fn gwn_leaky_mesh_missing_two_faces_triggers_indeterminate_band() -> TestResult {
    let (verts, mut tris) = make_box_mesh(DVec3::splat(-2.0), DVec3::splat(2.0));
    // Удаляем 4 треугольника верхней (`+Z`) и нижней (`-Z`) граней.
    tris.drain(0..4);

    // В центре открытой квадратной трубы из 4 граней телесный угол равен `4/6 = 2/3 ≈ 0.6667`.
    let w_center = winding_number_point(DVec3::ZERO, &verts, &tris);
    assert_near(w_center, 2.0 / 3.0, 1e-12, "two missing faces center GWN")?;
    assert_eq!(
        classify_gwn(winding_number_eval(DVec3::ZERO, &verts, &tris)),
        GwnClass::IndeterminateBand
    );

    let samples = extract_component_samples(&verts, &tris)?;
    let open_tube = BlasMesh::try_from_parts(0.0, verts, tris, samples)?;
    let inner_probe = make_box_blas(DVec3::ZERO, DVec3::splat(0.1))?;
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&open_tube),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&inner_probe),
            &DPose3::IDENTITY,
        ),
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    );

    // То же самое для `Mesh × Analytic` с малым `Cuboid` в центре открытой трубы.
    let small_cuboid = AnalyticPrimitive::try_cuboid(DVec3::splat(0.05))?;
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&open_tube),
            &DPose3::IDENTITY,
            HollowShape::Analytic(small_cuboid),
            &DPose3::IDENTITY,
        ),
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    );
    Ok(())
}

/// Проверяет сваривание несварного `triangle soup` (36 отдельных вершин для 12 треугольников куба) в 1 компоненту.
#[test]
fn gwn_unwelded_triangle_soup_welds_into_single_component() -> TestResult {
    let (welded_verts, welded_tris) = make_box_mesh(DVec3::splat(-1.0), DVec3::splat(1.0));
    let mut soup_verts = Vec::with_capacity(36);
    let mut soup_tris = Vec::with_capacity(12);
    for (tri_idx, &[i0, i1, i2]) in welded_tris.iter().enumerate() {
        let base = u32::try_from(tri_idx)? * 3;
        // Добавляем микронный дрейф `2e-7 м` (< полшага сетки `5e-7 м`), как в грязных экспортёрах IFC.
        let jitter = if tri_idx.is_multiple_of(2) {
            2e-7
        } else {
            -2e-7
        };
        for raw in [i0, i1, i2] {
            let v = welded_verts[usize::try_from(raw)?];
            soup_verts.push(v + DVec3::splat(jitter));
        }
        soup_tris.push([base, base + 1, base + 2]);
    }
    assert_eq!(soup_verts.len(), 36);
    assert_eq!(soup_tris.len(), 12);

    let samples = extract_component_samples(&soup_verts, &soup_tris)?;
    assert_eq!(
        samples.len(),
        1,
        "несварной triangle soup одного куба обязан свариться ровно в 1 компоненту"
    );

    // Значение `GWN` на несварном супе совпадает с индексированным кубом.
    let w_soup = winding_number_point(DVec3::new(0.2, -0.3, 0.4), &soup_verts, &soup_tris);
    assert_near(w_soup, 1.0, 1e-6, "triangle soup inside GWN")?;
    Ok(())
}

/// Проверяет 2-компонентный меш с `AABB.center` в пустоте между кубами, когда один из кубов внутри стены `TriMesh`.
#[test]
fn gwn_disconnected_two_component_mesh_detects_containment_despite_empty_aabb_center() -> TestResult
{
    // Два разнесённых куба в одном `BlasMesh`: `[-11..-9]` и `[9..11]`; `AABB.center == (0, 0, 0)` в пустоте!
    let (verts_left, tris_left) =
        make_box_mesh(DVec3::new(-11.0, -1.0, -1.0), DVec3::new(-9.0, 1.0, 1.0));
    let (verts_right, tris_right) =
        make_box_mesh(DVec3::new(9.0, -1.0, -1.0), DVec3::new(11.0, 1.0, 1.0));

    let shift_idx = u32::try_from(verts_left.len())?;
    let mut combined_verts = verts_left;
    combined_verts.extend(verts_right);
    let mut combined_tris = tris_left;
    for [i0, i1, i2] in tris_right {
        combined_tris.push([i0 + shift_idx, i1 + shift_idx, i2 + shift_idx]);
    }

    let samples = extract_component_samples(&combined_verts, &combined_tris)?;
    assert_eq!(samples.len(), 2);
    let two_cubes = BlasMesh::try_from_parts(0.0, combined_verts, combined_tris, samples)?;
    assert_vec_near(
        two_cubes.local_aabb().center(),
        DVec3::ZERO,
        1e-12,
        "AABB center in empty gap",
    )?;

    // Большая стена охватывает ТОЛЬКО правый куб `[9..11]`; центр `(0, 0, 0)` строго снаружи стены!
    let wall = make_box_blas(DVec3::new(5.0, -5.0, -5.0), DVec3::new(15.0, 5.0, 5.0))?;
    assert_eq!(
        classify_gwn(winding_number_eval(
            two_cubes.local_aabb().center(),
            wall.vertices(),
            wall.indices(),
        )),
        GwnClass::Outside
    );

    // Показываем проблему полого `TriMesh` в `parry3d-f64`: для вложенного куба `distance > 0`!
    let raw_dist = parry_distance(
        &DPose3::IDENTITY,
        wall.trimesh(),
        &DPose3::IDENTITY,
        two_cubes.trimesh(),
    )
    .map_err(|err| format!("parry3d distance failed: {err:?}"))?
    .distance;
    assert!(
        raw_dist > 3.0,
        "parry3d обязан видеть полый TriMesh с зазором > 3 м, получено {raw_dist}"
    );

    // `check_hollow_containment` по реальным вершинам обеих компонент уверенно находит вложенность!
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&wall),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&two_cubes),
            &DPose3::IDENTITY,
        ),
        GeoResult::Exact(true)
    );
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&two_cubes),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&wall),
            &DPose3::IDENTITY,
        ),
        GeoResult::Exact(true)
    );
    Ok(())
}

/// Проверяет переполнение `MAX_COMPONENTS_PER_MESH` (`4_097` несвязных треугольников) и точный лимит `4_096`.
#[test]
fn gwn_extract_component_samples_overflow_and_exact_limit() -> TestResult {
    let max_u32 = u32::try_from(MAX_COMPONENTS_PER_MESH)?;

    // Превышение лимита на 1 (`4_097` несвязных треугольников) -> `MeshTooManyComponents`.
    let (over_verts, over_tris) = make_disconnected_triangles(max_u32 + 1);
    let over_res = extract_component_samples(&over_verts, &over_tris);
    assert!(
        matches!(
            over_res,
            Err(GeoError::MeshTooManyComponents {
                actual: 4_097,
                max: MAX_COMPONENTS_PER_MESH
            })
        ),
        "ожидалась ошибка MeshTooManyComponents {{ actual: 4097, max: 4096 }}, получено {over_res:?}"
    );

    // Граничное число ровно `4_096` компонент принимается успешно.
    let (ok_verts, ok_tris) = make_disconnected_triangles(max_u32);
    let ok_samples = extract_component_samples(&ok_verts, &ok_tris)?;
    assert_eq!(ok_samples.len(), MAX_COMPONENTS_PER_MESH);

    // Пустые буферы, `NaN` и некорректный индекс отклоняются.
    assert_invalid_geometry(extract_component_samples(&[], &[]), "empty mesh")?;
    assert_invalid_geometry(
        extract_component_samples(
            &[DVec3::new(f64::NAN, 0.0, 0.0), DVec3::X, DVec3::Y],
            &[[0, 1, 2]],
        ),
        "NaN vertex",
    )?;
    assert_invalid_geometry(
        extract_component_samples(&[DVec3::ZERO, DVec3::X, DVec3::Y], &[[0, 1, 7]]),
        "index out of bounds",
    )?;
    Ok(())
}

/// Проверяет комбинацию `Mesh × Mesh` в `check_hollow_containment` (в обе стороны и разнесённые).
#[test]
fn gwn_check_hollow_containment_mesh_mesh_both_directions_and_disjoint() -> TestResult {
    let big = make_box_blas(DVec3::splat(-3.0), DVec3::splat(3.0))?;
    let small = make_box_blas(DVec3::splat(-0.5), DVec3::splat(0.5))?;
    let pose_common = DPose3::from_parts(
        DVec3::new(10.0, -5.0, 2.0),
        DQuat::from_rotation_y(0.7).normalize(),
    );
    let pose_far = DPose3::from_translation(DVec3::new(30.0, 0.0, 0.0));

    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&big),
            &pose_common,
            HollowShape::Mesh(&small),
            &pose_common,
        ),
        GeoResult::Exact(true)
    );
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&small),
            &pose_common,
            HollowShape::Mesh(&big),
            &pose_common,
        ),
        GeoResult::Exact(true)
    );
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&big),
            &pose_common,
            HollowShape::Mesh(&small),
            &pose_far,
        ),
        GeoResult::Exact(false)
    );
    Ok(())
}

/// Проверяет комбинацию `Mesh × Analytic` в `check_hollow_containment` (в обе стороны и разнесённые).
#[test]
fn gwn_check_hollow_containment_mesh_analytic_both_directions_and_disjoint() -> TestResult {
    let big_mesh = make_box_blas(DVec3::splat(-3.0), DVec3::splat(3.0))?;
    let small_mesh = make_box_blas(DVec3::splat(-0.4), DVec3::splat(0.4))?;
    let small_cyl = AnalyticPrimitive::try_cylinder(0.5, 0.3)?;
    let big_cyl = AnalyticPrimitive::try_cylinder(4.0, 3.0)?;
    let far_pose = DPose3::from_translation(DVec3::new(20.0, 0.0, 0.0));

    // Малый `Cylinder` внутри большого `Mesh`.
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&big_mesh),
            &DPose3::IDENTITY,
            HollowShape::Analytic(small_cyl),
            &DPose3::IDENTITY,
        ),
        GeoResult::Exact(true)
    );
    // Малый `Mesh` внутри большого `Cylinder`.
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&small_mesh),
            &DPose3::IDENTITY,
            HollowShape::Analytic(big_cyl),
            &DPose3::IDENTITY,
        ),
        GeoResult::Exact(true)
    );
    // Разнесённая пара.
    assert_eq!(
        check_hollow_containment(
            HollowShape::Mesh(&big_mesh),
            &DPose3::IDENTITY,
            HollowShape::Analytic(small_cyl),
            &far_pose,
        ),
        GeoResult::Exact(false)
    );
    Ok(())
}

/// Проверяет комбинацию `Analytic × Mesh` в `check_hollow_containment` (в обе стороны и разнесённые).
#[test]
fn gwn_check_hollow_containment_analytic_mesh_both_directions_and_disjoint() -> TestResult {
    let big_cub = AnalyticPrimitive::try_cuboid(DVec3::splat(4.0))?;
    let small_cub = AnalyticPrimitive::try_cuboid(DVec3::splat(0.5))?;
    let big_mesh = make_box_blas(DVec3::splat(-3.0), DVec3::splat(3.0))?;
    let small_mesh = make_box_blas(DVec3::splat(-0.4), DVec3::splat(0.4))?;
    let far_pose = DPose3::from_translation(DVec3::new(-15.0, 0.0, 0.0));

    // Малый `Mesh` внутри большого `Cuboid`.
    assert_eq!(
        check_hollow_containment(
            HollowShape::Analytic(big_cub),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&small_mesh),
            &DPose3::IDENTITY,
        ),
        GeoResult::Exact(true)
    );
    // Малый `Cuboid` внутри большого `Mesh`.
    assert_eq!(
        check_hollow_containment(
            HollowShape::Analytic(small_cub),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&big_mesh),
            &DPose3::IDENTITY,
        ),
        GeoResult::Exact(true)
    );
    // Разнесённая пара.
    assert_eq!(
        check_hollow_containment(
            HollowShape::Analytic(big_cub),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&small_mesh),
            &far_pose,
        ),
        GeoResult::Exact(false)
    );
    Ok(())
}

/// Проверяет комбинацию `Analytic × Analytic` (`Cylinder`/`Cuboid`, обе стороны и разнесённые).
#[test]
fn gwn_check_hollow_containment_analytic_analytic_all_pairs_and_disjoint() -> TestResult {
    let big_cub = AnalyticPrimitive::try_cuboid(DVec3::splat(4.0))?;
    let small_cub = AnalyticPrimitive::try_cuboid(DVec3::splat(0.5))?;
    let big_cyl = AnalyticPrimitive::try_cylinder(4.0, 4.0)?;
    let small_cyl = AnalyticPrimitive::try_cylinder(0.5, 0.3)?;
    let far_pose = DPose3::from_translation(DVec3::new(0.0, 25.0, 0.0));

    // Все 4 вложенные пары (`Cylinder`/`Cuboid` в обе стороны).
    for (shape_a, shape_b) in [
        (big_cub, small_cyl),
        (small_cyl, big_cub),
        (big_cyl, small_cub),
        (small_cub, big_cyl),
        (big_cyl, small_cyl),
        (big_cub, small_cub),
    ] {
        assert_eq!(
            check_hollow_containment(
                HollowShape::Analytic(shape_a),
                &DPose3::IDENTITY,
                HollowShape::Analytic(shape_b),
                &DPose3::IDENTITY,
            ),
            GeoResult::Exact(true)
        );
    }

    assert_eq!(
        check_hollow_containment(
            HollowShape::Analytic(big_cub),
            &DPose3::IDENTITY,
            HollowShape::Analytic(small_cyl),
            &far_pose,
        ),
        GeoResult::Exact(false)
    );
    Ok(())
}

/// Проверяет возврат `Indeterminate(NonFiniteInput)` при неконечной позе в `check_hollow_containment`.
#[test]
fn gwn_check_hollow_containment_non_finite_pose_returns_indeterminate() -> TestResult {
    let cub = AnalyticPrimitive::try_cuboid(DVec3::ONE)?;
    let nan_pose = DPose3::from_translation(DVec3::new(0.0, f64::NAN, 0.0));

    assert_eq!(
        check_hollow_containment(
            HollowShape::Analytic(cub),
            &nan_pose,
            HollowShape::Analytic(cub),
            &DPose3::IDENTITY,
        ),
        GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
    );
    assert_eq!(
        check_hollow_containment(
            HollowShape::Analytic(cub),
            &DPose3::IDENTITY,
            HollowShape::Analytic(cub),
            &nan_pose,
        ),
        GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
    );
    Ok(())
}

/// Проверяет положительную нижнюю оценку глубины для куба `TriMesh`, целиком вложенного в полый `TriMesh`.
#[test]
fn gwn_volumetric_penetration_cube_inside_hollow_trimesh() -> TestResult {
    let outer_wall = make_box_blas(DVec3::splat(-2.0), DVec3::splat(2.0))?;
    let inner_cube = make_box_blas(DVec3::splat(-0.5), DVec3::splat(0.5))?;

    let depth = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&outer_wall),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&inner_cube),
            &DPose3::IDENTITY,
            0.0,
        ),
        "cube inside hollow trimesh",
    )?;
    assert!(
        depth >= 0.9,
        "глубина вложенного куба обязана быть >= 0.9 м, получено {depth}"
    );
    assert_near(depth, 2.0, 1e-9, "center depth inside [-2,2]^3")?;
    Ok(())
}

/// Проверяет положительную нижнюю оценку глубины для `AnalyticPrimitive::Cylinder` внутри полого `TriMesh`.
#[test]
fn gwn_volumetric_penetration_cylinder_inside_hollow_trimesh() -> TestResult {
    let outer_wall = make_box_blas(DVec3::splat(-2.0), DVec3::splat(2.0))?;
    let inner_cyl = AnalyticPrimitive::try_cylinder(0.6, 0.4)?;

    let depth = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&outer_wall),
            &DPose3::IDENTITY,
            HollowShape::Analytic(inner_cyl),
            &DPose3::IDENTITY,
            0.0,
        ),
        "cylinder inside hollow trimesh",
    )?;
    assert!(
        depth >= 0.9,
        "глубина вложенного цилиндра обязана быть >= 0.9 м, получено {depth}"
    );
    assert_near(depth, 2.0, 1e-9, "cylinder center depth inside [-2,2]^3")?;
    Ok(())
}

/// Проверяет сквозную коллизию «балка насквозь через стену» (`TriMesh × TriMesh`), где НИ ОДНА вершина не внутри другого тела.
#[test]
fn gwn_volumetric_penetration_beam_through_wall_no_vertex_inside() -> TestResult {
    let beam = make_box_blas(DVec3::new(-5.0, -0.1, -0.1), DVec3::new(5.0, 0.1, 0.1))?;
    let wall = make_box_blas(DVec3::new(-0.2, -2.0, -2.0), DVec3::new(0.2, 2.0, 2.0))?;

    // Сначала доказываем, что НИ ОДНА вершина бруса не внутри стены и НИ ОДНА вершина стены не внутри бруса.
    for &vert in beam.vertices() {
        assert_eq!(
            classify_gwn(winding_number_eval(vert, wall.vertices(), wall.indices())),
            GwnClass::Outside,
            "вершина бруса {vert} не должна лежать внутри стены"
        );
    }
    for &vert in wall.vertices() {
        assert_eq!(
            classify_gwn(winding_number_eval(vert, beam.vertices(), beam.indices())),
            GwnClass::Outside,
            "вершина стены {vert} не должна лежать внутри бруса"
        );
    }

    let depth = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&beam),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&wall),
            &DPose3::IDENTITY,
            0.0,
        ),
        "beam piercing wall",
    )?;
    assert!(
        depth >= 0.08,
        "сквозная балка обязана давать глубину >= 0.08 м, получено {depth}"
    );

    // Дополнительно проверяем смещённую нецентральную сквозную балку через ту же стену.
    let offset_beam = make_box_blas(DVec3::new(-5.0, 0.6, -0.6), DVec3::new(5.0, 0.8, -0.4))?;
    let offset_depth = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&offset_beam),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&wall),
            &DPose3::IDENTITY,
            0.0,
        ),
        "offset beam piercing wall",
    )?;
    assert!(
        offset_depth >= 0.08,
        "смещённая сквозная балка обязана давать глубину >= 0.08 м, получено {offset_depth}"
    );
    Ok(())
}

/// Проверяет сопряжение двух кубов по общей грани (`OnSurface`) с `contact_pen_m = 0.0` -> `Exact(0.0)`, НЕ `Indeterminate`!
#[test]
fn gwn_volumetric_penetration_shared_face_on_surface_returns_exact_zero() -> TestResult {
    let left_cube = make_box_blas(DVec3::new(0.0, 0.0, 0.0), DVec3::new(2.0, 2.0, 2.0))?;
    let right_cube = make_box_blas(DVec3::new(2.0, 0.0, 0.0), DVec3::new(4.0, 2.0, 2.0))?;

    let result = volumetric_penetration_lower_bound(
        HollowShape::Mesh(&left_cube),
        &DPose3::IDENTITY,
        HollowShape::Mesh(&right_cube),
        &DPose3::IDENTITY,
        0.0,
    );
    let depth = expect_exact(result, "shared face must return Exact(0.0)")?;
    assert_near(depth, 0.0, 1e-15, "shared face penetration depth")?;
    Ok(())
}

/// Проверяет разнесённые формы, нижнюю границу `contact_pen_m`, неконечные входы и дырявый меш в `volumetric_penetration_lower_bound`.
#[test]
fn gwn_volumetric_penetration_disjoint_contact_floor_and_errors() -> TestResult {
    let box_a = make_box_blas(DVec3::ZERO, DVec3::ONE)?;
    let box_b = make_box_blas(DVec3::new(5.0, 0.0, 0.0), DVec3::new(6.0, 1.0, 1.0))?;

    // Для разнесённых тел возвращается `Exact(contact_pen_m)`.
    let disjoint_zero = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&box_a),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&box_b),
            &DPose3::IDENTITY,
            0.0,
        ),
        "disjoint zero",
    )?;
    assert_near(disjoint_zero, 0.0, 1e-15, "disjoint zero")?;

    let disjoint_floor = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&box_a),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&box_b),
            &DPose3::IDENTITY,
            0.05,
        ),
        "disjoint contact floor",
    )?;
    assert_near(disjoint_floor, 0.05, 1e-15, "contact_pen_m floor")?;

    // Некорректные входы (`contact_pen_m < 0`, `NaN`, неконечная поза) -> `NonFiniteInput`.
    assert_eq!(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&box_a),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&box_b),
            &DPose3::IDENTITY,
            -0.01,
        ),
        GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
    );
    assert_eq!(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&box_a),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&box_b),
            &DPose3::IDENTITY,
            f64::NAN,
        ),
        GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
    );
    let nan_pose = DPose3::from_translation(DVec3::new(f64::INFINITY, 0.0, 0.0));
    assert_eq!(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&box_a),
            &nan_pose,
            HollowShape::Mesh(&box_b),
            &DPose3::IDENTITY,
            0.0,
        ),
        GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
    );

    // Дырявый меш без 2 граней и малый куб в центре: все пробы в `(0.25, 0.75)` -> `AmbiguousWindingNumber`.
    let (verts, mut tris) = make_box_mesh(DVec3::splat(-2.0), DVec3::splat(2.0));
    tris.drain(0..4);
    let samples = extract_component_samples(&verts, &tris)?;
    let leaky = BlasMesh::try_from_parts(0.0, verts, tris, samples)?;
    let tiny = make_box_blas(DVec3::splat(-0.05), DVec3::splat(0.05))?;
    assert_eq!(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&leaky),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&tiny),
            &DPose3::IDENTITY,
            0.0,
        ),
        GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
    );
    Ok(())
}

// =================================================================================================
// 6. proptest! (256 кейсов): SO(3)-инвариантность (< 1e-6 м) и сдвиг на госкоординаты через RTC
// =================================================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Свойство: `winding_number_point` инвариантно (`|Δ| < 1e-6`) к `SO(3)`-вращению, сдвигу и `RTC` на госкоординатах.
    #[test]
    fn prop_winding_number_so3_and_state_coords_invariance(
        rot in arb_so3_quat(),
        shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
        inside_mode in any::<bool>(),
        ux in -0.8_f64..=0.8_f64,
        uy in -0.8_f64..=0.8_f64,
        uz in -0.8_f64..=0.8_f64,
    ) {
        let (verts, tris) = make_box_mesh(
            DVec3::new(-1.5, -1.0, -0.8),
            DVec3::new(1.5, 1.0, 0.8),
        );
        // Точка строго внутри `[-1.2,1.2]×[-0.8,0.8]×[-0.64,0.64]` либо строго снаружи (`x >= 2.2`).
        let probe = if inside_mode {
            DVec3::new(ux * 1.5, uy, uz * 0.8)
        } else {
            DVec3::new(2.2 + ux.abs() * 3.0, uy * 2.0, uz * 2.0)
        };
        let w_ref = winding_number_point(probe, &verts, &tris);

        let rigid = DPose3::from_parts(shift, rot);
        let verts_transformed: Vec<DVec3> = verts
            .iter()
            .map(|&v| transform_point_via_state_rtc(v, rigid, shard_offset))
            .collect::<Result<_, _>>()
            .map_err(prop_err)?;
        let probe_transformed =
            transform_point_via_state_rtc(probe, rigid, shard_offset).map_err(prop_err)?;
        let w_rot = winding_number_point(probe_transformed, &verts_transformed, &tris);

        let delta = (w_rot - w_ref).abs();
        prop_assert!(
            delta < 1e-6,
            "GWN нарушил SO(3)+RTC инвариантность: ref={w_ref}, rot={w_rot}, |Δ|={delta}"
        );
    }

    /// Свойство: `check_hollow_containment` инвариантно к `SO(3)`-вращению, сдвигу и `RTC` для вложенных, разнесённых и дырявых форм.
    #[test]
    fn prop_check_hollow_containment_so3_and_state_coords_invariance(
        rot in arb_so3_quat(),
        shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
    ) {
        let rigid = DPose3::from_parts(shift, rot);
        let outer = make_box_blas(DVec3::splat(-2.5), DVec3::splat(2.5)).map_err(prop_err)?;
        let inner_mesh = make_box_blas(DVec3::splat(-0.4), DVec3::splat(0.4)).map_err(prop_err)?;
        let inner_cyl = AnalyticPrimitive::try_cylinder(0.5, 0.3).map_err(prop_err)?;

        let pose_origin = apply_rigid_and_state_rtc(DPose3::IDENTITY, rigid, shard_offset)
            .map_err(prop_err)?;
        let pose_disjoint = apply_rigid_and_state_rtc(
            DPose3::from_translation(DVec3::new(8.0, 0.0, 0.0)),
            rigid,
            shard_offset,
        )
        .map_err(prop_err)?;

        // Вложенные `Mesh × Mesh` и `Mesh × Cylinder` обязаны оставаться `Exact(true)`.
        prop_assert_eq!(
            check_hollow_containment(
                HollowShape::Mesh(&outer),
                &pose_origin,
                HollowShape::Mesh(&inner_mesh),
                &pose_origin,
            ),
            GeoResult::Exact(true)
        );
        prop_assert_eq!(
            check_hollow_containment(
                HollowShape::Mesh(&outer),
                &pose_origin,
                HollowShape::Analytic(inner_cyl),
                &pose_origin,
            ),
            GeoResult::Exact(true)
        );
        // Разнесённая пара обязана оставаться `Exact(false)`.
        prop_assert_eq!(
            check_hollow_containment(
                HollowShape::Mesh(&outer),
                &pose_origin,
                HollowShape::Analytic(inner_cyl),
                &pose_disjoint,
            ),
            GeoResult::Exact(false)
        );

        // Дырявый меш без 2 граней и проба в центре обязаны стабильно давать `AmbiguousWindingNumber`.
        let (leaky_verts, mut leaky_tris) = make_box_mesh(DVec3::splat(-2.0), DVec3::splat(2.0));
        leaky_tris.drain(0..4);
        let leaky_samples =
            extract_component_samples(&leaky_verts, &leaky_tris).map_err(prop_err)?;
        let leaky_mesh = BlasMesh::try_from_parts(0.0, leaky_verts, leaky_tris, leaky_samples)
            .map_err(prop_err)?;
        let center_probe = make_box_blas(DVec3::ZERO, DVec3::splat(0.1)).map_err(prop_err)?;
        prop_assert_eq!(
            check_hollow_containment(
                HollowShape::Mesh(&leaky_mesh),
                &pose_origin,
                HollowShape::Mesh(&center_probe),
                &pose_origin,
            ),
            GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
        );
    }

    /// Свойство: `volumetric_penetration_lower_bound` для вложенного `TriMesh` внутри полого `TriMesh` `SO(3)+RTC`-инвариантна (`|Δ| < 1e-6 м`).
    #[test]
    fn prop_volumetric_penetration_mesh_in_mesh_so3_and_state_coords_invariance(
        rot in arb_so3_quat(),
        shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
        dx in -0.5_f64..=0.5_f64,
        dy in -0.5_f64..=0.5_f64,
        dz in -0.5_f64..=0.5_f64,
    ) {
        let outer = make_box_blas(DVec3::splat(-2.0), DVec3::splat(2.0)).map_err(prop_err)?;
        let inner = make_box_blas(DVec3::splat(-0.3), DVec3::splat(0.3)).map_err(prop_err)?;
        let inner_rel = DPose3::from_translation(DVec3::new(dx, dy, dz));

        let GeoResult::Exact(depth_ref) = volumetric_penetration_lower_bound(
            HollowShape::Mesh(&outer),
            &DPose3::IDENTITY,
            HollowShape::Mesh(&inner),
            &inner_rel,
            0.0,
        ) else {
            return Err(TestCaseError::fail("эталон обязан вернуть GeoResult::Exact"));
        };

        let rigid = DPose3::from_parts(shift, rot);
        let pose_outer = apply_rigid_and_state_rtc(DPose3::IDENTITY, rigid, shard_offset)
            .map_err(prop_err)?;
        let pose_inner =
            apply_rigid_and_state_rtc(inner_rel, rigid, shard_offset).map_err(prop_err)?;

        let GeoResult::Exact(depth_rot) = volumetric_penetration_lower_bound(
            HollowShape::Mesh(&outer),
            &pose_outer,
            HollowShape::Mesh(&inner),
            &pose_inner,
            0.0,
        ) else {
            return Err(TestCaseError::fail(
                "после SO(3)+RTC ожидался GeoResult::Exact",
            ));
        };

        let delta = (depth_rot - depth_ref).abs();
        prop_assert!(
            delta < 1e-6,
            "глубина Mesh×Mesh нарушила SO(3)+RTC инвариантность: ref={depth_ref}, rot={depth_rot}, |Δ|={delta}"
        );
        prop_assert!(depth_rot >= 0.9);
    }

    /// Свойство: `volumetric_penetration_lower_bound` для `Cylinder` внутри полого `TriMesh` `SO(3)+RTC`-инвариантна (`|Δ| < 1e-6 м`).
    #[test]
    fn prop_volumetric_penetration_cylinder_in_mesh_so3_and_state_coords_invariance(
        rot in arb_so3_quat(),
        cyl_local_rot in arb_so3_quat(),
        shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
    ) {
        let outer = make_box_blas(DVec3::splat(-2.0), DVec3::splat(2.0)).map_err(prop_err)?;
        let inner_cyl = AnalyticPrimitive::try_cylinder(0.5, 0.35).map_err(prop_err)?;
        let cyl_rel = DPose3::from_rotation(cyl_local_rot);

        let GeoResult::Exact(depth_ref) = volumetric_penetration_lower_bound(
            HollowShape::Mesh(&outer),
            &DPose3::IDENTITY,
            HollowShape::Analytic(inner_cyl),
            &cyl_rel,
            0.0,
        ) else {
            return Err(TestCaseError::fail("эталон Cylinder×Mesh обязан вернуть Exact"));
        };

        let rigid = DPose3::from_parts(shift, rot);
        let pose_outer = apply_rigid_and_state_rtc(DPose3::IDENTITY, rigid, shard_offset)
            .map_err(prop_err)?;
        let pose_cyl =
            apply_rigid_and_state_rtc(cyl_rel, rigid, shard_offset).map_err(prop_err)?;

        let GeoResult::Exact(depth_rot) = volumetric_penetration_lower_bound(
            HollowShape::Mesh(&outer),
            &pose_outer,
            HollowShape::Analytic(inner_cyl),
            &pose_cyl,
            0.0,
        ) else {
            return Err(TestCaseError::fail(
                "после SO(3)+RTC для Cylinder×Mesh ожидался Exact",
            ));
        };

        let delta = (depth_rot - depth_ref).abs();
        prop_assert!(
            delta < 1e-6,
            "глубина Cylinder×Mesh нарушила SO(3)+RTC инвариантность: ref={depth_ref}, rot={depth_rot}, |Δ|={delta}"
        );
    }

    /// Свойство: сквозная балка через стену (`TriMesh × TriMesh`) стабильно даёт глубину `>= 0.08 м` при любом `SO(3)+RTC`.
    #[test]
    fn prop_volumetric_penetration_through_beam_so3_and_state_coords_positive(
        rot in arb_so3_quat(),
        shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
    ) {
        let beam = make_box_blas(DVec3::new(-5.0, -0.1, -0.1), DVec3::new(5.0, 0.1, 0.1))
            .map_err(prop_err)?;
        let wall = make_box_blas(DVec3::new(-0.2, -2.0, -2.0), DVec3::new(0.2, 2.0, 2.0))
            .map_err(prop_err)?;

        let rigid = DPose3::from_parts(shift, rot);
        let pose = apply_rigid_and_state_rtc(DPose3::IDENTITY, rigid, shard_offset)
            .map_err(prop_err)?;

        let GeoResult::Exact(depth) = volumetric_penetration_lower_bound(
            HollowShape::Mesh(&beam),
            &pose,
            HollowShape::Mesh(&wall),
            &pose,
            0.0,
        ) else {
            return Err(TestCaseError::fail(
                "сквозная балка обязана вернуть GeoResult::Exact",
            ));
        };
        prop_assert!(
            depth >= 0.08,
            "глубина сквозной балки под SO(3)+RTC упала ниже 0.08 м: {depth}"
        );
    }

    /// Свойство: `parry3d_f64::query::distance` на `Cylinder × Cuboid` инвариантно (`|Δ| < 1e-6 м`) к `SO(3)` и `RTC`.
    #[test]
    fn prop_parry3d_distance_cylinder_cuboid_so3_and_state_coords_invariance(
        global_rot in arb_so3_quat(),
        cyl_rot in arb_so3_quat(),
        cub_rot in arb_so3_quat(),
        global_shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
        rel_x in -6.0_f64..=6.0_f64,
        rel_y in -6.0_f64..=6.0_f64,
        rel_z in -6.0_f64..=6.0_f64,
    ) {
        let cyl = ParryCylinder::new(1.2, 0.45);
        let cub = ParryCuboid::new(DVec3::new(0.8, 1.1, 0.6));

        let pose_cyl_ref = DPose3::from_rotation(cyl_rot);
        let pose_cub_ref = DPose3::from_parts(DVec3::new(rel_x, rel_y, rel_z), cub_rot);
        let dist_ref = parry_distance(&pose_cyl_ref, &cyl, &pose_cub_ref, &cub)
            .map_err(prop_dbg_err)?
            .distance;

        let rigid = DPose3::from_parts(global_shift, global_rot);
        let pose_cyl_rot = apply_rigid_and_state_rtc(pose_cyl_ref, rigid, shard_offset)
            .map_err(prop_err)?;
        let pose_cub_rot = apply_rigid_and_state_rtc(pose_cub_ref, rigid, shard_offset)
            .map_err(prop_err)?;
        let dist_rot = parry_distance(&pose_cyl_rot, &cyl, &pose_cub_rot, &cub)
            .map_err(prop_dbg_err)?
            .distance;

        let delta = (dist_rot - dist_ref).abs();
        prop_assert!(
            delta < 1e-6,
            "distance(Cylinder×Cuboid) нарушил SO(3)+RTC инвариантность: ref={dist_ref}, rot={dist_rot}, |Δ|={delta}"
        );
    }

    /// Свойство: `parry3d_f64::query::distance` на `TriMesh × Cylinder` инвариантно (`|Δ| < 1e-6 м`) к `SO(3)` и `RTC`.
    #[test]
    fn prop_parry3d_distance_trimesh_cylinder_so3_and_state_coords_invariance(
        global_rot in arb_so3_quat(),
        mesh_rot in arb_so3_quat(),
        cyl_rot in arb_so3_quat(),
        global_shift in arb_local_shift(),
        shard_offset in arb_shard_offset(),
        rel_x in -5.0_f64..=5.0_f64,
        rel_y in -5.0_f64..=5.0_f64,
        rel_z in -5.0_f64..=5.0_f64,
    ) {
        // Невыпуклая `3D`-призма в форме буквы `Г` проверяет `BVH` меша с реальной вогнутостью.
        let l_mesh = make_l_prism_blas(-1.0, 1.0).map_err(prop_err)?;
        let cyl = ParryCylinder::new(0.75, 0.3);

        let pose_mesh_ref = DPose3::from_rotation(mesh_rot);
        let pose_cyl_ref = DPose3::from_parts(DVec3::new(rel_x, rel_y, rel_z), cyl_rot);
        let dist_ref = parry_distance(&pose_mesh_ref, l_mesh.trimesh(), &pose_cyl_ref, &cyl)
            .map_err(prop_dbg_err)?
            .distance;

        let rigid = DPose3::from_parts(global_shift, global_rot);
        let pose_mesh_rot = apply_rigid_and_state_rtc(pose_mesh_ref, rigid, shard_offset)
            .map_err(prop_err)?;
        let pose_cyl_rot = apply_rigid_and_state_rtc(pose_cyl_ref, rigid, shard_offset)
            .map_err(prop_err)?;
        let dist_rot = parry_distance(&pose_mesh_rot, l_mesh.trimesh(), &pose_cyl_rot, &cyl)
            .map_err(prop_dbg_err)?
            .distance;

        let delta = (dist_rot - dist_ref).abs();
        prop_assert!(
            delta < 1e-6,
            "distance(TriMesh×Cylinder) нарушил SO(3)+RTC инвариантность: ref={dist_ref}, rot={dist_rot}, |Δ|={delta}"
        );
    }
}

// =================================================================================================
// 7. Регрессионные тесты Волны 1 ревью PR 3A-1 (ориентация, NonZero, позы, 0-ULP, serde, GWN)
// =================================================================================================

/// Кортеж вершин и треугольников синтетического меша в тестах.
type MeshGeometry = (Vec<DVec3>, Vec<[u32; 3]>);

/// Строит замкнутый подразделённый параллелепипед `[min, max]` с `divs` разбиениями на ребро (`6 * divs^2 + 2` вершин).
fn make_subdivided_box_mesh(
    min: DVec3,
    max: DVec3,
    divs: u32,
) -> Result<MeshGeometry, Box<dyn Error>> {
    let side = usize::try_from(divs)? + 1;
    let mut grid_idx: Vec<Option<u32>> = vec![None; side * side * side];
    let mut vertices = Vec::new();
    let denom = f64::from(divs);
    let span = max - min;

    // Нумеруем только поверхностные узлы сетки в детерминированном лексикографическом порядке.
    for ix in 0_u32..=divs {
        for iy in 0_u32..=divs {
            for iz in 0_u32..=divs {
                let on_boundary =
                    ix == 0 || ix == divs || iy == 0 || iy == divs || iz == 0 || iz == divs;
                if !on_boundary {
                    continue;
                }
                let idx = u32::try_from(vertices.len())?;
                let flat = (usize::try_from(ix)? * side + usize::try_from(iy)?) * side
                    + usize::try_from(iz)?;
                grid_idx[flat] = Some(idx);
                let frac = DVec3::new(
                    f64::from(ix) / denom,
                    f64::from(iy) / denom,
                    f64::from(iz) / denom,
                );
                vertices.push(min + span * frac);
            }
        }
    }

    let lookup = |(gx, gy, gz): (u32, u32, u32)| -> Result<u32, Box<dyn Error>> {
        let flat =
            (usize::try_from(gx)? * side + usize::try_from(gy)?) * side + usize::try_from(gz)?;
        grid_idx
            .get(flat)
            .copied()
            .flatten()
            .ok_or_else(|| "отсутствует поверхностная вершина подразделённой сетки".into())
    };

    let mut indices = Vec::with_capacity(usize::try_from(divs)? * usize::try_from(divs)? * 12);
    // Для каждой из 6 граней задаём обход `(u, v)` так, чтобы `u × v` смотрел наружу (`CCW`).
    let mut push_face = |coord: fn(u32, u32, u32) -> (u32, u32, u32)| -> TestResult {
        for u in 0_u32..divs {
            for v in 0_u32..divs {
                let v0 = lookup(coord(u, v, divs))?;
                let v1 = lookup(coord(u + 1, v, divs))?;
                let v2 = lookup(coord(u + 1, v + 1, divs))?;
                let v3 = lookup(coord(u, v + 1, divs))?;
                indices.push([v0, v1, v2]);
                indices.push([v0, v2, v3]);
            }
        }
        Ok(())
    };
    push_face(|u, v, d| (u, v, d))?;
    push_face(|u, v, _| (v, u, 0))?;
    push_face(|u, v, d| (d, u, v))?;
    push_face(|u, v, _| (0, v, u))?;
    push_face(|u, v, d| (v, d, u))?;
    push_face(|u, v, _| (u, 0, v))?;
    Ok((vertices, indices))
}

/// Проверяет, что все геометрические методы с невалидной позой `bad_pose` отрабатывают `Fail-Closed` без паник.
fn assert_invalid_pose_guards_fail_closed(
    bad_pose: &DPose3,
    mesh: &BlasMesh,
    prim: AnalyticPrimitive,
    label: &str,
) -> TestResult {
    // Все 4 метода `AnalyticPrimitive`: `world_aabb`, `contains`, `surface_distance`, `sample_world_points`.
    assert_invalid_geometry(prim.world_aabb(bad_pose), label)?;
    assert!(
        !prim.contains_world_point(bad_pose, DVec3::ZERO),
        "{label}: contains_world_point обязан возвращать false"
    );
    let surf_dist = prim.surface_distance_to_world_point(bad_pose, DVec3::ZERO);
    assert!(
        surf_dist.is_nan(),
        "{label}: surface_distance_to_world_point обязан возвращать NaN, получено {surf_dist}"
    );
    assert!(
        prim.sample_world_points(bad_pose).is_empty(),
        "{label}: sample_world_points обязан возвращать пустой вектор"
    );

    // `BlasMesh::world_aabb` и двусторонние GWN-проверки на обоих аргументах.
    assert_invalid_geometry(mesh.world_aabb(bad_pose), label)?;
    for (pa, pb) in [(bad_pose, &DPose3::IDENTITY), (&DPose3::IDENTITY, bad_pose)] {
        assert_eq!(
            check_hollow_containment(HollowShape::Mesh(mesh), pa, HollowShape::Analytic(prim), pb),
            GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
        );
        assert_eq!(
            volumetric_penetration_lower_bound(
                HollowShape::Mesh(mesh),
                pa,
                HollowShape::Analytic(prim),
                pb,
                0.0,
            ),
            GeoResult::Indeterminate(IndeterminateReason::NonFiniteInput)
        );
    }
    Ok(())
}

/// Проверяет нормализацию ориентации (`outer -> CCW`, `hole -> CW`) и валидирующую `serde_json`-десериализацию `Footprint2D`.
#[test]
fn footprint_try_new_normalizes_orientation_and_serde_validates() -> TestResult {
    // Вход с `CW` внешним контуром и `CCW` дырой обязан нормализоваться к `CCW outer` и `CW hole`.
    let cw_outer = vec![[0.0, 0.0], [0.0, 10.0], [10.0, 10.0], [10.0, 0.0]];
    let ccw_hole = vec![[3.0, 3.0], [7.0, 3.0], [7.0, 7.0], [3.0, 7.0]];
    assert!(contour_signed_area(&cw_outer) < 0.0);
    assert!(contour_signed_area(&ccw_hole) > 0.0);

    let normalized = Footprint2D::try_new(cw_outer, vec![ccw_hole])?;
    assert!(contour_signed_area(normalized.outer()) > 0.0);
    assert_near(
        contour_signed_area(normalized.outer()),
        100.0,
        1e-12,
        "normalized outer CCW area",
    )?;
    assert_eq!(normalized.holes().len(), 1);
    assert!(contour_signed_area(&normalized.holes()[0]) < 0.0);
    assert_near(
        contour_signed_area(&normalized.holes()[0]),
        -16.0,
        1e-12,
        "normalized hole CW area",
    )?;
    assert_near(normalized.area(), 84.0, 1e-12, "normalized polygon area")?;

    // `serde_json` round-trip валидного `Footprint2D` и нормализация `CW`-контура из сырого JSON.
    let encoded = serde_json::to_string(&normalized)?;
    let decoded: Footprint2D = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, normalized);

    let raw_cw_json = r#"{"outer":[[0.0,0.0],[0.0,4.0],[4.0,4.0],[4.0,0.0]],"holes":[[[1.0,1.0],[2.0,1.0],[2.0,2.0],[1.0,2.0]]]}"#;
    let parsed_cw: Footprint2D = serde_json::from_str(raw_cw_json)?;
    assert!(contour_signed_area(parsed_cw.outer()) > 0.0);
    assert!(contour_signed_area(&parsed_cw.holes()[0]) < 0.0);
    assert_near(parsed_cw.area(), 15.0, 1e-12, "deserialized CW JSON area")?;

    // Невалидные JSON-входы (`< 3` вершин, `NaN`/строка/null) обязаны отклоняться.
    for broken_json in [
        r#"{"outer":[[0.0,0.0],[1.0,0.0]],"holes":[]}"#,
        r#"{"outer":[[0.0,0.0],[4.0,0.0],[4.0,4.0]],"holes":[[[1.0,1.0],[2.0,1.0]]]}"#,
        r#"{"outer":[[0.0,0.0],["NaN",0.0],[1.0,1.0]],"holes":[]}"#,
        r#"{"outer":[[0.0,0.0],[NaN,0.0],[1.0,1.0]],"holes":[]}"#,
        r#"{"outer":[[0.0,0.0],[null,0.0],[1.0,1.0]],"holes":[]}"#,
    ] {
        assert!(
            serde_json::from_str::<Footprint2D>(broken_json).is_err(),
            "невалидный JSON {broken_json} обязан отклоняться десериализатором Footprint2D"
        );
    }

    // Контур с `MAX_FOOTPRINT_VERTICES + 1` вершинами в JSON обязан отклоняться лимитом бюджета.
    let oversized_ring = make_regular_polygon(u32::try_from(MAX_FOOTPRINT_VERTICES)? + 1, 10.0);
    let oversized_json = format!(
        r#"{{"outer":{},"holes":[]}}"#,
        serde_json::to_string(&oversized_ring)?
    );
    assert!(
        serde_json::from_str::<Footprint2D>(&oversized_json).is_err(),
        "JSON с MAX_FOOTPRINT_VERTICES + 1 вершинами обязан отклоняться"
    );
    Ok(())
}

/// Проверяет `FillRule::NonZero` в `overlay_intersection_area`: дублирующиеся и перекрывающиеся полигоны не аннигилируют.
#[test]
fn footprint_overlay_intersection_overlapping_subjects_nonzero() -> TestResult {
    let base_rect = make_rect_footprint(0.0, 0.0, 4.0, 3.0)?;
    assert_near(base_rect.area(), 12.0, 1e-12, "base rect area")?;

    // Два одинаковых контура в `subj` при `FillRule::EvenOdd` давали `0.0`, а при `NonZero` — `fp.area()`.
    let dup_subj_area = overlay_intersection_area(
        &[base_rect.clone(), base_rect.clone()],
        std::slice::from_ref(&base_rect),
    )?;
    assert_near(
        dup_subj_area,
        base_rect.area(),
        1e-6,
        "duplicate subject under NonZero",
    )?;

    let dup_both_area = overlay_intersection_area(
        &[base_rect.clone(), base_rect.clone()],
        &[base_rect.clone(), base_rect.clone()],
    )?;
    assert_near(
        dup_both_area,
        base_rect.area(),
        1e-6,
        "duplicate subject and clip under NonZero",
    )?;

    // Два частично перекрывающихся прямоугольника `[0,4]×[0,3]` и `[2,6]×[1,4]` (пересечение `2×2 = 4 м²`):
    // точная площадь их объединения `12 + 12 - 4 = 20 м²` (при `EvenOdd` было бы `16 м²`).
    let first_rect = make_rect_footprint(0.0, 0.0, 4.0, 3.0)?;
    let second_rect = make_rect_footprint(2.0, 1.0, 6.0, 4.0)?;
    let enclosing_clip = make_rect_footprint(-1.0, -1.0, 7.0, 5.0)?;
    let union_area = overlay_intersection_area(&[first_rect, second_rect], &[enclosing_clip])?;
    assert_near(
        union_area,
        20.0,
        1e-6,
        "partially overlapping subjects union area",
    )?;
    Ok(())
}

/// Проверяет отказ `project_trimesh_footprint` на `NaN`/`Inf` вершинах и нулевом/ненормированном кватернионе.
#[test]
fn footprint_project_rejects_nan_vertices_and_unnormalized_pose() -> TestResult {
    let valid_verts = [
        DVec3::new(0.0, 0.0, 0.0),
        DVec3::new(2.0, 0.0, 0.0),
        DVec3::new(0.0, 2.0, 0.0),
    ];
    let tris = [[0_u32, 1, 2]];

    // Вершины с `NaN`, `+Inf` и `-Inf` обязаны давать `GeoError::InvalidGeometry`.
    let nan_verts = [
        DVec3::new(f64::NAN, 0.0, 0.0),
        DVec3::new(2.0, 0.0, 0.0),
        DVec3::new(0.0, 2.0, 0.0),
    ];
    let pos_inf_verts = [
        DVec3::new(0.0, f64::INFINITY, 0.0),
        DVec3::new(2.0, 0.0, 0.0),
        DVec3::new(0.0, 2.0, 0.0),
    ];
    let neg_inf_verts = [
        DVec3::new(0.0, 0.0, f64::NEG_INFINITY),
        DVec3::new(2.0, 0.0, 0.0),
        DVec3::new(0.0, 2.0, 0.0),
    ];
    assert_invalid_geometry(
        project_trimesh_footprint(&nan_verts, &tris, &DPose3::IDENTITY),
        "NaN vertex",
    )?;
    assert_invalid_geometry(
        project_trimesh_footprint(&pos_inf_verts, &tris, &DPose3::IDENTITY),
        "+Inf vertex",
    )?;
    assert_invalid_geometry(
        project_trimesh_footprint(&neg_inf_verts, &tris, &DPose3::IDENTITY),
        "-Inf vertex",
    )?;

    // Нулевой и ненормированный кватернионы обязаны отклоняться без `glam_assert!`-паники.
    let zero_quat_pose = DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    let scaled_quat_pose = DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(2.0, 0.0, 0.0, 0.0));
    assert_invalid_geometry(
        project_trimesh_footprint(&valid_verts, &tris, &zero_quat_pose),
        "zero quaternion pose",
    )?;
    assert_invalid_geometry(
        project_trimesh_footprint(&valid_verts, &tris, &scaled_quat_pose),
        "unnormalized quaternion pose",
    )?;
    Ok(())
}

/// Проверяет побитовую точность крайних граней `Aabb3::split_long_axis` (0 ULP) в госкоординатах и отказ при переполнении размаха.
#[test]
fn aabb3_split_long_axis_exact_right_edge_at_state_coords_and_overflow() -> TestResult {
    // Вертикальный стояк длиной `123.456789 м` в госкоординатах `(500_000, 6_000_000, 150)`.
    let riser_aabb = Aabb3::try_new(
        STATE_ORIGIN,
        STATE_ORIGIN + DVec3::new(0.25, 0.25, 123.456_789),
    )?;
    let segments = riser_aabb.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    assert_eq!(segments.len(), 13);

    let first_seg = segments.first().ok_or("пустой список сегментов")?;
    let last_seg = segments.last().ok_or("пустой список сегментов")?;
    assert_eq!(
        first_seg.min().z.to_bits(),
        riser_aabb.min().z.to_bits(),
        "левая граница первого сегмента обязана совпадать побитово (0 ULP)"
    );
    assert_eq!(
        last_seg.max().z.to_bits(),
        riser_aabb.max().z.to_bits(),
        "правая граница последнего сегмента обязана совпадать побитово (0 ULP)"
    );
    for (idx, pair) in segments.windows(2).enumerate() {
        assert_eq!(
            pair[0].max().z.to_bits(),
            pair[1].min().z.to_bits(),
            "стык сегментов #{idx} обязан совпадать побитово (0 ULP)"
        );
    }

    // Дополнительно проверяем побитовое совпадение вдоль оси `Y` на отметке `6_000_000 м`.
    let horiz_aabb = Aabb3::try_new(
        STATE_ORIGIN,
        STATE_ORIGIN + DVec3::new(0.25, 123.456_789, 0.25),
    )?;
    let horiz_segs = horiz_aabb.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY)?;
    let horiz_first = horiz_segs.first().ok_or("пустой список сегментов Y")?;
    let horiz_last = horiz_segs.last().ok_or("пустой список сегментов Y")?;
    assert_eq!(horiz_first.min().y.to_bits(), horiz_aabb.min().y.to_bits());
    assert_eq!(horiz_last.max().y.to_bits(), horiz_aabb.max().y.to_bits());

    // Переполнение размаха `[-1e308, 1e308]` (`span == Inf`) обязано возвращать `InvalidGeometry` без `NaN`.
    let huge_axis_box = Aabb3::try_new(DVec3::new(0.0, 0.0, -1e308), DVec3::new(1.0, 1.0, 1e308))?;
    let huge_cube_box = Aabb3::try_new(DVec3::splat(-1e308), DVec3::splat(1e308))?;
    assert_invalid_geometry(
        huge_axis_box.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY),
        "1D span overflow [-1e308, 1e308]",
    )?;
    assert_invalid_geometry(
        huge_cube_box.split_long_axis(MAX_SEGMENT_LEN_M, MAX_SEGMENTS_PER_ENTITY),
        "3D span overflow [-1e308, 1e308]",
    )?;
    Ok(())
}

/// Проверяет `serde_json`-стражи десериализации `TlasPartKind`, `TlasPart`, `TlasEntry` и `MemoryBudget`.
fn assert_tlas_and_budget_serde_guards(valid_pose: &DPose3, bad_poses: &[DPose3]) -> TestResult {
    // `TlasPartKind::Mesh`: валидный round-trip и отказ на отрицательном `chord_error_m`.
    let valid_kind = TlasPartKind::Mesh {
        blas_id: BlasId(1),
        chord_error_m: 0.001,
    };
    let kind_decoded: TlasPartKind = serde_json::from_str(&serde_json::to_string(&valid_kind)?)?;
    assert_eq!(kind_decoded, valid_kind);

    let bad_kind_json = serde_json::to_string(&TlasPartKind::Mesh {
        blas_id: BlasId(1),
        chord_error_m: -0.01,
    })?;
    match serde_json::from_str::<TlasPartKind>(&bad_kind_json) {
        Err(err) => assert!(
            err.to_string().contains("chord_error_m"),
            "неожиданная ошибка: {err}"
        ),
        Ok(val) => return Err(format!("ожидалась ошибка chord_error_m, получено {val:?}").into()),
    }

    // `TlasPart` и `TlasEntry`: валидный round-trip и отказ на ненормированном/нулевом кватернионе.
    let unit_box = Aabb3::try_new(DVec3::ZERO, DVec3::ONE)?;
    let valid_part = TlasPart {
        kind: valid_kind,
        world_pose: *valid_pose,
        world_aabb: unit_box,
    };
    let part_decoded: TlasPart = serde_json::from_str(&serde_json::to_string(&valid_part)?)?;
    assert_eq!(part_decoded.kind, valid_part.kind);
    assert_eq!(part_decoded.world_aabb, valid_part.world_aabb);
    assert_eq!(
        part_decoded.world_pose.translation,
        valid_part.world_pose.translation
    );
    assert!(
        part_decoded
            .world_pose
            .rotation
            .angle_between(valid_part.world_pose.rotation)
            <= 1e-14
    );

    let valid_entry = TlasEntry {
        entity_id: EntityId(7),
        quality: GeometryQuality::Exact,
        kind: GeoElementKind::Wall,
        pose: *valid_pose,
        aabb: unit_box,
        storey: StoreyId(0),
        class_id: None,
        system_id: None,
        step_id: 42,
        part_offset: 0,
        part_count: 1,
    };
    let entry_decoded: TlasEntry = serde_json::from_str(&serde_json::to_string(&valid_entry)?)?;
    assert_eq!(entry_decoded.entity_id, valid_entry.entity_id);
    assert_eq!(entry_decoded.aabb, valid_entry.aabb);
    assert_eq!(entry_decoded.pose.translation, valid_entry.pose.translation);
    assert!(
        entry_decoded
            .pose
            .rotation
            .angle_between(valid_entry.pose.rotation)
            <= 1e-14
    );

    for &bad_pose in bad_poses {
        let bad_part_json = serde_json::to_string(&TlasPart {
            world_pose: bad_pose,
            ..valid_part
        })?;
        match serde_json::from_str::<TlasPart>(&bad_part_json) {
            Err(err) => assert!(
                err.to_string().contains("world_pose"),
                "ошибка TlasPart: {err}"
            ),
            Ok(val) => {
                return Err(format!("TlasPart обязан отклонить позу, получено {val:?}").into());
            }
        }
        let bad_entry_json = serde_json::to_string(&TlasEntry {
            pose: bad_pose,
            ..valid_entry
        })?;
        match serde_json::from_str::<TlasEntry>(&bad_entry_json) {
            Err(err) => assert!(err.to_string().contains("pose"), "ошибка TlasEntry: {err}"),
            Ok(val) => {
                return Err(format!("TlasEntry обязан отклонить позу, получено {val:?}").into());
            }
        }
    }

    // `MemoryBudget`: лимиты `MAX_MEMORY_BUDGET_BYTES` и `MAX_MEMORY_BUDGET_ENTRIES` (`BudgetExceeded`).
    let max_budget = MemoryBudget::try_new(MAX_MEMORY_BUDGET_BYTES, MAX_MEMORY_BUDGET_ENTRIES)?;
    let budget_decoded: MemoryBudget = serde_json::from_str(&serde_json::to_string(&max_budget)?)?;
    assert_eq!(budget_decoded, max_budget);
    assert!(matches!(
        MemoryBudget::try_new(MAX_MEMORY_BUDGET_BYTES.saturating_add(1), 1024),
        Err(GeoError::BudgetExceeded(_))
    ));
    assert!(matches!(
        MemoryBudget::try_new(1024, MAX_MEMORY_BUDGET_ENTRIES.saturating_add(1)),
        Err(GeoError::BudgetExceeded(_))
    ));

    let over_bytes_json = format!(
        r#"{{"max_bytes":{},"max_entries":1024}}"#,
        MAX_MEMORY_BUDGET_BYTES.saturating_add(1)
    );
    let over_entries_json = format!(
        r#"{{"max_bytes":1024,"max_entries":{}}}"#,
        MAX_MEMORY_BUDGET_ENTRIES.saturating_add(1)
    );
    for (label, raw) in [
        ("max_bytes", over_bytes_json),
        ("max_entries", over_entries_json),
    ] {
        match serde_json::from_str::<MemoryBudget>(&raw) {
            Err(err) => assert!(
                err.to_string().contains("превышен защитный лимит ресурса"),
                "{label}: ожидалась BudgetExceeded, получено {err}"
            ),
            Ok(val) => return Err(format!("{label}: ожидалась ошибка, получено {val:?}").into()),
        }
    }
    Ok(())
}

/// Проверяет `is_valid_pose`, `Fail-Closed` защиту всех геометрических методов без паник и `serde_json`-стражи `TLAS`/`MemoryBudget`.
#[test]
fn invalid_pose_and_serde_guards_fail_closed_without_panic() -> TestResult {
    // 1. Валидация поз `is_valid_pose`.
    let valid_rot_pose = DPose3::from_parts(
        DVec3::new(1.0, -2.0, 3.0),
        DQuat::from_rotation_y(0.75).normalize(),
    );
    let zero_quat_pose = DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0));
    let scaled_quat_pose = DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(2.0, 0.0, 0.0, 0.0));
    let nan_shift_pose = DPose3::from_translation(DVec3::new(f64::NAN, 0.0, 0.0));
    let inf_quat_pose =
        DPose3::from_parts(DVec3::ZERO, DQuat::from_xyzw(f64::INFINITY, 0.0, 0.0, 1.0));

    assert!(is_valid_pose(&DPose3::IDENTITY));
    assert!(is_valid_pose(&valid_rot_pose));
    assert!(!is_valid_pose(&zero_quat_pose));
    assert!(!is_valid_pose(&scaled_quat_pose));
    assert!(!is_valid_pose(&nan_shift_pose));
    assert!(!is_valid_pose(&inf_quat_pose));

    // 2. Все методы `AnalyticPrimitive`, `BlasMesh::world_aabb` и GWN-функции без паник в debug.
    let unit_mesh = make_box_blas(DVec3::splat(-0.5), DVec3::splat(0.5))?;
    let cyl = AnalyticPrimitive::try_cylinder(1.0, 0.5)?;
    let cub = AnalyticPrimitive::try_cuboid(DVec3::splat(0.5))?;
    for (label, bad_pose) in [
        ("zero quat", zero_quat_pose),
        ("scaled quat len=2", scaled_quat_pose),
    ] {
        assert_invalid_pose_guards_fail_closed(&bad_pose, &unit_mesh, cyl, label)?;
        assert_invalid_pose_guards_fail_closed(&bad_pose, &unit_mesh, cub, label)?;
    }

    // 3. `serde_json`-стражи для `TlasPartKind::Mesh`, `TlasPart`, `TlasEntry` и `MemoryBudget`.
    assert_tlas_and_budget_serde_guards(&valid_rot_pose, &[zero_quat_pose, scaled_quat_pose])
}

/// Проверяет два регрессионных случая `volumetric_penetration_lower_bound`: неоднозначный `ibox.center()` дырявого меша и локальное проникновение плотного меша (`> 300` вершин).
#[test]
fn gwn_volumetric_penetration_leaky_center_and_dense_local_collision() -> TestResult {
    // 1. Дырявый куб `[-2, 2]^3` без верхней грани `+Z` и крупная плита `[-3, 30] × [-30, 3] × [2, 4]`:
    // все пробы вершин/рёбер лежат снаружи или строго на грани (`OnSurface`), но `ibox.center() = (0, 0, 2)`
    // попадает в центр дыры (`GWN == 0.5`, `IndeterminateBand`) -> обязан вернуть `AmbiguousWindingNumber`.
    let (leaky_verts, mut leaky_tris) = make_box_mesh(DVec3::splat(-2.0), DVec3::splat(2.0));
    leaky_tris.drain(0..2);
    let leaky_samples = extract_component_samples(&leaky_verts, &leaky_tris)?;
    let leaky_mesh = BlasMesh::try_from_parts(0.0, leaky_verts, leaky_tris, leaky_samples)?;
    let wide_slab = make_box_blas(DVec3::new(-3.0, -30.0, 2.0), DVec3::new(30.0, 3.0, 4.0))?;

    let overlap_box = leaky_mesh
        .local_aabb()
        .intersection_box(&wide_slab.local_aabb())
        .ok_or("ожидалось непустое касание AABB дырявого куба и плиты")?;
    let center_eval = winding_number_eval(
        overlap_box.center(),
        leaky_mesh.vertices(),
        leaky_mesh.indices(),
    );
    assert!(matches!(center_eval, GwnEval::Value(_)));
    assert_eq!(classify_gwn(center_eval), GwnClass::IndeterminateBand);

    for (first_shape, second_shape) in [
        (
            HollowShape::Mesh(&leaky_mesh),
            HollowShape::Mesh(&wide_slab),
        ),
        (
            HollowShape::Mesh(&wide_slab),
            HollowShape::Mesh(&leaky_mesh),
        ),
    ] {
        assert_eq!(
            volumetric_penetration_lower_bound(
                first_shape,
                &DPose3::IDENTITY,
                second_shape,
                &DPose3::IDENTITY,
                0.0,
            ),
            GeoResult::Indeterminate(IndeterminateReason::AmbiguousWindingNumber)
        );
    }

    // 2. Высокополигональный замкнутый меш (`divs = 10` -> `602` вершины > 300) с локальным выступом
    // одного углового узла `#10` (`(0, 0, 10) -> (-0.35, 0, 10)`), который при прореживании до фильтрации
    // по `ibox` пропускался шагом `601 / 255`: фильтрация вершин внутри `ibox` обязана дать точную глубину `0.30 м`.
    let (mut dense_verts, dense_tris) =
        make_subdivided_box_mesh(DVec3::ZERO, DVec3::splat(10.0), 10)?;
    assert!(
        dense_verts.len() > 300,
        "меш обязан содержать > 300 вершин, получено {}",
        dense_verts.len()
    );
    let corner_idx = 10_usize;
    assert_vec_near(
        dense_verts[corner_idx],
        DVec3::new(0.0, 0.0, 10.0),
        1e-12,
        "target corner vertex before protrusion",
    )?;
    dense_verts[corner_idx].x = -0.35;

    let dense_samples = extract_component_samples(&dense_verts, &dense_tris)?;
    assert_eq!(dense_samples.len(), 1);
    let dense_mesh = BlasMesh::try_from_parts(0.0, dense_verts, dense_tris, dense_samples)?;
    assert_near(
        winding_number_point(
            DVec3::splat(5.0),
            dense_mesh.vertices(),
            dense_mesh.indices(),
        ),
        1.0,
        1e-9,
        "subdivided dense mesh remains watertight",
    )?;

    // Стена `[-2.05, -0.05] × [-10, 20] × [-10, 20]` захватывает только угловой выступ на глубину `0.30 м`.
    let wall_cuboid = AnalyticPrimitive::try_cuboid(DVec3::new(1.0, 15.0, 15.0))?;
    let wall_pose = DPose3::from_translation(DVec3::new(-1.05, 5.0, 5.0));

    let forward_depth = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Mesh(&dense_mesh),
            &DPose3::IDENTITY,
            HollowShape::Analytic(wall_cuboid),
            &wall_pose,
            0.0,
        ),
        "dense mesh local corner penetration",
    )?;
    assert_near(forward_depth, 0.30, 1e-6, "dense local corner depth")?;

    let reversed_depth = expect_exact(
        volumetric_penetration_lower_bound(
            HollowShape::Analytic(wall_cuboid),
            &wall_pose,
            HollowShape::Mesh(&dense_mesh),
            &DPose3::IDENTITY,
            0.0,
        ),
        "dense mesh local corner penetration (reversed)",
    )?;
    assert_near(
        reversed_depth,
        0.30,
        1e-6,
        "dense local corner depth (reversed)",
    )?;
    Ok(())
}

/// Проверяет защиту от паники `i_overlay 9.5` на координатах `1e200` (`> MAX_FOOTPRINT_COORD_M`)
/// во всех точках входа (`try_new`, `serde_json`, `project_trimesh_footprint`, `from_aabb -> overlay`)
/// и точность `contour_signed_area` на малом полигоне в госкоординатах `(500_000, 6_000_000)`.
#[test]
fn footprint_extreme_coords_1e200_fail_closed_no_panic_and_state_area() -> TestResult {
    // 1. `Footprint2D::try_new` и `serde_json` отклоняют `1e200` до попадания в `i_overlay`.
    assert_invalid_geometry(
        Footprint2D::try_new(vec![[0.0, 0.0], [1e200, 0.0], [0.0, 1e200]], Vec::new()),
        "Footprint2D::try_new 1e200",
    )?;
    let bad_json = r#"{"outer":[[0.0,0.0],[1e200,0.0],[0.0,1e200]],"holes":[]}"#;
    assert!(serde_json::from_str::<Footprint2D>(bad_json).is_err());

    // 2. `project_trimesh_footprint` отклоняет меш с вершиной `1e200` без паники `i_overlay`.
    let huge_verts = [
        DVec3::ZERO,
        DVec3::new(1e200, 0.0, 0.0),
        DVec3::new(0.0, 1e200, 0.0),
    ];
    assert_invalid_geometry(
        project_trimesh_footprint(&huge_verts, &[[0, 1, 2]], &DPose3::IDENTITY),
        "project_trimesh_footprint 1e200",
    )?;

    // 3. `Footprint2D::from_aabb(&extreme) -> overlay_intersection_area` отклоняется Fail-Closed.
    let extreme_aabb = Aabb3::try_new(DVec3::ZERO, DVec3::new(1e200, 1e200, 10.0))?;
    let extreme_fp = Footprint2D::from_aabb(&extreme_aabb);
    let unit_fp = make_rect_footprint(0.0, 0.0, 1.0, 1.0)?;
    assert_invalid_geometry(
        overlay_intersection_area(
            std::slice::from_ref(&extreme_fp),
            std::slice::from_ref(&unit_fp),
        ),
        "overlay_intersection_area extreme from_aabb",
    )?;

    // 4. `contour_signed_area` на малом квадрате `0.01 × 0.01 м` в госкоординатах `(5e5, 6e6)`.
    let (ox, oy) = (500_000.0, 6_000_000.0);
    let tiny_state_ring = [
        [ox, oy],
        [ox + 0.01, oy],
        [ox + 0.01, oy + 0.01],
        [ox, oy + 0.01],
    ];
    assert_near(
        contour_signed_area(&tiny_state_ring),
        1e-4,
        1e-10,
        "contour_signed_area at state coords",
    )?;
    Ok(())
}
