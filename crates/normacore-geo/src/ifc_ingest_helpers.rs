//! Вспомогательные функции конвертации `ifc_lite_geometry::Mesh` в `f64`, пост-прохода
//! `IfcRelAggregates` снизу вверх и извлечения торцов инженерных сетей для `ifc_ingest`.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{DMat3, DMat4, DQuat, DVec3, DVec4};
use glamx::DPose3;
use ifc_lite_core::{DecodedEntity, EntityDecoder, IfcType};
use ifc_lite_geometry::{AnalyticCurveSegment as Seg, GeometryRouter, Mesh};
use normacore_core::{EntityId, GeometryQuality};

use crate::blas_store::BlasStore;
use crate::gwn::extract_component_samples;
use crate::ifc_relations::IfcRelationsIndex;
use crate::ingest_types::{IngestDiagnostics, PortEndpoint, StoreyInfo};
use crate::model::{AnalyticRefineSource, TlasEntry, TlasPart, TlasPartKind};
use crate::primitives::{Aabb3, AnalyticPrimitive as Prim};
use crate::types::{GeoElementKind, GeoError, MAX_STOREYS, StoreyId, SystemId, is_valid_pose};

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
    let rot_m = DMat3::from_mat4(DMat4::from_cols_array(&cols));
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
    // для дедупликации повёрнутых экземпляров, если база не далека от `origin_fed`.
    let canonical_pose = mesh
        .local_to_world
        .and_then(|rm| row_major_to_rigid_pose(&rm, rtc))
        .filter(|pose| (pose.translation - origin_fed).length() <= 10_000.0);
    let (mut min_w, mut max_w) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
    let world_pose = canonical_pose.unwrap_or_else(|| DPose3::from_translation(origin_fed));
    let mut vertices = Vec::with_capacity(mesh.positions.len() / 3);
    for &[px, py, pz] in mesh.positions.as_chunks::<3>().0 {
        let delta = DVec3::new(f64::from(px), f64::from(py), f64::from(pz));
        let p_fed = origin_fed + delta;
        let local = canonical_pose.map_or(delta, |pose| pose.inverse_transform_point(p_fed));
        if !p_fed.is_finite() || !local.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечная вершина Mesh"));
        }
        (min_w, max_w) = (min_w.min(p_fed), max_w.max(p_fed));
        vertices.push(local);
    }

    let tris: Vec<[u32; 3]> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .copied()
        .filter(|&[i0, i1, i2]| i0 != i1 && i1 != i2 && i2 != i0)
        .collect();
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

/// Вычисляет наибольшую диагональ локального AABB среди непустых мешей продукта (`f64`).
pub(crate) fn max_mesh_local_diag(meshes: &[Mesh]) -> f64 {
    meshes
        .iter()
        .filter(|m| !m.positions.is_empty() && !m.indices.is_empty())
        .fold(0.0_f64, |acc, m| {
            let (mut min_p, mut max_p) =
                (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
            for &[x, y, z] in m.positions.as_chunks::<3>().0 {
                let p = DVec3::new(f64::from(x), f64::from(y), f64::from(z));
                (min_p, max_p) = (min_p.min(p), max_p.max(p));
            }
            let d = (max_p - min_p).length();
            if d.is_finite() { acc.max(d) } else { acc }
        })
}

/// Разбирает row-major матрицу `[f64; 16]` (`Mesh::local_to_world`) в жёсткую позу с вычетом `rtc`.
fn row_major_to_rigid_pose(rm: &[f64; 16], rtc: DVec3) -> Option<DPose3> {
    let ok = rm.iter().all(|v| v.is_finite())
        && rm[12].abs() <= 1e-6
        && rm[13].abs() <= 1e-6
        && rm[14].abs() <= 1e-6
        && (rm[15] - 1.0).abs() <= 1e-6;
    let rot_m = DMat3::from_mat4(DMat4::from_cols_array(rm).transpose());
    if !ok || !is_proper_orthonormal(&rot_m) {
        return None;
    }
    let trans = DVec3::new(rm[3] - rtc.x, rm[7] - rtc.y, rm[11] - rtc.z);
    let pose = DPose3::from_parts(trans, DQuat::from_mat3(&rot_m).normalize());
    is_valid_pose(&pose).then_some(pose)
}

/// Проверяет, что `3×3` матрица является собственной ортонормированной (`R^T R ≈ I, det ≈ +1`).
fn is_proper_orthonormal(m: &DMat3) -> bool {
    let g = m.transpose() * *m - DMat3::IDENTITY;
    let err = g.x_axis.abs().max(g.y_axis.abs()).max(g.z_axis.abs());
    err.max_element() <= 1e-5 && (m.determinant() - 1.0).abs() <= 1e-4
}

/// Изменяемое состояние записей, частей и диагностик шарда на пост-проходе агрегатов.
pub(crate) struct AggregateResolveState<'a> {
    /// Записи `TLAS` всех проиндексированных элементов шарда.
    pub(crate) entries: &'a mut [TlasEntry],
    /// Флаги явного сбоя собственного `Representation` по индексу в `entries`.
    pub(crate) own_rep_failed: &'a [bool],
    /// Плоский пул геометрических частей элементов шарда.
    pub(crate) parts: &'a mut Vec<TlasPart>,
    /// Разрежённая карта источников Tier C по локальному индексу части.
    pub(crate) refine_sources: &'a mut HashMap<u32, Arc<AnalyticRefineSource>>,
    /// Сводка Fail-Closed диагностик инжеста.
    pub(crate) diagnostics: &'a mut IngestDiagnostics,
    /// Предельное суммарное число частей `TlasPart` в шарде.
    pub(crate) max_shard_parts: usize,
}

/// Проверяет, несёт ли неиндексированный потомок `IfcRelAggregates` геометрию подтипа `IfcProduct`.
fn unindexed_child_has_geometry(
    child_step: u32,
    relations: &IfcRelationsIndex,
    decoder: &mut EntityDecoder,
) -> bool {
    let Some(&(start, end)) = relations.entity_spans.get(&child_step) else {
        return true;
    };
    match decoder.decode_at_uncached(start, end) {
        Ok(ent) => ent.ifc_type.is_subtype_of(IfcType::IfcProduct) && ent.get_ref(6).is_some(),
        Err(_) => true,
    }
}

/// Пост-проход `IfcRelAggregates` снизу вверх: поднимает части, `refine_sources` и статус `Failed`.
/// Пропускает родителей с собственными частями или явным сбоем `Representation` (`own_rep_failed`);
/// при `any_failed` обновляет `aabb`/этаж, но оставляет `part_count = 0` без копирования частей.
pub(crate) fn resolve_aggregates_bottom_up(
    relations: &IfcRelationsIndex,
    step_to_entry_idx: &HashMap<u32, usize>,
    sorted_storeys: &[(f64, StoreyId)],
    decoder: &mut EntityDecoder,
    state: &mut AggregateResolveState<'_>,
) -> Result<(), GeoError> {
    let ovf = |_| GeoError::BudgetExceeded("переполнение пула частей агрегата");
    // Отслеживаем узлы с валидным `aabb` (в т.ч. `Failed` с `part_count = 0`) для подъёма выше.
    let mut has_resolved_aabb = vec![false; state.entries.len()];
    for &parent_step in &relations.aggregate_parents_bottom_up {
        let Some(&p_idx) = step_to_entry_idx.get(&parent_step) else {
            continue;
        };
        if state.entries[p_idx].part_count > 0 || state.own_rep_failed[p_idx] {
            continue;
        }
        let Some(children) = relations.aggregates.get(&parent_step) else {
            state.entries[p_idx].quality = GeometryQuality::Failed;
            continue;
        };
        let (mut any_failed, mut any_approx, mut total_parts) = (false, false, 0usize);
        let mut combined_aabb: Option<Aabb3> = None;
        for &child_step in children {
            let Some(&c_idx) = step_to_entry_idx.get(&child_step) else {
                any_failed |= unindexed_child_has_geometry(child_step, relations, decoder);
                continue;
            };
            let c = state.entries[c_idx];
            any_failed |= c.quality == GeometryQuality::Failed;
            any_approx |= c.quality == GeometryQuality::Approximate;
            total_parts = total_parts.saturating_add(usize::from(c.part_count));
            if c.part_count > 0 {
                let s = usize::try_from(c.part_offset).map_err(ovf)?;
                let end = s.saturating_add(usize::from(c.part_count));
                for p in state.parts.get(s..end).into_iter().flatten() {
                    combined_aabb =
                        Some(combined_aabb.map_or(p.world_aabb, |a| a.union(&p.world_aabb)));
                }
            } else if has_resolved_aabb[c_idx] {
                combined_aabb = Some(combined_aabb.map_or(c.aabb, |a| a.union(&c.aabb)));
            }
        }
        if let Some(box_union) = combined_aabb {
            has_resolved_aabb[p_idx] = true;
            let e = &mut state.entries[p_idx];
            e.aabb = box_union;
            if !relations.storey_of_product.contains_key(&parent_step) {
                e.storey = storey_for_z_slice(sorted_storeys, box_union.center().z);
            }
        }
        let diag = &mut state.diagnostics.aggregates_resolved;
        if any_failed || total_parts == 0 {
            let e = &mut state.entries[p_idx];
            (e.quality, e.part_count) = (GeometryQuality::Failed, 0);
            *diag = diag.saturating_add(usize::from(any_failed));
            continue;
        }
        let new_count = u16::try_from(total_parts).map_err(ovf)?;
        let cap = state.parts.len().checked_add(total_parts);
        if cap.is_none_or(|n| n > state.max_shard_parts) {
            return Err(GeoError::BudgetExceeded("превышен лимит max_shard_parts"));
        }
        let new_offset = u32::try_from(state.parts.len()).map_err(ovf)?;
        state.parts.reserve(total_parts);
        let mut copied = 0u16;
        for &c_idx in children.iter().filter_map(|id| step_to_entry_idx.get(id)) {
            let c = state.entries[c_idx];
            let s = usize::try_from(c.part_offset).map_err(ovf)?;
            for local in 0..c.part_count {
                let Some(&part) = state.parts.get(s.saturating_add(usize::from(local))) else {
                    continue;
                };
                let dst = u32::try_from(state.parts.len()).map_err(ovf)?;
                let key = c.part_offset.saturating_add(u32::from(local));
                let refine = state.refine_sources.get(&key).cloned();
                state.parts.push(part);
                if let Some(src) = refine {
                    state.refine_sources.insert(dst, src);
                }
                copied = copied.saturating_add(1);
            }
        }
        let e = &mut state.entries[p_idx];
        (e.part_offset, e.part_count) = (new_offset, copied.min(new_count));
        e.quality = if any_approx {
            GeometryQuality::Approximate
        } else {
            GeometryQuality::Exact
        };
        *diag = diag.saturating_add(1);
    }
    Ok(())
}

/// Выбирает наибольшую координатную полуось вектора `half` и её величину.
fn dominant_axis(half: DVec3) -> (DVec3, f64) {
    if half.x >= half.y && half.x >= half.z {
        (DVec3::X, half.x)
    } else if half.y >= half.z {
        (DVec3::Y, half.y)
    } else {
        (DVec3::Z, half.z)
    }
}

/// Записывает пару торцов `PortEndpoint` вдоль оси `ax` на расстоянии `half` для линейной трассы.
fn push_endpoints(
    id: EntityId,
    kind: GeoElementKind,
    sys: Option<SystemId>,
    geom: (DVec3, DVec3, f64),
    out: &mut Vec<PortEndpoint>,
) {
    use GeoElementKind as K;
    let linear = matches!(kind, K::Pipe | K::Duct | K::CableTray);
    let (c, ax, half) = geom;
    if !linear || sys.is_none() || half <= 1e-6 {
        return;
    }
    for s in [-1.0, 1.0] {
        out.push(PortEndpoint {
            entity_id: id,
            position: c + ax * (s * half),
            axis: Some(ax * s),
            system_id: sys,
        });
    }
}

/// Извлекает пару торцов `PortEndpoint` из `Cylinder` или `Cuboid` Tier A для линейного элемента.
pub(crate) fn maybe_push_tier_a_endpoints(
    entity_id: EntityId,
    kind: GeoElementKind,
    system_id: Option<SystemId>,
    part: &TlasPart,
    out: &mut Vec<PortEndpoint>,
) {
    let TlasPartKind::Analytic(p) = part.kind else {
        return;
    };
    let Some((local_ax, half)) = p
        .as_cylinder()
        .map(|(h, _)| (DVec3::Y, h))
        .or_else(|| p.as_cuboid().map(dominant_axis))
    else {
        return;
    };
    let ax = (part.world_pose.rotation * local_ax).normalize_or_zero();
    let pos = part.world_pose.translation;
    push_endpoints(entity_id, kind, system_id, (pos, ax, half), out);
}

/// Извлекает пару крайних торцов `PortEndpoint` по длинной оси `Aabb3` для инженерной трассы Tier B.
pub(crate) fn maybe_push_tier_b_endpoints(
    entity_id: EntityId,
    kind: GeoElementKind,
    system_id: Option<SystemId>,
    aabb: &Aabb3,
    out: &mut Vec<PortEndpoint>,
) {
    let (ax, half) = dominant_axis(aabb.extents() * 0.5);
    push_endpoints(entity_id, kind, system_id, (aabb.center(), ax, half), out);
}

/// Карты соответствия `step_id -> EntityId` и `step_id -> индекс записи`.
pub(crate) type EntityIndexMaps = (HashMap<u32, EntityId>, HashMap<u32, usize>);

/// Выделяет сквозные `EntityId` и индексы записей шарда без мутации `ModelFederation`.
pub(crate) fn allocate_entity_maps(
    product_ids: &[(u32, GeoElementKind)],
    entity_offset: u32,
) -> Result<EntityIndexMaps, GeoError> {
    let n = product_ids.len();
    let (mut to_entity, mut to_idx) = (HashMap::with_capacity(n), HashMap::with_capacity(n));
    for (idx, &(step_id, _)) in product_ids.iter().enumerate() {
        let local = u32::try_from(idx).map_err(|_| GeoError::BudgetExceeded("индекс > u32"))?;
        let eid = entity_offset
            .checked_add(local)
            .ok_or(GeoError::BudgetExceeded("EntityId"))?;
        to_entity.insert(step_id, EntityId(eid));
        to_idx.insert(step_id, idx);
    }
    Ok((to_entity, to_idx))
}

/// Строит локальную таблицу этажей шарда и карту `storey_step_id -> StoreyId`.
pub(crate) fn build_shard_storeys(
    relations: &IfcRelationsIndex,
    decoder: &mut EntityDecoder,
    router: &GeometryRouter,
    unit_scale: f64,
    rtc: DVec3,
) -> Result<(Vec<StoreyInfo>, HashMap<u32, StoreyId>), GeoError> {
    let n = relations.storeys.len();
    if n > MAX_STOREYS {
        return Err(GeoError::BudgetExceeded("число этажей > MAX_STOREYS"));
    }
    let (mut out, mut map) = (Vec::with_capacity(n), HashMap::with_capacity(n));
    for (idx, (step_id, name, raw_elev)) in relations.storeys.iter().enumerate() {
        // Разрешаем `ObjectPlacement` (`#5`), только если он задан (иначе берём `Elevation * unit_scale`).
        let elev_m = relations
            .entity_spans
            .get(step_id)
            .and_then(|&(s, e)| decoder.decode_at_uncached(s, e).ok())
            .filter(|ent| ent.get_ref(5).is_some())
            .and_then(|ent| router.resolve_scaled_placement_strict(&ent, decoder).ok())
            .map(|cols| cols[14] - rtc.z)
            .filter(|z| z.is_finite())
            .unwrap_or_else(|| raw_elev * unit_scale - rtc.z);
        if !elev_m.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечная отметка этажа IFC"));
        }
        let id = StoreyId(i32::try_from(idx).map_err(|_| GeoError::BudgetExceeded("StoreyId"))?);
        let (name, elevation_m) = (name.clone(), elev_m);
        out.push(StoreyInfo {
            id,
            name,
            elevation_m,
        });
        map.insert(*step_id, id);
    }
    Ok((out, map))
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
