//! Вспомогательные функции конвертации `ifc_lite_geometry::Mesh` в `f64`, пост-прохода
//! `IfcRelAggregates` снизу вверх и извлечения торцов инженерных сетей для `ifc_ingest`.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{DMat3, DMat4, DQuat, DVec3, DVec4};
use glamx::DPose3;
use ifc_lite_core::{DecodedEntity, EntityDecoder};
use ifc_lite_geometry::{AnalyticCurveSegment as Seg, GeometryRouter, Mesh};
use normacore_core::{EntityId, GeometryQuality};

use crate::blas_store::BlasStore;
use crate::gwn::extract_component_samples;
use crate::ifc_relations::IfcRelationsIndex;
use crate::ingest_types::{IngestDiagnostics, PortEndpoint};
use crate::model::{AnalyticRefineSource, TlasEntry, TlasPart, TlasPartKind};
use crate::primitives::{Aabb3, AnalyticPrimitive as Prim};
use crate::types::{GeoElementKind, GeoError, StoreyId, SystemId, is_valid_pose};

/// Разрешает опорную позу `DPose3` элемента в системе федерации (`f64`, без масштаба).
pub(crate) fn resolve_entity_pose(
    router: &GeometryRouter,
    entity: &DecodedEntity,
    decoder: &mut EntityDecoder,
    rtc: DVec3,
) -> DPose3 {
    let Ok(cols) = router.resolve_scaled_placement_strict(entity, decoder) else {
        return DPose3::IDENTITY;
    };
    let trans = DVec3::new(cols[12] - rtc.x, cols[13] - rtc.y, cols[14] - rtc.z);
    if !trans.is_finite() {
        return DPose3::IDENTITY;
    }
    let rot_m = DMat3::from_cols(
        DVec3::new(cols[0], cols[1], cols[2]),
        DVec3::new(cols[4], cols[5], cols[6]),
        DVec3::new(cols[8], cols[9], cols[10]),
    );
    if is_proper_orthonormal(&rot_m) {
        let pose = DPose3::from_parts(trans, DQuat::from_mat3(&rot_m).normalize());
        if is_valid_pose(&pose) {
            return pose;
        }
    }
    DPose3::from_translation(trans)
}

/// Конвертирует `ifc_lite_geometry::Mesh` в `f64`, кладёт в `BlasStore` и возвращает `TlasPart`.
pub(crate) fn ingest_mesh_to_part(
    mesh: &Mesh,
    rtc: DVec3,
    chord_error_m: f64,
    blas_store: &mut BlasStore,
) -> Result<TlasPart, GeoError> {
    if !mesh.positions.len().is_multiple_of(3) || !mesh.indices.len().is_multiple_of(3) {
        return Err(GeoError::InvalidGeometry("невыровненные буферы Mesh"));
    }
    let raw_origin = DVec3::from_array(mesh.origin);
    let origin_fed = if mesh.rtc_applied {
        raw_origin
    } else {
        raw_origin - rtc
    };
    if !origin_fed.is_finite() {
        return Err(GeoError::InvalidGeometry("неконечный origin Mesh"));
    }

    // При чистой собственной изометрии `local_to_world` вынимаем канонический локальный меш
    // для дедупликации повёрнутых экземпляров, но только если база не далека от `origin_fed`
    // (иначе при нулевом `ObjectPlacement` и геореференсных вершинах координаты раздуются).
    let canonical_pose = mesh
        .local_to_world
        .and_then(|rm| row_major_to_rigid_pose(&rm, rtc))
        .filter(|pose| (pose.translation - origin_fed).length() <= 10_000.0);
    let mut min_w = DVec3::splat(f64::INFINITY);
    let mut max_w = DVec3::splat(f64::NEG_INFINITY);
    let (vertices, world_pose) = if let Some(pose) = canonical_pose {
        let mut local_verts = Vec::with_capacity(mesh.positions.len() / 3);
        for &[px, py, pz] in mesh.positions.as_chunks::<3>().0 {
            let p_fed = origin_fed + DVec3::new(f64::from(px), f64::from(py), f64::from(pz));
            let local = pose.inverse_transform_point(p_fed);
            if !p_fed.is_finite() || !local.is_finite() {
                return Err(GeoError::InvalidGeometry("неконечная вершина Mesh"));
            }
            min_w = min_w.min(p_fed);
            max_w = max_w.max(p_fed);
            local_verts.push(local);
        }
        (local_verts, pose)
    } else {
        let mut rel_verts = Vec::with_capacity(mesh.positions.len() / 3);
        for &[px, py, pz] in mesh.positions.as_chunks::<3>().0 {
            let v = DVec3::new(f64::from(px), f64::from(py), f64::from(pz));
            let p_fed = origin_fed + v;
            if !v.is_finite() || !p_fed.is_finite() {
                return Err(GeoError::InvalidGeometry("неконечная вершина Mesh"));
            }
            min_w = min_w.min(p_fed);
            max_w = max_w.max(p_fed);
            rel_verts.push(v);
        }
        (rel_verts, DPose3::from_translation(origin_fed))
    };

    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(mesh.indices.len() / 3);
    for &[i0, i1, i2] in mesh.indices.as_chunks::<3>().0 {
        if i0 != i1 && i1 != i2 && i2 != i0 {
            tris.push([i0, i1, i2]);
        }
    }
    if tris.is_empty() {
        return Err(GeoError::InvalidGeometry(
            "вырожденный меш без треугольников",
        ));
    }

    let samples = extract_component_samples(&vertices, &tris)?;
    let blas_id = blas_store.insert_mesh(&vertices, &tris, chord_error_m, &samples)?;
    let world_aabb = Aabb3::try_new(min_w, max_w)?;
    Ok(TlasPart {
        kind: TlasPartKind::Mesh {
            blas_id,
            chord_error_m,
        },
        world_pose,
        world_aabb,
    })
}

/// Разбирает row-major матрицу `[f64; 16]` (`Mesh::local_to_world`) в жёсткую позу с вычетом `rtc`.
fn row_major_to_rigid_pose(rm: &[f64; 16], rtc: DVec3) -> Option<DPose3> {
    if !rm.iter().all(|v| v.is_finite()) {
        return None;
    }
    // Проверяем 4-ю строку `[0, 0, 0, 1]`, чтобы отбросить проективные/искажённые матрицы.
    let affine_row_ok = rm[12].abs() <= 1e-6
        && rm[13].abs() <= 1e-6
        && rm[14].abs() <= 1e-6
        && (rm[15] - 1.0).abs() <= 1e-6;
    if !affine_row_ok {
        return None;
    }
    let rot_m = DMat3::from_cols(
        DVec3::new(rm[0], rm[4], rm[8]),
        DVec3::new(rm[1], rm[5], rm[9]),
        DVec3::new(rm[2], rm[6], rm[10]),
    );
    if !is_proper_orthonormal(&rot_m) {
        return None;
    }
    let trans = DVec3::new(rm[3] - rtc.x, rm[7] - rtc.y, rm[11] - rtc.z);
    let pose = DPose3::from_parts(trans, DQuat::from_mat3(&rot_m).normalize());
    is_valid_pose(&pose).then_some(pose)
}

/// Проверяет, что `3×3` матрица является собственной ортонормированной (`R^T R ≈ I, det ≈ +1`).
fn is_proper_orthonormal(m: &DMat3) -> bool {
    let (x, y, z) = (m.x_axis, m.y_axis, m.z_axis);
    let unit_ok = (x.length_squared() - 1.0).abs() <= 1e-5
        && (y.length_squared() - 1.0).abs() <= 1e-5
        && (z.length_squared() - 1.0).abs() <= 1e-5;
    let ortho_ok = x.dot(y).abs() <= 1e-5 && y.dot(z).abs() <= 1e-5 && z.dot(x).abs() <= 1e-5;
    unit_ok && ortho_ok && (m.determinant() - 1.0).abs() <= 1e-4
}

/// Пост-проход `IfcRelAggregates` снизу вверх: поднимает части, `refine_sources` и статус `Failed`,
/// контролируя лимиты `u16::MAX` и `max_shard_parts` до копирования каждого ребёнка.
pub(crate) fn resolve_aggregates_bottom_up(
    relations: &IfcRelationsIndex,
    step_to_entry_idx: &HashMap<u32, usize>,
    entries: &mut [TlasEntry],
    parts: &mut Vec<TlasPart>,
    refine_sources: &mut HashMap<u32, Arc<AnalyticRefineSource>>,
    diagnostics: &mut IngestDiagnostics,
    max_shard_parts: usize,
) -> Result<(), GeoError> {
    for &parent_step in &relations.aggregate_parents_bottom_up {
        let Some(&p_idx) = step_to_entry_idx.get(&parent_step) else {
            continue;
        };
        if entries[p_idx].part_count > 0 {
            continue;
        }
        let Some(children) = relations.aggregates.get(&parent_step) else {
            entries[p_idx].quality = GeometryQuality::Failed;
            continue;
        };
        let mut child_parts: Vec<(TlasPart, Option<Arc<AnalyticRefineSource>>)> = Vec::new();
        let (mut any_failed, mut any_approx) = (false, false);
        for &child_step in children {
            let Some(&c_idx) = step_to_entry_idx.get(&child_step) else {
                continue;
            };
            let child = entries[c_idx];
            match child.quality {
                GeometryQuality::Failed => any_failed = true,
                GeometryQuality::Approximate => any_approx = true,
                GeometryQuality::Exact => {}
            }
            let child_count = usize::from(child.part_count);
            if child_parts
                .len()
                .checked_add(child_count)
                .is_none_or(|n| n > usize::from(u16::MAX))
            {
                return Err(GeoError::BudgetExceeded(
                    "число агрегированных частей превышает u16::MAX",
                ));
            }
            if parts
                .len()
                .checked_add(child_parts.len().saturating_add(child_count))
                .is_none_or(|n| n > max_shard_parts)
            {
                return Err(GeoError::BudgetExceeded(
                    "превышен лимит частей шарда max_shard_parts",
                ));
            }
            let start = usize::try_from(child.part_offset)
                .map_err(|_| GeoError::BudgetExceeded("переполнение part_offset"))?;
            for local in 0..child.part_count {
                if let Some(&part) = parts.get(start.saturating_add(usize::from(local))) {
                    let key = child.part_offset.saturating_add(u32::from(local));
                    child_parts.push((part, refine_sources.get(&key).cloned()));
                }
            }
        }
        if child_parts.is_empty() {
            entries[p_idx].quality = GeometryQuality::Failed;
            if any_failed {
                diagnostics.aggregates_resolved = diagnostics.aggregates_resolved.saturating_add(1);
            }
            continue;
        }
        let new_offset = u32::try_from(parts.len())
            .map_err(|_| GeoError::BudgetExceeded("переполнение пула частей"))?;
        let new_count = u16::try_from(child_parts.len())
            .map_err(|_| GeoError::BudgetExceeded("число агрегированных частей > u16"))?;
        let mut combined_aabb: Option<Aabb3> = None;
        for (part, src) in child_parts {
            let key = u32::try_from(parts.len())
                .map_err(|_| GeoError::BudgetExceeded("переполнение ключа refine_source"))?;
            combined_aabb = Some(match combined_aabb {
                Some(acc) => acc.union(&part.world_aabb),
                None => part.world_aabb,
            });
            parts.push(part);
            if let Some(s) = src {
                refine_sources.insert(key, s);
            }
        }
        entries[p_idx].part_offset = new_offset;
        entries[p_idx].part_count = new_count;
        if let Some(box_union) = combined_aabb {
            entries[p_idx].aabb = box_union;
        }
        entries[p_idx].quality = if any_failed {
            GeometryQuality::Failed
        } else if any_approx {
            GeometryQuality::Approximate
        } else {
            GeometryQuality::Exact
        };
        diagnostics.aggregates_resolved = diagnostics.aggregates_resolved.saturating_add(1);
    }
    Ok(())
}

/// Извлекает пару торцов `PortEndpoint` из цилиндра Tier A для линейного инженерного элемента.
pub(crate) fn maybe_push_tier_a_endpoints(
    entity_id: EntityId,
    kind: GeoElementKind,
    system_id: Option<SystemId>,
    part: &TlasPart,
    out: &mut Vec<PortEndpoint>,
) {
    let is_linear = matches!(
        kind,
        GeoElementKind::Pipe | GeoElementKind::Duct | GeoElementKind::CableTray
    );
    if !is_linear || system_id.is_none() {
        return;
    }
    if let TlasPartKind::Analytic(prim) = part.kind
        && let Some((half_h, _)) = prim.as_cylinder()
    {
        let axis = (part.world_pose.rotation * DVec3::Y).normalize_or_zero();
        let center = part.world_pose.translation;
        out.push(PortEndpoint {
            entity_id,
            position: center - axis * half_h,
            axis: Some(-axis),
            system_id,
        });
        out.push(PortEndpoint {
            entity_id,
            position: center + axis * half_h,
            axis: Some(axis),
            system_id,
        });
    }
}

/// Извлекает пару крайних торцов `PortEndpoint` по длинной оси `Aabb3` для инженерной трассы Tier B.
pub(crate) fn maybe_push_tier_b_endpoints(
    entity_id: EntityId,
    kind: GeoElementKind,
    system_id: Option<SystemId>,
    aabb: &Aabb3,
    out: &mut Vec<PortEndpoint>,
) {
    let is_linear = matches!(
        kind,
        GeoElementKind::Pipe | GeoElementKind::Duct | GeoElementKind::CableTray
    );
    if !is_linear || system_id.is_none() {
        return;
    }
    let (ext, c) = (aabb.extents(), aabb.center());
    let (axis, half) = if ext.x >= ext.y && ext.x >= ext.z {
        (DVec3::X, 0.5 * ext.x)
    } else if ext.y >= ext.z {
        (DVec3::Y, 0.5 * ext.y)
    } else {
        (DVec3::Z, 0.5 * ext.z)
    };
    if half <= 1e-6 {
        return;
    }
    out.push(PortEndpoint {
        entity_id,
        position: c - axis * half,
        axis: Some(-axis),
        system_id,
    });
    out.push(PortEndpoint {
        entity_id,
        position: c + axis * half,
        axis: Some(axis),
        system_id,
    });
}

/// Объединяет мировые `Aabb3` частей элемента или возвращает точечный `Aabb3` при пустом срезе.
pub(crate) fn union_parts_aabb(parts: &[TlasPart], fallback_pt: DVec3) -> Result<Aabb3, GeoError> {
    let Some(first) = parts.first() else {
        return Aabb3::try_new(fallback_pt, fallback_pt);
    };
    Ok(parts[1..]
        .iter()
        .fold(first.world_aabb, |acc, part| acc.union(&part.world_aabb)))
}

/// Переводит пары `STEP`-идентификаторов в пары сквозных `EntityId` федерации.
pub(crate) fn map_step_pairs(
    raw: &[(u32, u32)],
    step_to_entity: &HashMap<u32, EntityId>,
) -> Vec<(EntityId, EntityId)> {
    raw.iter()
        .filter_map(|&(a, b)| Some((*step_to_entity.get(&a)?, *step_to_entity.get(&b)?)))
        .collect()
}

/// Определяет `StoreyId` по координате `z` на отсортированном срезе `(elevation_m, StoreyId)`.
pub(crate) fn storey_for_z_slice(sorted_storeys: &[(f64, StoreyId)], z: f64) -> StoreyId {
    if sorted_storeys.is_empty() || !z.is_finite() {
        return StoreyId(0);
    }
    let idx = sorted_storeys
        .partition_point(|&(elev, _)| elev <= z)
        .saturating_sub(1);
    sorted_storeys[idx].1
}

/// Вычисляет верхнюю оценку растяжения линейной `3×3` части матрицы `m` (`>= 1.0`).
pub(crate) fn linear_scale(m: &DMat4) -> Option<f64> {
    let s = [m.x_axis, m.y_axis, m.z_axis].map(|c| c.truncate().length());
    let max = s[0].max(s[1]).max(s[2]).max(1.0);
    max.is_finite().then_some(max)
}

/// Проверяет аффинную жёсткость (`SO(3)`: `|R^T R - I| <= 1e-5`, `det ∈ (0.999, 1.001)`).
pub(crate) fn rigid_rot(m: &DMat4) -> Option<DMat3> {
    (m.is_finite() && (m.row(3) - DVec4::W).abs().max_element() <= 1e-9).then_some(())?;
    let r = DMat3::from_mat4(*m);
    let g = r.transpose() * r - DMat3::IDENTITY;
    let err = g.x_axis.abs().max(g.y_axis.abs()).max(g.z_axis.abs());
    (err.max_element() <= 1e-5 && (0.999..1.001).contains(&r.determinant())).then_some(r)
}

/// Проверяет 4 отрезка профиля на замкнутый ортогональный прямоугольник и строит `Cuboid` Tier A.
pub(crate) fn rect_cuboid(
    segs: &[Seg],
    d: (f64, f64, f64),
    m: &DMat4,
    r3: &DMat3,
) -> Option<(Prim, DPose3)> {
    let (s, h, sign) = d;
    (segs.len() == 4).then_some(())?;
    let (mut pts, mut ends) = ([DVec3::ZERO; 4], [DVec3::ZERO; 4]);
    for (i, seg) in segs.iter().enumerate() {
        let &Seg::Line { start, end } = seg else {
            return None;
        };
        (pts[i], ends[i]) = (DVec3::from_array(start) * s, DVec3::from_array(end) * s);
    }
    let (eu, ev) = (pts[1] - pts[0], pts[3] - pts[0]);
    let (lu, lv) = (eu.length(), ev.length());
    let (z0, zt) = (pts[0].z, 1e-6 * lu.min(lv).min(1.0));
    let tol = 1e-5 * lu.max(lv).max(1.0);
    let closed = (0..4).all(|i| {
        let fin = pts[i].is_finite() && ends[i].is_finite();
        fin && (pts[i].z - z0).abs() <= zt && (ends[i] - pts[(i + 1) % 4]).length() <= 1e-5
    });
    let ok = closed && lu > 1e-6 && lv > 1e-6 && lu.is_finite() && lv.is_finite();
    (ok && (pts[2] - pts[1] - ev).length() <= tol && (eu / lu).dot(ev / lv).abs() <= 1e-5)
        .then_some(())?;
    let ax_u = DVec3::new(eu.x, eu.y, 0.0).try_normalize()?;
    let ax_v = DVec3::Z.cross(ax_u).normalize();
    let quat = DQuat::from_mat3(&(*r3 * DMat3::from_cols(ax_u, ax_v, DVec3::Z))).normalize();
    let cw = m.transform_point3(pts[0] + (eu + ev) * 0.5 + DVec3::Z * (sign * 0.5 * h));
    let prim = Prim::try_cuboid(DVec3::new(0.5 * lu, 0.5 * lv, 0.5 * h)).ok()?;
    Some((prim, DPose3::from_parts(cw, quat)))
}
