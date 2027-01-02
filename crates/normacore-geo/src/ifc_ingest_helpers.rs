//! Вспомогательные функции конвертации `ifc_lite_geometry::Mesh` в `f64`, пост-прохода
//! `IfcRelAggregates` снизу вверх и извлечения торцов инженерных сетей для `ifc_ingest`.

use crate::blas_store::BlasStore;
use crate::gwn::extract_component_samples;
use crate::ifc_relations::IfcRelationsIndex;
use crate::ingest_types::{IngestDiagnostics, PortEndpoint, StoreyInfo};
use crate::model::{AnalyticRefineSource, TlasEntry, TlasPart, TlasPartKind};
use crate::primitives::{Aabb3, AnalyticPrimitive as Prim};
use crate::types::{
    GeoElementKind, GeoError, MAX_BLAS_UNCOMPRESSED_BYTES, MAX_STOREYS, StoreyId, SystemId,
    is_valid_pose,
};
use glam::{DMat3, DMat4, DQuat, DVec3, DVec4};
use glamx::DPose3;
use ifc_lite_core::{AttributeValue, DecodedEntity, EntityDecoder, EntityIndex, IfcType};
use ifc_lite_geometry::{AnalyticCurveSegment as Seg, GeometryRouter, Mesh};
use normacore_core::{EntityId, GeometryQuality};
use std::collections::HashMap;
use std::sync::Arc;

/// Разрешает опорную позу `DPose3` элемента в системе федерации (`f64`, без масштаба).
/// Возвращает `(pose, ok)`: `ok == false` при невалидном слоте `5` (`*`, битой ссылке, `Inf`).
pub(crate) fn resolve_entity_pose(
    router: &GeometryRouter,
    entity: &DecodedEntity,
    decoder: &mut EntityDecoder,
    rtc: DVec3,
) -> (DPose3, bool) {
    let bad = (DPose3::IDENTITY, false);
    if matches!(entity.get(5), Some(AttributeValue::Derived)) {
        return bad;
    }
    let _ = decoder.take_refused_record_ids();
    let Ok(c) = router.resolve_scaled_placement_strict(entity, decoder) else {
        return bad;
    };
    let trans = DVec3::new(c[12] - rtc.x, c[13] - rtc.y, c[14] - rtc.z);
    if !trans.is_finite() || !decoder.take_refused_record_ids().is_empty() {
        return bad;
    }
    let rot_m = DMat3::from_mat4(DMat4::from_cols_array(&c));
    let pose = is_proper_orthonormal(&rot_m)
        .then(|| DPose3::from_parts(trans, DQuat::from_mat3(&rot_m).normalize()))
        .filter(is_valid_pose)
        .unwrap_or_else(|| DPose3::from_translation(trans));
    (pose, true)
}
/// Конвертирует `ifc_lite_geometry::Mesh` в `f64`, кладёт в `BlasStore` и возвращает `TlasPart`.
pub(crate) fn ingest_mesh_to_part(
    mesh: &Mesh,
    rtc: DVec3,
    chord_error_m: f64,
    blas_store: &mut BlasStore,
) -> Result<TlasPart, GeoError> {
    use GeoError as E;
    if !mesh.positions.len().is_multiple_of(3) || !mesh.indices.len().is_multiple_of(3) {
        return Err(E::InvalidGeometry("невыровненные буферы Mesh"));
    }
    let (n_v, n_i) = (mesh.positions.len() / 3, mesh.indices.len() / 3);
    let est = n_v
        .saturating_mul(24)
        .saturating_add(n_i.saturating_mul(12));
    if est > MAX_BLAS_UNCOMPRESSED_BYTES {
        return Err(E::BudgetExceeded("меш > MAX_BLAS_UNCOMPRESSED_BYTES"));
    }
    // По пост-контракту `process_element_with_voids_parts` при `RouterConfig::rtc_offset` все меши
    // (вкл. стратегии вырезов, сбрасывающие `rtc_applied = false`) уже в системе федерации.
    let origin_fed = DVec3::from_array(mesh.origin);
    if !origin_fed.is_finite() {
        return Err(E::InvalidGeometry("неконечный origin Mesh"));
    }
    // При чистой собственной изометрии `local_to_world` вынимаем канонический локальный меш
    // для дедупликации повёрнутых экземпляров, если база не далека от `origin_fed`.
    let canonical_pose = mesh
        .local_to_world
        .and_then(|rm| row_major_to_rigid_pose(&rm, rtc))
        .filter(|pose| (pose.translation - origin_fed).length() <= 10_000.0);
    let (mut min_w, mut max_w) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
    let world_pose = canonical_pose.unwrap_or_else(|| DPose3::from_translation(origin_fed));
    let mut vertices = Vec::with_capacity(n_v);
    for &[px, py, pz] in mesh.positions.as_chunks::<3>().0 {
        let delta = DVec3::new(f64::from(px), f64::from(py), f64::from(pz));
        let p_fed = origin_fed + delta;
        let local = canonical_pose.map_or(delta, |pose| pose.inverse_transform_point(p_fed));
        if !p_fed.is_finite() || !local.is_finite() {
            return Err(E::InvalidGeometry("неконечная вершина Mesh"));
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
        return Err(E::InvalidGeometry("вырожденный меш без треугольников"));
    }
    let samples = extract_component_samples(&vertices, &tris)?;
    let blas_id = blas_store.insert_mesh(&vertices, &tris, chord_error_m, &samples)?;
    let kind = TlasPartKind::Mesh {
        blas_id,
        chord_error_m,
    };
    let world_aabb = Aabb3::try_new(min_w, max_w)?;
    Ok(TlasPart {
        kind,
        world_pose,
        world_aabb,
    })
}
/// Вычисляет наибольшую диагональ локального AABB среди непустых мешей продукта (`f64`).
pub(crate) fn max_mesh_local_diag(meshes: &[Mesh]) -> f64 {
    let non_empty = |m: &&Mesh| !m.positions.is_empty() && !m.indices.is_empty();
    meshes.iter().filter(non_empty).fold(0.0_f64, |acc, m| {
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for &[x, y, z] in m.positions.as_chunks::<3>().0 {
            let p = DVec3::new(f64::from(x), f64::from(y), f64::from(z));
            (lo, hi) = (lo.min(p), hi.max(p));
        }
        let d = (hi - lo).length();
        if d.is_finite() { acc.max(d) } else { acc }
    })
}
/// Разбирает row-major матрицу `[f64; 16]` (`Mesh::local_to_world`) в жёсткую позу с вычетом `rtc`.
fn row_major_to_rigid_pose(rm: &[f64; 16], rtc: DVec3) -> Option<DPose3> {
    let ok = rm.iter().all(|v| v.is_finite())
        && rm[12..15].iter().all(|v| v.abs() <= 1e-6)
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
fn unindexed_child_has_geometry(step: u32, spans: &EntityIndex, dec: &mut EntityDecoder) -> bool {
    spans.get(&step).is_none_or(|&(s, e)| {
        dec.decode_at_uncached(s, e).map_or(true, |ent| {
            ent.ifc_type.is_subtype_of(IfcType::IfcProduct)
                && ent
                    .get(6)
                    .is_some_and(|a| !matches!(a, AttributeValue::Null))
        })
    })
}
/// Пост-проход `IfcRelAggregates` снизу вверх: поднимает части, `refine_sources` и статус `Failed`.
/// Пропускает родителей с собственными частями или явным сбоем `Representation` (`own_rep_failed`);
/// при `any_failed` обновляет `aabb`/этаж, но оставляет `part_count = 0` без копирования частей.
pub(crate) fn resolve_aggregates_bottom_up(
    relations: &IfcRelationsIndex,
    spans: &EntityIndex,
    s2i: &HashMap<u32, usize>,
    sorted_storeys: &[(f64, StoreyId)],
    decoder: &mut EntityDecoder,
    st: &mut AggregateResolveState<'_>,
) -> Result<(), GeoError> {
    use GeometryQuality as Q;
    let ovf = |_| GeoError::BudgetExceeded("переполнение пула частей агрегата");
    let add_box = |acc: Option<Aabb3>, b: Aabb3| Some(acc.map_or(b, |a| a.union(&b)));
    // Отслеживаем узлы с валидным `aabb` (в т.ч. `Failed` с `part_count = 0`) для подъёма выше.
    let mut has_aabb = vec![false; st.entries.len()];
    for &p_step in &relations.aggregate_parents_bottom_up {
        let Some(&p_idx) = s2i.get(&p_step) else {
            continue;
        };
        if st.entries[p_idx].part_count > 0 || st.own_rep_failed[p_idx] {
            continue;
        }
        let Some(children) = relations.aggregates.get(&p_step) else {
            st.entries[p_idx].quality = Q::Failed;
            continue;
        };
        let (mut any_failed, mut any_approx, mut total_parts) = (false, false, 0usize);
        let mut combined: Option<Aabb3> = None;
        for &ch_step in children {
            let Some(&c_idx) = s2i.get(&ch_step) else {
                any_failed |= unindexed_child_has_geometry(ch_step, spans, decoder);
                continue;
            };
            let c = st.entries[c_idx];
            any_failed |= c.quality == Q::Failed;
            any_approx |= c.quality == Q::Approximate;
            total_parts = total_parts.saturating_add(usize::from(c.part_count));
            if c.part_count > 0 {
                let s = usize::try_from(c.part_offset).map_err(ovf)?;
                let rng = s..s.saturating_add(usize::from(c.part_count));
                for p in st.parts.get(rng).into_iter().flatten() {
                    combined = add_box(combined, p.world_aabb);
                }
            } else if has_aabb[c_idx] {
                combined = add_box(combined, c.aabb);
            }
        }
        if let Some(u) = combined {
            has_aabb[p_idx] = true;
            let e = &mut st.entries[p_idx];
            e.aabb = u;
            if !relations.storey_of_product.contains_key(&p_step) {
                e.storey = storey_for_z_slice(sorted_storeys, u.center().z);
            }
        }
        let diag = &mut st.diagnostics.aggregates_resolved;
        if any_failed || total_parts == 0 {
            let e = &mut st.entries[p_idx];
            (e.quality, e.part_count) = (Q::Failed, 0);
            *diag = diag.saturating_add(usize::from(any_failed));
            continue;
        }
        let new_count = u16::try_from(total_parts).map_err(ovf)?;
        let next_len = st.parts.len().checked_add(total_parts);
        if next_len.is_none_or(|n| n > st.max_shard_parts) {
            return Err(GeoError::BudgetExceeded("превышен лимит max_shard_parts"));
        }
        let new_offset = u32::try_from(st.parts.len()).map_err(ovf)?;
        st.parts.reserve(total_parts);
        let mut copied = 0u16;
        for &c_idx in children.iter().filter_map(|id| s2i.get(id)) {
            let c = st.entries[c_idx];
            let s = usize::try_from(c.part_offset).map_err(ovf)?;
            for local in 0..c.part_count {
                let Some(&part) = st.parts.get(s.saturating_add(usize::from(local))) else {
                    continue;
                };
                let dst = u32::try_from(st.parts.len()).map_err(ovf)?;
                let key = c.part_offset.saturating_add(u32::from(local));
                st.parts.push(part);
                if let Some(src) = st.refine_sources.get(&key).cloned() {
                    st.refine_sources.insert(dst, src);
                }
                copied = copied.saturating_add(1);
            }
        }
        let e = &mut st.entries[p_idx];
        (e.part_offset, e.part_count) = (new_offset, copied.min(new_count));
        e.quality = if any_approx { Q::Approximate } else { Q::Exact };
        *diag = diag.saturating_add(1);
    }
    Ok(())
}
/// Строит транзитивное замыкание пар `(предок, потомок)` дерева `IfcRelAggregates` для продуктов в `s2e`.
pub(crate) fn build_transitive_aggregate_pairs(
    agg: &HashMap<u32, Vec<u32>>,
    s2e: &HashMap<u32, EntityId>,
) -> Vec<(EntityId, EntityId)> {
    let mut ps: Vec<u32> = agg.keys().copied().collect();
    ps.retain(|id| s2e.contains_key(id));
    ps.sort_unstable();
    let (mut out, mut stack) = (Vec::new(), Vec::new());
    for anc in ps {
        let Some(&anc_eid) = s2e.get(&anc) else {
            continue;
        };
        stack.extend(agg.get(&anc).into_iter().flatten().rev().copied());
        while let Some(desc) = stack.pop() {
            if let Some(&desc_eid) = s2e.get(&desc) {
                out.push((anc_eid, desc_eid));
            }
            stack.extend(agg.get(&desc).into_iter().flatten().rev().copied());
        }
    }
    out
}
/// Выбирает наибольшую координатную полуось вектора `h` и её величину.
fn dominant_axis(h: DVec3) -> (DVec3, f64) {
    let a = if h.x >= h.y {
        (DVec3::X, h.x)
    } else {
        (DVec3::Y, h.y)
    };
    if a.1 >= h.z { a } else { (DVec3::Z, h.z) }
}
/// Записывает пару торцов `PortEndpoint` вдоль оси `ax` на расстоянии `half` для линейной трассы.
fn push_endpoints(
    entity_id: EntityId,
    kind: GeoElementKind,
    system_id: Option<SystemId>,
    geom: (DVec3, DVec3, f64),
    out: &mut Vec<PortEndpoint>,
) {
    use GeoElementKind as K;
    let (c, ax, half) = geom;
    if !matches!(kind, K::Pipe | K::Duct | K::CableTray) || system_id.is_none() || half <= 1e-6 {
        return;
    }
    for s in [-1.0, 1.0] {
        let (position, axis) = (c + ax * (s * half), Some(ax * s));
        out.push(PortEndpoint {
            entity_id,
            position,
            axis,
            system_id,
        });
    }
}
/// Извлекает пару торцов `PortEndpoint` из `Cylinder` или `Cuboid` Tier A для линейного элемента.
pub(crate) fn maybe_push_tier_a_endpoints(
    id: EntityId,
    kind: GeoElementKind,
    sys: Option<SystemId>,
    part: &TlasPart,
    out: &mut Vec<PortEndpoint>,
) {
    if let TlasPartKind::Analytic(p) = part.kind
        && let Some((la, h)) = p
            .as_cylinder()
            .map(|(h, _)| (DVec3::Y, h))
            .or_else(|| p.as_cuboid().map(dominant_axis))
    {
        let ax = (part.world_pose.rotation * la).normalize_or_zero();
        push_endpoints(id, kind, sys, (part.world_pose.translation, ax, h), out);
    }
}
/// Извлекает пару крайних торцов `PortEndpoint` по длинной оси `Aabb3` для инженерной трассы Tier B.
pub(crate) fn maybe_push_tier_b_endpoints(
    id: EntityId,
    kind: GeoElementKind,
    sys: Option<SystemId>,
    aabb: &Aabb3,
    out: &mut Vec<PortEndpoint>,
) {
    let (ax, half) = dominant_axis(aabb.extents() * 0.5);
    push_endpoints(id, kind, sys, (aabb.center(), ax, half), out);
}
/// Карты соответствия `step_id -> EntityId` и `step_id -> индекс записи`.
pub(crate) type EntityIndexMaps = (HashMap<u32, EntityId>, HashMap<u32, usize>);
/// Выделяет сквозные `EntityId` и индексы записей шарда без мутации `ModelFederation`.
pub(crate) fn allocate_entity_maps(
    product_ids: &[(u32, GeoElementKind)],
    entity_offset: u32,
) -> Result<EntityIndexMaps, GeoError> {
    let (n, ovf) = (product_ids.len(), GeoError::BudgetExceeded);
    let (mut to_e, mut to_i) = (HashMap::with_capacity(n), HashMap::with_capacity(n));
    for (idx, &(step_id, _)) in product_ids.iter().enumerate() {
        let local = u32::try_from(idx).map_err(|_| ovf("индекс > u32"))?;
        let eid = entity_offset.checked_add(local).ok_or(ovf("EntityId"))?;
        to_e.insert(step_id, EntityId(eid));
        to_i.insert(step_id, idx);
    }
    Ok((to_e, to_i))
}
/// Строит локальную таблицу этажей шарда и карту `storey_step_id -> StoreyId` (Fail-Closed).
pub(crate) fn build_shard_storeys(
    relations: &IfcRelationsIndex,
    spans: &EntityIndex,
    decoder: &mut EntityDecoder,
    router: &GeometryRouter,
    unit_scale: f64,
    rtc: DVec3,
) -> Result<(Vec<StoreyInfo>, HashMap<u32, StoreyId>), GeoError> {
    use GeoError as E;
    let n = relations.storeys.len();
    if n > MAX_STOREYS {
        return Err(E::BudgetExceeded("число этажей > MAX_STOREYS"));
    }
    let bad = || E::InvalidGeometry("невалидное размещение IfcBuildingStorey");
    let (mut out, mut map) = (Vec::with_capacity(n), HashMap::with_capacity(n));
    for (idx, (step_id, name, raw_elev)) in relations.storeys.iter().enumerate() {
        let _ = decoder.take_refused_record_ids();
        let &(s, e) = spans.get(step_id).ok_or_else(bad)?;
        let ent = decoder.decode_at_uncached(s, e).map_err(|_| bad())?;
        // При явном `ObjectPlacement` (`#5`, включая `*`/не-ссылку) откат к `Elevation` запрещён.
        if matches!(ent.get(5), Some(AttributeValue::Derived)) {
            return Err(bad());
        }
        let has_pl = ent
            .get(5)
            .is_some_and(|a| !matches!(a, AttributeValue::Null));
        let elevation_m = if has_pl {
            router
                .resolve_scaled_placement_strict(&ent, decoder)
                .map_err(|_| bad())?[14]
                - rtc.z
        } else {
            raw_elev * unit_scale - rtc.z
        };
        if !elevation_m.is_finite() || !decoder.take_refused_record_ids().is_empty() {
            return Err(if has_pl {
                bad()
            } else {
                E::InvalidGeometry("неконечная отметка этажа IFC")
            });
        }
        let id = StoreyId(i32::try_from(idx).map_err(|_| E::BudgetExceeded("StoreyId"))?);
        out.push(StoreyInfo {
            id,
            name: name.clone(),
            elevation_m,
        });
        map.insert(*step_id, id);
    }
    Ok((out, map))
}
/// Объединяет мировые `Aabb3` частей элемента или возвращает точечный `Aabb3` при пустом срезе.
pub(crate) fn union_parts_aabb(parts: &[TlasPart], fallback: DVec3) -> Result<Aabb3, GeoError> {
    let Some((first, rest)) = parts.split_first() else {
        return Aabb3::try_new(fallback, fallback);
    };
    Ok(rest
        .iter()
        .fold(first.world_aabb, |a, p| a.union(&p.world_aabb)))
}
/// Определяет `StoreyId` по координате `z` на отсортированном срезе `(elevation_m, StoreyId)`.
pub(crate) fn storey_for_z_slice(sorted: &[(f64, StoreyId)], z: f64) -> StoreyId {
    if sorted.is_empty() || !z.is_finite() {
        return StoreyId(0);
    }
    sorted[sorted.partition_point(|&(e, _)| e <= z).saturating_sub(1)].1
}
/// Вычисляет верхнюю оценку растяжения линейной `3×3` части матрицы `m` (`>= 1.0`, норма Фробениуса при сдвиге).
pub(crate) fn linear_scale(m: &DMat4) -> Option<f64> {
    let [c0, c1, c2] = [m.x_axis, m.y_axis, m.z_axis].map(DVec4::truncate);
    let [l0, l1, l2] = [c0.length(), c1.length(), c2.length()];
    let orth = |a: DVec3, b: DVec3, la: f64, lb: f64| {
        (la * lb).is_finite() && a.dot(b).abs() <= 1e-6 * la * lb
    };
    let raw = if orth(c0, c1, l0, l1) && orth(c0, c2, l0, l2) && orth(c1, c2, l1, l2) {
        l0.max(l1).max(l2)
    } else {
        (l0 * l0 + l1 * l1 + l2 * l2).sqrt()
    };
    let fin = l0.is_finite() && l1.is_finite() && l2.is_finite() && raw.is_finite();
    fin.then_some(raw.max(1.0))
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
    let closed = (0..4).all(|i| {
        let fin = pts[i].is_finite() && ends[i].is_finite();
        fin && (pts[i].z - z0).abs() <= zt && (ends[i] - pts[(i + 1) % 4]).length() <= 1e-5
    });
    let ok = closed && lu > 1e-6 && lv > 1e-6 && lu.is_finite() && lv.is_finite();
    // Абсолютный допуск 1e-5 м (0.01 мм) на замыкание параллелограмма и ортогональность рёбер.
    (ok && (pts[2] - pts[1] - ev).length() <= 1e-5
        && lu.max(lv) * (eu / lu).dot(ev / lv).abs() <= 1e-5)
        .then_some(())?;
    let ax_u = DVec3::new(eu.x, eu.y, 0.0).try_normalize()?;
    let ax_v = DVec3::Z.cross(ax_u).normalize();
    let quat = DQuat::from_mat3(&(*r3 * DMat3::from_cols(ax_u, ax_v, DVec3::Z))).normalize();
    let cw = m.transform_point3(pts[0] + (eu + ev) * 0.5 + DVec3::Z * (sign * 0.5 * h));
    let prim = Prim::try_cuboid(DVec3::new(0.5 * lu, 0.5 * lv, 0.5 * h)).ok()?;
    Some((prim, DPose3::from_parts(cw, quat)))
}
