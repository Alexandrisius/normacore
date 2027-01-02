//! Вспомогательные геометрические и топологические утилиты `IFC`-инжеста:
//! расчёт верхней границы `chord_error_m`, проверка жёстких матриц и прямоугольников Tier A,
//! извлечение торцов `PortEndpoint`, транзитивные пары агрегатов и перенумерация `SystemId`.

use std::collections::{HashMap, HashSet};
use std::f64::consts::{PI, TAU};

use glam::{DMat3, DMat4, DQuat, DVec3, DVec4};
use glamx::DPose3;
use ifc_lite_core::{AttributeValue, DecodedEntity, EntityDecoder, IfcType};
use ifc_lite_geometry::{
    AnalyticCurveSegment as Seg, AnalyticExtrusion,
    representation::meshed_representations_with_context as meshed_reps,
};
use normacore_core::EntityId;

use crate::ifc_analytic::{MAX_ANALYTIC_WALK_NODES, MAX_REPS_PER_PRODUCT};
use crate::ifc_relations::{MAX_AGGREGATE_DEPTH, StepSpanLookup};

use crate::ingest_types::PortEndpoint;
use crate::model::{AnalyticRefineSource, TlasPart, TlasPartKind};
use crate::primitives::{Aabb3, AnalyticPrimitive as Prim};
use crate::types::{GeoElementKind, GeoError, SystemId, is_valid_pose};

/// Порог байтового среза `STEP`-записи, выше которого используется `decode_at_uncached` (анти-OOM).
pub(crate) const UNCACHED_STEP_SPAN_BYTES: usize = 65_536;
/// Сегменты полной окружности `IfcCircle*`/`IfcEllipse*` в `ifc-lite-geometry 41.1` (`Medium`).
pub(crate) const CIRCLE_SEGS: u32 = 36;
/// Сегменты кольца `IfcSweptDiskSolid`, сферы и скруглений углов в `ifc-lite-geometry 41.1`.
pub(crate) const DISK_SEGS: u32 = 24;
/// Плотность `2D`/`3D`-дуг на полный круг (`8` на `90°`) в `ifc-lite-geometry 41.1`.
pub(crate) const ARC_SEGS: u32 = 32;
/// Консервативный кап сегментов на одну дугу профиля/направляющей (`IfcIndexedPolyCurve`).
pub(crate) const ARC_CAP: u32 = 16;

/// Декодирует `STEP`-сущность `id`, минуя `EntityDecoder::cache` при размере среза `> 64 КБ`.
pub(crate) fn decode_bounded<L: StepSpanLookup + ?Sized>(
    decoder: &mut EntityDecoder,
    spans: &L,
    id: u32,
) -> ifc_lite_core::Result<DecodedEntity> {
    match spans.span_of(id) {
        Some((s, e)) if e.saturating_sub(s) > UNCACHED_STEP_SPAN_BYTES => {
            decoder.decode_at_uncached(s, e)
        }
        _ => decoder.decode_by_id(id),
    }
}

/// Извлекает пару `(depth, unit_axis)` экструзии: из `AnalyticExtrusion`, а при неподдерживаемом
/// профиле (`IfcCircleHollowProfileDef` и др.) — напрямую из слотов `#2`/`#3` `IfcExtrudedAreaSolid`.
pub(crate) fn extrusion_depth_and_axis<L: StepSpanLookup + ?Sized>(
    item: &DecodedEntity,
    ext: &AnalyticExtrusion,
    decoder: &mut EntityDecoder,
    spans: &L,
) -> Option<(f64, [f64; 3])> {
    if let (Some(d), Some(ax)) = (ext.depth, ext.axis_unit_vector) {
        return Some((d, ax));
    }
    let depth = ext.depth.or_else(|| item.get_float(3))?;
    let axis = if let Some(ax) = ext.axis_unit_vector {
        ax
    } else {
        let dir = decode_bounded(decoder, spans, item.get_ref(2)?).ok()?;
        (dir.ifc_type == IfcType::IfcDirection).then_some(())?;
        let ratios = dir.get_list(0)?;
        let (x, y, z) = (
            ratios.first()?.as_float()?,
            ratios.get(1)?.as_float()?,
            ratios.get(2)?.as_float()?,
        );
        let len = x.hypot(y).hypot(z);
        (len.is_finite() && len > 1e-12).then_some([x / len, y / len, z / len])?
    };
    Some((depth, axis))
}

/// Оценивает погрешность выпрямления наклонной экструзии с `|ax|,|ay| <= 1e-3 + 1e-9` в `ifc-lite 41.1`.
/// Возвращает `None` при переполнении масштаба `linear_scale` или нефинитном сдвиге (Fail-Closed).
pub(crate) fn extrusion_tilt_chord_error(h: f64, axis: [f64; 3], mat: &DMat4) -> Option<f64> {
    let (az, tilt, ls) = (axis[2].abs(), axis[0].hypot(axis[1]), linear_scale(mat));
    let small_tilt = axis[0].abs() <= 1e-3 + 1e-9 && axis[1].abs() <= 1e-3 + 1e-9;
    let significant = tilt > 1e-9 || ls.is_none_or(|s| tilt * h * s > 1e-6);
    if h > 0.0 && h.is_finite() && small_tilt && significant {
        let s = ls?;
        let val = h * tilt.hypot((1.0 - az).abs()) * s;
        (val.is_finite() && val > 0.0).then_some(val)
    } else {
        Some(0.0)
    }
}

/// Вычисляет верхнюю границу стрелы прогиба хорды `r * (1 - cos(PI / N))` в метрах.
#[must_use]
pub fn circle_chord_error(radius_m: f64, segments: u32) -> f64 {
    let ok = radius_m.is_finite() && radius_m > 0.0;
    let k = 1.0 - (PI / f64::from(segments.max(3))).cos();
    if ok { (radius_m * k).max(0.0) } else { 0.0 }
}

/// Верхняя граница стрелы прогиба дуги с учётом фактической плотности и капа `ifc-lite`.
pub(crate) fn arc_chord_error(r_m: f64, sweep_rad: f64, full_segs: u32, max_segs: u32) -> f64 {
    let sw = sweep_rad.abs().min(TAU);
    if !r_m.is_finite() || r_m <= 0.0 || !sweep_rad.is_finite() || sw <= 0.0 {
        return 0.0;
    }
    if sw >= TAU - 1e-4 {
        return circle_chord_error(r_m, full_segs.min(max_segs).max(3));
    }
    let raw = (f64::from(full_segs.max(3)) * (sw / TAU)).floor();
    let half = (sw / (2.0 * raw.clamp(1.0, f64::from(max_segs.max(1))))).min(PI);
    (r_m * (1.0 - half.cos())).max(0.0)
}

/// Читает характерный радиус (в единицах файла) и кап сегментов `ifc-lite` для профиля.
pub(crate) fn fallback_radius<L: StepSpanLookup + ?Sized>(
    dec: &mut EntityDecoder,
    spans: &L,
    id: Option<u32>,
) -> Option<(f64, u32)> {
    let a = decode_bounded(dec, spans, id?).ok()?;
    let (rad, segs) = match a.ifc_type {
        IfcType::IfcCircleHollowProfileDef => (a.get_float(3)?, CIRCLE_SEGS),
        IfcType::IfcRoundedRectangleProfileDef => (a.get_float(5)?, DISK_SEGS),
        IfcType::IfcEllipseProfileDef => {
            let (x, y) = (a.get_float(3)?, a.get_float(4)?);
            (x.min(y) > 0.0 && x.is_finite() && y.is_finite()).then_some((x.max(y), CIRCLE_SEGS))?
        }
        _ => return None,
    };
    (rad.is_finite() && rad > 0.0).then_some((rad, segs))
}

/// Вычисляет верхнюю оценку растяжения линейной `3×3` части матрицы `m` (`>= 1.0`).
/// Для ортогональных столбцов возвращает точный `max ||c_i||_2`, иначе норму Фробениуса `||A||_F >= ||A||_2`.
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

/// Строит источник `AnalyticRefineSource::SweptArc` для односегментного дугового отвода.
pub(crate) fn build_swept_arc_refine(
    arc: ([f64; 3], [f64; 3], [f64; 3], f64, f64, f64),
    scale: f64,
    r_m: f64,
    mat: &DMat4,
    rot3: DMat3,
) -> Option<AnalyticRefineSource> {
    let (c, n, x, r, sa, sw) = arc;
    let dir_r = r * scale;
    (dir_r > r_m
        && dir_r.is_finite()
        && r_m > 0.0
        && sa.is_finite()
        && sw.is_finite()
        && sw.abs() > 1e-6)
        .then_some(())?;
    let ez = DVec3::from_array(n).try_normalize()?;
    let ey = ez.cross(DVec3::from_array(x)).try_normalize()?;
    let ex = ey.cross(ez).try_normalize()?;
    let rot = DQuat::from_mat3(&(rot3 * DMat3::from_cols(ex, ey, ez))).normalize();
    let wp = DPose3::from_parts(mat.transform_point3(DVec3::from_array(c) * scale), rot);
    is_valid_pose(&wp).then_some(AnalyticRefineSource::SweptArc {
        directrix_radius_m: dir_r,
        tube_radius_m: r_m,
        start_angle: sa,
        sweep_angle: sw,
        world_pose: wp,
    })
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

/// Извлекает пару торцов `PortEndpoint` для Tier B трассы: точно по `SweptArc` или строго
/// для вытянутых (`max_ext >= 3 * mid_ext`) осевых сегментов (без фантомных торцов фитингов).
pub(crate) fn maybe_push_tier_b_endpoints(
    id: EntityId,
    kind: GeoElementKind,
    sys: Option<SystemId>,
    aabb: &Aabb3,
    refine: Option<&AnalyticRefineSource>,
    out: &mut Vec<PortEndpoint>,
) {
    use GeoElementKind as K;
    if !matches!(kind, K::Pipe | K::Duct | K::CableTray) || sys.is_none() {
        return;
    }
    if let Some(&AnalyticRefineSource::SweptArc {
        directrix_radius_m: r,
        start_angle: sa,
        sweep_angle: sw,
        world_pose: wp,
        ..
    }) = refine
    {
        // Замкнутый тор (`|sweep| >= 2π`) не имеет открытых торцов `PortEndpoint`.
        if sw.abs() >= TAU - 1e-4 {
            return;
        }
        let sg = sw.signum();
        for (a, s) in [(sa, -sg), (sa + sw, sg)] {
            let (s_a, c_a) = a.sin_cos();
            let pos = wp.transform_point(DVec3::new(r * c_a, r * s_a, 0.0));
            let ax = (wp.rotation * DVec3::new(-s_a * s, c_a * s, 0.0)).normalize_or_zero();
            if pos.is_finite() && ax.length_squared() > 0.5 {
                out.push(PortEndpoint {
                    entity_id: id,
                    position: pos,
                    axis: Some(ax),
                    system_id: sys,
                });
            }
        }
        return;
    }
    let ext = aabb.extents();
    let mut dims = [ext.x, ext.y, ext.z];
    dims.sort_by(f64::total_cmp);
    if dims[2] >= 3.0 * dims[1] {
        let (ax, half) = dominant_axis(ext * 0.5);
        push_endpoints(id, kind, sys, (aabb.center(), ax, half), out);
    }
}

/// Строит транзитивное замыкание пар `(предок, потомок)` дерева `IfcRelAggregates` для продуктов в `s2e`
/// за `O(|agg| + |out|)` с фильтрацией пустых поддеревьев и лимитом `max_pairs` против `CPU-DoS`.
pub(crate) fn build_transitive_aggregate_pairs(
    agg: &HashMap<u32, Vec<u32>>,
    parents_bottom_up: &[u32],
    s2e: &HashMap<u32, EntityId>,
    max_pairs: usize,
) -> Result<Vec<(EntityId, EntityId)>, GeoError> {
    let mut has_indexed = HashSet::new();
    for &p in parents_bottom_up {
        let keep = agg.get(&p).is_some_and(|ch| {
            ch.iter()
                .any(|c| s2e.contains_key(c) || has_indexed.contains(c))
        });
        if keep {
            has_indexed.insert(p);
        }
    }
    let mut ps: Vec<u32> = agg.keys().copied().collect();
    ps.retain(|id| s2e.contains_key(id) && has_indexed.contains(id));
    ps.sort_unstable();
    let max_steps = max_pairs
        .saturating_mul(MAX_AGGREGATE_DEPTH.saturating_add(1))
        .max(65_536);
    let (mut out, mut stack, mut steps) = (Vec::new(), Vec::new(), 0usize);
    let push_live = |node: u32, st: &mut Vec<u32>| {
        if let Some(ch) = agg.get(&node) {
            for &c in ch.iter().rev() {
                if s2e.contains_key(&c) || has_indexed.contains(&c) {
                    st.push(c);
                }
            }
        }
    };
    for anc in ps {
        let Some(&anc_eid) = s2e.get(&anc) else {
            continue;
        };
        push_live(anc, &mut stack);
        while let Some(desc) = stack.pop() {
            steps = steps.saturating_add(1);
            if steps > max_steps {
                return Err(GeoError::BudgetExceeded(
                    "обход транзитивных пар IfcRelAggregates превышает лимит",
                ));
            }
            if let Some(&desc_eid) = s2e.get(&desc) {
                if out.len() >= max_pairs {
                    return Err(GeoError::BudgetExceeded(
                        "число транзитивных пар IfcRelAggregates превышает лимит",
                    ));
                }
                out.push((anc_eid, desc_eid));
            }
            if has_indexed.contains(&desc) {
                push_live(desc, &mut stack);
            }
        }
    }
    Ok(out)
}

/// Перенумеровывает локальные `SystemId` шарда в уникальные федеративные `(shard_id << 16) | seq`.
pub(crate) fn build_system_remap(
    next_shard_id: usize,
    system_of_product: &HashMap<u32, SystemId>,
) -> Result<HashMap<u32, SystemId>, GeoError> {
    let ovf = |_| GeoError::BudgetExceeded("превышен лимит систем/шардов для SystemId");
    let hi = u32::from(u16::try_from(next_shard_id).map_err(ovf)?) << 16;
    let mut uniq: Vec<u32> = system_of_product.values().map(|s| s.0).collect();
    uniq.sort_unstable();
    uniq.dedup();
    let _ = u16::try_from(uniq.len()).map_err(ovf)?;
    uniq.into_iter()
        .enumerate()
        .map(|(i, gid)| Ok((gid, SystemId(hi | u32::try_from(i + 1).map_err(ovf)?))))
        .collect()
}

/// Проверяет, обозначает ли `RepresentationType` 3D-геометрию тела/поверхности в `ifc-lite 41.1`.
fn is_body_rep_type(ty: &str) -> bool {
    const BODY_TYPES: &str = "Body|SweptSolid|Brep|CSG|Clipping|Tessellation|MappedRepresentation|SolidModel|Surface|SurfaceModel|SurfaceOrSolidModel|Surface3D|AdvancedSurface|SectionedSurface|AdvancedSweptSolid|AdvancedBrep";
    BODY_TYPES.split('|').any(|k| ty.eq_ignore_ascii_case(k))
}

/// Отбирает `#id` элементов основных (`meshed_reps`) и резервных 3D body-представлений продукта.
/// Возвращает `(item_ids, fallback_ids, had_error)` с жёсткими лимитами против `OOM`/`DoS`.
pub(crate) fn collect_product_rep_items<L: StepSpanLookup + ?Sized>(
    product: &DecodedEntity,
    shape: &DecodedEntity,
    decoder: &mut EntityDecoder,
    spans: &L,
) -> Result<(Vec<u32>, Vec<u32>, bool), GeoError> {
    use GeoError as E;
    let list = shape
        .get_list(2)
        .ok_or(E::InvalidGeometry("некорректный список Representations"))?;
    if list.len() > MAX_REPS_PER_PRODUCT {
        return Err(E::BudgetExceeded("число представлений продукта > лимита"));
    }
    let (mut all_reps, mut item_ids, mut err) = (Vec::new(), Vec::new(), false);
    for v in list {
        match v
            .as_entity_ref()
            .and_then(|id| decode_bounded(decoder, spans, id).ok())
        {
            Some(r) => all_reps.push(r),
            None => err = true,
        }
    }
    let mut selected_ids = Vec::new();
    for rep in meshed_reps(product, &all_reps, decoder) {
        selected_ids.push(rep.id);
        let Some(items) = rep.get_list(3) else {
            err = true;
            continue;
        };
        if item_ids.len().saturating_add(items.len()) > MAX_ANALYTIC_WALK_NODES {
            return Err(E::BudgetExceeded("число элементов представления > лимита"));
        }
        let n0 = item_ids.len();
        item_ids.extend(items.iter().filter_map(AttributeValue::as_entity_ref));
        err |= item_ids.len() - n0 != items.len();
    }
    // Резервные 3D-тиры строго по `BodyTier::Mapped | BodyTier::FallBack` из `ifc-lite 41.1`:
    // `Body` с `MappedRepresentation` или `Body-FallBack` с body-типом в 3D-контексте.
    let mut fallback_ids = Vec::new();
    for rep in &all_reps {
        let in_3d = rep
            .get_ref(0)
            .is_none_or(|id| decoder.representation_context_is_3d(id));
        let id_str = rep.get_string(1).map(str::trim);
        let ty_str = rep.get_string(2).map(str::trim);
        let mapped_body = id_str.is_some_and(|s| s.eq_ignore_ascii_case("Body"))
            && ty_str.is_some_and(|t| t.eq_ignore_ascii_case("MappedRepresentation"));
        let fallback_body = id_str.is_some_and(|s| s.eq_ignore_ascii_case("Body-FallBack"))
            && ty_str.is_none_or(|t| t.is_empty() || is_body_rep_type(t));
        let is_fb = !selected_ids.contains(&rep.id)
            && rep.ifc_type == IfcType::IfcShapeRepresentation
            && in_3d
            && (mapped_body || fallback_body);
        if is_fb {
            let Some(items) = rep.get_list(3) else {
                err = true;
                continue;
            };
            let cap = MAX_ANALYTIC_WALK_NODES.saturating_sub(fallback_ids.len());
            if items.len() > cap {
                err = true;
            } else {
                let n0 = fallback_ids.len();
                fallback_ids.extend(items.iter().filter_map(AttributeValue::as_entity_ref));
                err |= fallback_ids.len() - n0 != items.len();
            }
        }
    }
    Ok((item_ids, fallback_ids, err))
}

/// Проверяет, что добавление `add` частей не превысит `max_shard_parts`.
pub(crate) fn check_parts_limit(cur: usize, add: usize, max: usize) -> Result<(), GeoError> {
    let ok = cur.checked_add(add).is_some_and(|n| n <= max);
    ok.then_some(())
        .ok_or(GeoError::BudgetExceeded("превышен max_shard_parts"))
}
