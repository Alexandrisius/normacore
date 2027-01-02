//! Извлечение аналитических примитивов Tier A (`Cylinder`/`Cuboid`), расчёт верхней границы
//! ошибки хорды `chord_error_m` и захват источников локального уточнения Tier C (`IFC`).

use std::collections::{HashMap, hash_map::RandomState};
use std::f64::consts::{PI, TAU};
use std::hash::BuildHasher;

use glam::{DMat3, DMat4, DQuat, DVec3};
use glamx::DPose3;
use ifc_lite_core::{AttributeValue, DecodedEntity, EntityDecoder, IfcType};
use ifc_lite_geometry::{
    AnalyticCurveSegment as Seg, AnalyticStatus, GeometryRouter, extract_analytic_extrusion,
    extract_swept_disk, representation::meshed_representations_with_context as meshed_reps,
};

use crate::ifc_ingest_helpers::{linear_scale, rect_cuboid, rigid_rot};
use crate::ifc_relations::extract_minimal_step_subgraph as extract_step;
use crate::model::{AnalyticRefineSource as Refine, TlasPart, TlasPartKind};
use crate::primitives::AnalyticPrimitive as Prim;
use crate::types::{GeoError, MAX_STEP_SUBGRAPH_BYTES as STEP_LIM, is_valid_pose};

/// Консервативная оценка ошибки хорды для сложных криволинейных `B-Rep`/`NURBS`/`CSG` (2 мм).
pub const COMPLEX_CURVE_CHORD_ERROR_M: f64 = 0.002;
/// Максимальная глубина вложенности `IfcMappedItem` при обходе геометрических представлений.
pub const MAX_MAPPED_ITEM_DEPTH: usize = 16;
/// Максимальное суммарное число узлов геометрии на один продукт (защита от «Billion Laughs»).
pub const MAX_ANALYTIC_WALK_NODES: usize = 4_096;
/// Максимальное число `IfcShapeRepresentation` у одного продукта `IFC` (защита от `OOM`/`DoS`).
pub const MAX_REPS_PER_PRODUCT: usize = 64;
const MAX_TIER_A_PARTS_PER_ENTITY: usize = 1_024; // лимит частей Tier A на продукт `IFC`
const CIRCLE_SEGS: u32 = 36; // сегменты окружности `IfcCircle*`/`IfcEllipse*` (`ifc-lite Medium`)
const DISK_SEGS: u32 = 24; // сегменты кольца `IfcSweptDiskSolid`, сферы и скруглений (`ifc-lite`)
const ARC_SEGS: u32 = 32; // плотность дуг `2D`/`3D` на полный круг (8 на 90°, `ifc-lite`)
const ARC_CAP: u32 = 16; // кап сегментов на дугу профиля/направляющей (`ifc-lite`, `16`)

/// Результат анализа аналитической геометрии Tier A и метаданных криволинейности для Tier B/C.
#[derive(Debug, Clone, Default)]
pub struct AnalyticExtractResult {
    /// Примитивы Tier A (заполнено строго если весь элемент аналитический без проёмов и булевых).
    pub tier_a_parts: Vec<TlasPart>,
    /// Верхняя граница ошибки хорды в метрах (`0.0` для плоскогранных тел без дуг).
    pub chord_error_m: f64,
    /// Есть криволинейная геометрия с неизвестным точным радиусом — масштабировать `chord_error_m` по габариту меша.
    pub has_unbounded_curvature: bool,
    /// Источник точного аналитического или `STEP`-описания для локального уточнения Tier C.
    pub refine_source: Option<Refine>,
    /// Байты бюджета `RawBrepStep`, списанные на продукт (подграф или предел `BudgetExceeded`).
    pub brep_bytes_used: usize,
}

/// Контекст шарда для извлечения Tier A, оценки `chord_error_m` и захвата Tier C.
#[derive(Debug)]
pub struct AnalyticExtractContext<'a, S = RandomState> {
    /// Наличие проёмов (`IfcRelVoidsElement`) у элемента — запрещает Tier A и Tier C без вырезов.
    pub has_voids: bool,
    /// Единый `RTC`-сдвиг шарда в координатах федерации (`f64`, метры).
    pub rtc: DVec3,
    /// Число сегментов окружности в тесселяции `ifc-lite` для расчёта `chord_error_m`.
    pub chord_segments: u32,
    /// Сохранять ли минимальный `STEP`-подграф для `IfcAdvancedBrep`/`NURBS`/`CSG`.
    pub capture_brep: bool,
    /// Суммарный остаток бюджета байт `RawBrepStep` на шард.
    pub max_brep_bytes_remaining: usize,
    /// Сырые байты исходного `IFC`-файла для извлечения минимального `STEP`-подграфа.
    pub content: &'a [u8],
    /// `STEP` `#id` корневого `IfcProject` (если присутствует в файле).
    pub project_id: Option<u32>,
    /// Карта байтовых срезов всех `STEP`-сущностей `step_id -> (start, end)`.
    pub spans: &'a HashMap<u32, (usize, usize), S>,
}

// Реализуем `Copy`/`Clone` вручную без ограничения `S: Copy`/`S: Clone` (ссылка `&HashMap` всегда `Copy`).
impl<S> Copy for AnalyticExtractContext<'_, S> {}
impl<S> Clone for AnalyticExtractContext<'_, S> {
    fn clone(&self) -> Self {
        *self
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
fn arc_chord_error(r_m: f64, sweep_rad: f64, full_segs: u32, max_segs: u32) -> f64 {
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

/// Распакованные поля `Seg::Arc`: `(центр, нормаль, ось X, радиус, start_angle, sweep_angle)`.
struct ArcSeg([f64; 3], [f64; 3], [f64; 3], f64, f64, f64);

/// Извлекает распакованные параметры дуги `Seg::Arc` или возвращает `None` для отрезка.
fn as_arc(seg: &Seg) -> Option<ArcSeg> {
    match *seg {
        Seg::Arc {
            center: c,
            normal: n,
            x_axis: x,
            radius: r,
            start_angle: sa,
            sweep_angle: sw,
        } => Some(ArcSeg(c, n, x, r, sa, sw)),
        Seg::Line { .. } => None,
    }
}

/// Извлекает примитивы Tier A, ошибку хорды и источник Tier C для одного продукта `IFC`.
pub fn try_extract_tier_a_and_meta<S: BuildHasher>(
    product: &DecodedEntity,
    decoder: &mut EntityDecoder,
    router: &GeometryRouter,
    ctx: &AnalyticExtractContext<'_, S>,
) -> Result<AnalyticExtractResult, GeoError> {
    let (s, bdg) = (router.unit_scale(), GeoError::BudgetExceeded);
    let inv = GeoError::InvalidGeometry;
    if router.length_unit_refused() || !s.is_finite() || s <= 0.0 || !ctx.rtc.is_finite() {
        return Err(inv("невалидный масштаб IFC или RTC"));
    }
    let raw = router.resolve_scaled_placement_strict(product, decoder);
    let mut pmat = DMat4::from_cols_array(&raw.map_err(|e| GeoError::IfcParse(e.to_string()))?);
    pmat.w_axis -= ctx.rtc.extend(0.0); // вычитаем `RTC` до композиции с локальными сдвигами
    if !pmat.is_finite() {
        return Err(inv("неконечная матрица размещения"));
    }
    if product.get(6).is_none_or(AttributeValue::is_null) {
        return Ok(AnalyticExtractResult::default());
    }
    let Some(rep_id) = product.get_ref(6) else {
        return Err(inv("некорректная ссылка Representation"));
    };
    let shape = decoder.decode_by_id(rep_id);
    let shape = shape.map_err(|e| GeoError::IfcParse(e.to_string()))?;
    // Отбираем представления тем же правилом, что и тесселятор `ifc-lite-geometry 41.1`.
    let (mut all_reps, mut item_ids, mut err) = (Vec::new(), Vec::new(), false);
    if let Some(list) = shape.get_list(2) {
        if list.len() > MAX_REPS_PER_PRODUCT {
            return Err(bdg("число представлений продукта превышает лимит"));
        }
        for id in list.iter().filter_map(AttributeValue::as_entity_ref) {
            let r = decoder.decode_by_id(id);
            r.map_or_else(|_| err = true, |v| all_reps.push(v));
        }
    }
    for list in meshed_reps(product, &all_reps, decoder).filter_map(|r| r.get_list(3)) {
        if item_ids.len().saturating_add(list.len()) > MAX_ANALYTIC_WALK_NODES {
            return Err(bdg("число элементов представления превышает лимит"));
        }
        item_ids.extend(list.iter().filter_map(AttributeValue::as_entity_ref));
    }
    let mut w = AnalyticWalker {
        decoder,
        router,
        ctx,
        product_id: product.id,
        can_tier_a: !ctx.has_voids,
        st: WalkState::default(),
        out: AnalyticExtractResult::default(),
    };
    err.then(|| w.drop_refine(true));
    w.walk_ids(item_ids, &pmat, 0);
    (!w.can_tier_a).then(|| w.out.tier_a_parts.clear());
    Ok(w.out)
}

/// Внутренние счётчики и флаги безопасности обхода геометрии одного продукта.
#[derive(Default)]
struct WalkState {
    visited_nodes: usize, // число посещённых узлов (защита от «Billion Laughs»)
    active_mapped_ids: Vec<u32>, // стек активных `IfcMappedItem` для детекции циклов
    analytic_refine_blocked: bool, // запрет `SweptArc` (булевы, масштаб, сбой)
    brep_attempted: bool, // `extract_step` уже вызывался на этот продукт (анти-DoS)
    leaf_items: usize,    // число листовых геометрических `IfcRepresentationItem`
}

/// Состояние рекурсивного обхода геометрических `IfcRepresentationItem` одного продукта.
struct AnalyticWalker<'a, 'd, S: BuildHasher> {
    decoder: &'a mut EntityDecoder<'d>, // декодер `IFC` для вложенных ссылок
    router: &'a GeometryRouter,         // роутер геометрии для матриц `IfcMappedItem`
    ctx: &'a AnalyticExtractContext<'a, S>, // контекст шарда (`rtc`, лимиты, `spans`)
    product_id: u32,                    // `STEP` `#id` обрабатываемого `IfcProduct`
    can_tier_a: bool,                   // допустимость полного перевода в Tier A
    st: WalkState,                      // счётчики защиты от `DoS`, циклов и смешивания Tier C
    out: AnalyticExtractResult,         // накапливаемый результат Tier A / Tier B / Tier C
}

impl<S: BuildHasher> AnalyticWalker<'_, '_, S> {
    /// Отключает Tier A и аналитический Tier C; при `hard` сбрасывает `B-Rep`, кривизну и `2 мм`.
    fn drop_refine(&mut self, hard: bool) {
        (self.can_tier_a, self.st.analytic_refine_blocked) = (false, true);
        if hard {
            (self.st.brep_attempted, self.out.refine_source) = (true, None);
            self.out.tier_a_parts.clear();
            self.out.has_unbounded_curvature = true;
            self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
        } else if !matches!(self.out.refine_source, Some(Refine::RawBrepStep { .. })) {
            self.out.refine_source = None;
        }
    }
    /// Проверяет, что опциональная ссылка `id` декодируется в сущность типа `ty`.
    fn is_t(&mut self, id: Option<u32>, ty: &IfcType) -> bool {
        id.is_some_and(|i| matches!(self.decoder.decode_by_id(i), Ok(e) if e.ifc_type == *ty))
    }
    /// Проверяет строгий контракт захвата аналитического Tier C `SweptArc`.
    fn can_refine(&self) -> bool {
        let blocked = self.ctx.has_voids || self.st.analytic_refine_blocked;
        !blocked && self.st.leaf_items == 1 && self.out.refine_source.is_none()
    }
    /// Повышает `chord_error_m` для дуги с учётом масштаба `mat` и капа сегментов `ifc-lite`.
    fn bump_arc_chord(&mut self, r: f64, sw: f64, max_full: u32, cap: u32, mat: &DMat4) {
        let full = self.ctx.chord_segments.min(max_full);
        let err = linear_scale(mat)
            .filter(|ls| (r * ls).is_finite() && r * ls > 0.0 && sw.is_finite() && sw.abs() > 0.0)
            .map(|ls| arc_chord_error(r * ls, sw, full, cap))
            .filter(|e| e.is_finite())
            .unwrap_or(COMPLEX_CURVE_CHORD_ERROR_M);
        self.out.chord_error_m = self.out.chord_error_m.max(err);
    }
    /// Добавляет валидированную часть Tier A с мировым `Aabb3` и лимитом числа частей.
    fn push_part(&mut self, prim: Prim, world_pose: DPose3) -> Option<()> {
        if !self.can_tier_a {
            return Some(());
        }
        self.can_tier_a = self.out.tier_a_parts.len() < MAX_TIER_A_PARTS_PER_ENTITY;
        self.can_tier_a.then_some(())?;
        self.out.tier_a_parts.push(TlasPart {
            kind: TlasPartKind::Analytic(prim),
            world_pose,
            world_aabb: prim.world_aabb(&world_pose).ok()?,
        });
        Some(())
    }
    /// Обходит список `#id` под матрицей `mat`, списывая лимит узлов до декодирования.
    fn walk_ids(&mut self, ids: impl IntoIterator<Item = u32>, mat: &DMat4, depth: usize) {
        for id in ids {
            self.st.visited_nodes = self.st.visited_nodes.saturating_add(1);
            if self.st.visited_nodes > MAX_ANALYTIC_WALK_NODES {
                return self.drop_refine(true);
            }
            match self.decoder.decode_by_id(id) {
                Ok(sub) => self.walk_item(&sub, mat, depth),
                Err(_) => self.drop_refine(true),
            }
        }
    }
    /// Обходит один `IfcRepresentationItem` под мировой матрицей `mat` с защитой от `DoS` и циклов.
    fn walk_item(&mut self, item: &DecodedEntity, mat: &DMat4, depth: usize) {
        use IfcType as T;
        if self.st.visited_nodes > MAX_ANALYTIC_WALK_NODES || depth > MAX_MAPPED_ITEM_DEPTH {
            return self.drop_refine(true);
        }
        match &item.ifc_type {
            T::IfcMappedItem if self.walk_mapped(item, mat, depth).is_some() => return,
            T::IfcMappedItem => return self.drop_refine(true),
            T::IfcBooleanResult | T::IfcBooleanClippingResult | T::IfcCsgSolid => {
                self.drop_refine(false);
                let (csg, r) = (item.ifc_type == T::IfcCsgSolid, |i| item.get_ref(i));
                csg.then(|| self.capture_brep());
                let ops = if csg { [r(0), None] } else { [r(1), r(2)] };
                return self.walk_ids(ops.into_iter().flatten(), mat, depth + 1);
            }
            _ => {}
        }
        self.st.leaf_items = self.st.leaf_items.saturating_add(1);
        let is_raw = matches!(self.out.refine_source, Some(Refine::RawBrepStep { .. }));
        (self.st.leaf_items > 1 && !is_raw).then(|| self.out.refine_source = None);
        self.can_tier_a &= match &item.ifc_type {
            T::IfcExtrudedAreaSolid => self.walk_extrusion(item, mat).is_some(),
            T::IfcSweptDiskSolid => self.walk_swept_disk(item, mat).is_some(),
            T::IfcSphere => {
                if let Some(r) = item.get_float(1).map(|r| r * self.router.unit_scale()) {
                    self.bump_arc_chord(r, TAU, DISK_SEGS, DISK_SEGS, mat);
                }
                self.capture_brep()
            }
            // Строгий белый список плоскогранных типов без криволинейных граней.
            T::IfcHalfSpaceSolid | T::IfcPolygonalBoundedHalfSpace
                if self.is_t(item.get_ref(0), &T::IfcPlane)
                    && (item.ifc_type == T::IfcHalfSpaceSolid
                        || self.is_t(item.get_ref(3), &T::IfcPolyline)) =>
            {
                false
            }
            T::IfcFacetedBrep
            | T::IfcFacetedBrepWithVoids
            | T::IfcTriangulatedFaceSet
            | T::IfcPolygonalFaceSet
            | T::IfcBlock
            | T::IfcRectangularPyramid
            | T::IfcBoundingBox => false,
            _ => self.capture_brep(),
        };
    }
    /// Однократно захватывает `STEP`-подграф в `RawBrepStep` без изменения `chord_error_m`.
    fn try_capture_step_only(&mut self) {
        let (c, cap) = (self.ctx, STEP_LIM.min(self.ctx.max_brep_bytes_remaining));
        let ok = !self.st.brep_attempted && c.capture_brep && !c.has_voids && cap > 0;
        if ok && self.out.refine_source.is_none() {
            self.st.brep_attempted = true;
            match extract_step(c.content, self.product_id, c.project_id, c.spans, cap) {
                Ok(b) => {
                    self.out.brep_bytes_used = b.len();
                    self.out.refine_source = Some(Refine::RawBrepStep {
                        step_id: self.product_id,
                        model_offset_rtc: c.rtc,
                        minimal_ifc_bytes: b,
                    });
                }
                Err(GeoError::BudgetExceeded(_)) => self.out.brep_bytes_used = cap,
                Err(_) => {}
            }
        }
    }
    /// Фиксирует кривизну и консервативную хорду, однократно захватывает `STEP`-подграф (`false`).
    fn capture_brep(&mut self) -> bool {
        self.out.has_unbounded_curvature = true;
        self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
        self.try_capture_step_only();
        false
    }
    /// Обрабатывает `IfcMappedItem` с защитой от циклов `#id`, масштаба и обхода лимита узлов.
    fn walk_mapped(&mut self, item: &DecodedEntity, mat: &DMat4, depth: usize) -> Option<()> {
        (!self.st.active_mapped_ids.contains(&item.id)).then_some(())?;
        let src = self.decoder.decode_by_id(item.get_ref(0)?).ok()?;
        let (r, d) = (self.router, &mut *self.decoder);
        let m = r.resolve_scaled_mapped_item_transform(item, &src, d).ok()?;
        let mm = m.map_or(DMat4::IDENTITY, |a| DMat4::from_cols_array(&a));
        (m.is_some() && rigid_rot(&mm).is_none()).then(|| self.drop_refine(false));
        let child = *mat * mm;
        child.is_finite().then_some(())?;
        let rep = self.decoder.decode_by_id(src.get_ref(1)?).ok()?;
        let list = rep.get_list(3).filter(|l| !l.is_empty())?;
        if self.st.visited_nodes.saturating_add(list.len()) > MAX_ANALYTIC_WALK_NODES {
            self.st.visited_nodes = MAX_ANALYTIC_WALK_NODES.saturating_add(1);
            self.drop_refine(true);
            return None;
        }
        let refs = rep.get_refs(3).unwrap_or_default();
        let v = &mut self.st.visited_nodes;
        *v = v.saturating_add(list.len().saturating_sub(refs.len()));
        (!refs.is_empty()).then_some(())?;
        self.st.active_mapped_ids.push(item.id);
        self.walk_ids(refs, &child, depth + 1);
        self.st.active_mapped_ids.pop();
        Some(())
    }
    /// Анализирует `IfcExtrudedAreaSolid`: круг -> `Cylinder`, прям. -> `Cuboid`, дуги -> `RawBrepStep`.
    fn walk_extrusion(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        use AnalyticStatus::Complete;
        let (scale, mut has_arc) = (self.router.unit_scale(), false);
        let ext = extract_analytic_extrusion(item, self.decoder);
        if let Some(p) = ext.profile.as_ref().filter(|p| p.status == Complete) {
            let is_circle = self.is_t(ext.swept_area_id, &IfcType::IfcCircleProfileDef);
            let (cp, ap) = ((CIRCLE_SEGS, CIRCLE_SEGS), (ARC_SEGS, ARC_CAP));
            let arcs = p.loops.iter().flat_map(|lp| &lp.segments);
            for a in arcs.filter_map(as_arc) {
                has_arc = true;
                let full = is_circle && a.5.abs() >= TAU - 1e-4;
                let (mf, cap) = if full { cp } else { ap };
                self.bump_arc_chord(a.3 * scale, a.5, mf, cap, mat);
            }
            if ext.status != Complete && (has_arc || p.loops.is_empty()) {
                self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
            }
        } else if let Some((rad, max_segs)) = fallback_radius(self.decoder, ext.swept_area_id) {
            self.bump_arc_chord(rad * scale, TAU, max_segs, max_segs, mat);
            self.try_capture_step_only();
        } else {
            self.capture_brep();
        }
        let done = (|| -> Option<()> {
            let (prof, depth, axis) = (ext.profile.as_ref()?, ext.depth?, ext.axis_unit_vector?);
            let (h, az) = (depth * scale, axis[2].abs());
            let tr = |r: Option<[f64; 16]>| {
                let mut m = r.map_or(DMat4::IDENTITY, |a| DMat4::from_cols_array(&a));
                m.w_axis = (m.w_axis.truncate() * scale).extend(m.w_axis.w);
                m
            };
            let total = *mat * tr(ext.position_matrix) * tr(prof.profile_position);
            let rot3 = rigid_rot(&total)?;
            let ok = ext.status == Complete && prof.status == Complete && prof.loops.len() == 1;
            (ok && h > 0.0 && h.is_finite() && (az - 1.0).abs() <= 1e-9).then_some(())?;
            let (sign, segs) = (axis[2].signum(), &prof.loops[0].segments);
            let Some(a) = segs.first().filter(|_| segs.len() == 1).and_then(as_arc) else {
                let (prim, pose) = rect_cuboid(segs, (scale, h, sign), &total, &rot3)?;
                return self.push_part(prim, pose);
            };
            let (swa, nz, r_m) = (a.5.abs(), a.1[2].abs(), a.3 * scale);
            let ok_r = a.3 > 0.0 && r_m > 0.0 && r_m.is_finite() && a.5.is_finite();
            (ok_r && (swa - TAU).abs() <= 1e-4 && (nz - 1.0).abs() <= 1e-6).then_some(())?;
            let (c_loc, q0) = (DVec3::from_array(a.0) * scale, DQuat::from_mat3(&rot3));
            let c_w = total.transform_point3(c_loc + DVec3::Z * (sign * 0.5 * h));
            let cq = (q0 * DQuat::from_rotation_arc(DVec3::Y, DVec3::Z)).normalize();
            let prim = Prim::try_cylinder(0.5 * h, r_m).ok()?;
            self.push_part(prim, DPose3::from_parts(c_w, cq))
        })();
        (done.is_none() && has_arc).then(|| self.try_capture_step_only());
        done
    }
    /// Анализирует `IfcSweptDiskSolid`: прямая -> `Cylinder`, отвод -> `SweptArc`, прочее -> `RawBrepStep`.
    fn walk_swept_disk(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        let scale = self.router.unit_scale();
        let Ok(disk) = extract_swept_disk(item, self.decoder) else {
            self.capture_brep();
            return None;
        };
        let (r_m, cs) = (disk.radius * scale, self.ctx.chord_segments);
        let (lin, n_tube, n_dir) = (linear_scale(mat), cs.min(DISK_SEGS), cs.min(ARC_SEGS));
        self.bump_arc_chord(r_m, TAU, n_tube, n_tube, mat);
        for a in disk.segments.iter().filter_map(as_arc) {
            let e = lin.and_then(|ls| {
                let (or, tr) = ((a.3 * scale + r_m) * ls, r_m * ls);
                let ok = a.3 > 0.0 && r_m > 0.0 && or.is_finite() && a.5.is_finite() && a.5 != 0.0;
                let v = arc_chord_error(or, a.5, n_dir, ARC_CAP) + circle_chord_error(tr, n_tube);
                (ok && v.is_finite()).then_some(v)
            });
            let err = e.unwrap_or(COMPLEX_CURVE_CHORD_ERROR_M);
            self.out.chord_error_m = self.out.chord_error_m.max(err);
        }
        if disk.status != AnalyticStatus::Complete {
            self.capture_brep();
            return None;
        }
        let single = disk.inner_radius.is_none() && disk.segments.len() == 1;
        let done = (|| -> Option<bool> {
            let (rot3, seg) = (rigid_rot(mat)?, single.then(|| disk.segments.first())??);
            if let Some(a) = as_arc(seg) {
                let dir_r = a.3 * scale;
                let ok = self.can_refine() && dir_r > r_m && dir_r.is_finite() && r_m > 0.0;
                (ok && a.4.is_finite() && a.5.is_finite() && a.5.abs() > 1e-6).then_some(())?;
                let (ez, v3) = (DVec3::from_array(a.1).try_normalize()?, DVec3::from_array);
                let ey = ez.cross(v3(a.2)).try_normalize()?;
                let ex = ey.cross(ez).try_normalize()?;
                let rot = DQuat::from_mat3(&(rot3 * DMat3::from_cols(ex, ey, ez))).normalize();
                let wp = DPose3::from_parts(mat.transform_point3(v3(a.0) * scale), rot);
                is_valid_pose(&wp).then_some(())?;
                self.out.refine_source = Some(Refine::SweptArc {
                    directrix_radius_m: dir_r,
                    tube_radius_m: r_m,
                    start_angle: a.4,
                    sweep_angle: a.5,
                    world_pose: wp,
                });
                return Some(false);
            }
            let (&Seg::Line { start, end }, true) = (seg, self.can_tier_a) else {
                return None;
            };
            let p0 = mat.transform_point3(DVec3::from_array(start) * scale);
            let p1 = mat.transform_point3(DVec3::from_array(end) * scale);
            let (delta, len) = (p1 - p0, (p1 - p0).length());
            (len.is_finite() && len > 1e-9).then_some(())?;
            let prim = Prim::try_cylinder(0.5 * len, r_m).ok()?;
            let q = DQuat::from_rotation_arc(DVec3::Y, delta / len).normalize();
            self.push_part(prim, DPose3::from_parts((p0 + p1) * 0.5, q))?;
            Some(true)
        })();
        done.is_none().then(|| self.try_capture_step_only());
        (done == Some(true)).then_some(())
    }
}

/// Читает характерный радиус (в единицах файла) и кап сегментов `ifc-lite` для профиля.
fn fallback_radius(dec: &mut EntityDecoder, id: Option<u32>) -> Option<(f64, u32)> {
    let a = dec.decode_by_id(id?).ok()?;
    let (rad, segs) = match a.ifc_type {
        IfcType::IfcCircleHollowProfileDef => (a.get_float(3)?, CIRCLE_SEGS),
        IfcType::IfcRoundedRectangleProfileDef => (a.get_float(5)?, DISK_SEGS),
        IfcType::IfcEllipseProfileDef => {
            let (x, y) = (a.get_float(3)?, a.get_float(4)?);
            (x.is_finite() && y.is_finite() && x > 0.0 && y > 0.0).then_some(())?;
            (x.max(y), CIRCLE_SEGS)
        }
        _ => return None,
    };
    (rad.is_finite() && rad > 0.0).then_some((rad, segs))
}
