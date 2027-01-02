//! Извлечение аналитических примитивов Tier A (`Cylinder`/`Cuboid`), расчёт верхней границы
//! ошибки хорды `chord_error_m` и захват источников локального уточнения Tier C (`IFC`).

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use glam::{DMat3, DMat4, DQuat, DVec3};
use glamx::DPose3;
use ifc_lite_core::{DecodedEntity, EntityDecoder, IfcType};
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
const MAX_TIER_A_PARTS_PER_ENTITY: usize = 1_024; // лимит частей Tier A на продукт `IFC`
const IFC_LITE_CIRCLE_SEGS: u32 = 36; // сегменты окружности `IfcCircle*`/`IfcEllipse*` (`Medium`)
const IFC_LITE_SWEPT_DISK_SEGS: u32 = 24; // сегменты кольца `IfcSweptDiskSolid` и скруглений
const IFC_LITE_ARC_SEGS_FULL: u32 = 32; // плотность дуг `2D`/`3D` на полный круг (8 на 90°)
const IFC_LITE_DIRECTRIX_ARC_CAP: u32 = 128; // кап сегментов на 3D-дугу направляющей (`directrix.rs`)
const IFC_LITE_PROFILE_ARC_CAP: u32 = 16; // кап сегментов на 2D-дугу профиля (`indexed.rs`)

/// Результат анализа аналитической геометрии Tier A и метаданных криволинейности для Tier B/C.
#[derive(Debug, Clone, Default)]
pub struct AnalyticExtractResult {
    /// Примитивы Tier A (заполнено строго если весь элемент аналитический без проёмов и булевых).
    pub tier_a_parts: Vec<TlasPart>,
    /// Верхняя граница ошибки хорды в метрах (`0.0` для плоскогранных тел без дуг).
    pub chord_error_m: f64,
    /// Источник точного аналитического или `STEP`-описания для локального уточнения Tier C.
    pub refine_source: Option<Refine>,
    /// Байты бюджета `RawBrepStep`, списанные на продукт (подграф или предел `BudgetExceeded`).
    pub brep_bytes_used: usize,
}

/// Контекст шарда для извлечения Tier A, оценки `chord_error_m` и захвата Tier C.
#[derive(Debug, Clone, Copy)]
pub struct AnalyticExtractContext<'a> {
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
    pub spans: &'a HashMap<u32, (usize, usize)>,
}

/// Вычисляет верхнюю границу стрелы прогиба хорды `r * (1 - cos(PI / N))` в метрах.
#[must_use]
pub fn circle_chord_error(radius_m: f64, segments: u32) -> f64 {
    let ok = radius_m.is_finite() && radius_m > 0.0;
    let k = 1.0 - (PI / f64::from(segments.max(3))).cos();
    if ok { (radius_m * k).max(0.0) } else { 0.0 }
}

/// Верхняя граница стрелы прогиба дуги с учётом фактической плотности и капа `ifc-lite`.
#[must_use]
fn arc_chord_error(r_m: f64, sweep_rad: f64, full_segs: u32, max_segs: u32) -> f64 {
    let ok = r_m.is_finite() && r_m > 0.0 && sweep_rad.is_finite() && sweep_rad.abs() > 0.0;
    let sweep = sweep_rad.abs().min(TAU);
    if !ok {
        0.0
    } else if sweep >= TAU - 1e-4 {
        circle_chord_error(r_m, full_segs.min(max_segs).max(3))
    } else {
        let raw = (f64::from(full_segs.max(3)) * (sweep / TAU)).floor();
        let half = (sweep / (2.0 * raw.clamp(1.0, f64::from(max_segs.max(1))))).min(PI);
        (r_m * (1.0 - half.cos())).max(0.0)
    }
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
pub fn try_extract_tier_a_and_meta(
    product: &DecodedEntity,
    decoder: &mut EntityDecoder,
    router: &GeometryRouter,
    ctx: &AnalyticExtractContext<'_>,
) -> Result<AnalyticExtractResult, GeoError> {
    let s = router.unit_scale();
    if router.length_unit_refused() || !s.is_finite() || s <= 0.0 || !ctx.rtc.is_finite() {
        return Err(GeoError::InvalidGeometry("невалидный масштаб IFC или RTC"));
    }
    let raw = router.resolve_scaled_placement_strict(product, decoder);
    let mut pmat = DMat4::from_cols_array(&raw.map_err(|e| GeoError::IfcParse(e.to_string()))?);
    pmat.w_axis -= ctx.rtc.extend(0.0); // вычитаем `RTC` до композиции с локальными сдвигами
    if !pmat.is_finite() {
        return Err(GeoError::InvalidGeometry("неконечная матрица размещения"));
    }
    let Some(rep_id) = product.get_ref(6) else {
        return Ok(AnalyticExtractResult::default());
    };
    let shape = decoder.decode_by_id(rep_id);
    let shape = shape.map_err(|e| GeoError::IfcParse(e.to_string()))?;
    // Отбираем представления тем же правилом, что и тесселятор `ifc-lite-geometry 41.1`.
    let (mut all_reps, mut err) = (Vec::new(), false);
    for id in shape.get_refs(2).into_iter().flatten() {
        decoder
            .decode_by_id(id)
            .map_or_else(|_| err = true, |r| all_reps.push(r));
    }
    let reps = meshed_reps(product, &all_reps, decoder);
    let items: Vec<u32> = reps.filter_map(|r| r.get_refs(3)).flatten().collect();
    let mut w = AnalyticWalker {
        decoder,
        router,
        ctx,
        product_id: product.id,
        can_tier_a: !ctx.has_voids,
        st: WalkState::default(),
        out: AnalyticExtractResult::default(),
    };
    if err {
        w.drop_refine(true);
    }
    w.walk_ids(items, &pmat, 0);
    if !w.can_tier_a {
        w.out.tier_a_parts.clear();
    }
    Ok(w.out)
}

/// Внутренние счётчики и флаги безопасности обхода геометрии одного продукта.
#[derive(Default)]
struct WalkState {
    visited_nodes: usize, // число посещённых узлов (защита от «Billion Laughs»)
    active_mapped_ids: Vec<u32>, // стек активных `IfcMappedItem` для детекции циклов
    analytic_refine_blocked: bool, // запрет `CircularExtrusion`/`SweptArc` (булевы, масштаб, сбой)
    brep_attempted: bool, // `extract_step` уже вызывался на этот продукт (анти-DoS)
    leaf_items: usize,    // число листовых геометрических `IfcRepresentationItem`
}

/// Состояние рекурсивного обхода геометрических `IfcRepresentationItem` одного продукта.
struct AnalyticWalker<'a, 'd> {
    decoder: &'a mut EntityDecoder<'d>, // декодер `IFC` для вложенных ссылок
    router: &'a GeometryRouter,         // роутер геометрии для матриц `IfcMappedItem`
    ctx: &'a AnalyticExtractContext<'a>, // контекст шарда (`rtc`, лимиты, `spans`)
    product_id: u32,                    // `STEP` `#id` обрабатываемого `IfcProduct`
    can_tier_a: bool,                   // допустимость полного перевода в Tier A
    st: WalkState,                      // счётчики защиты от `DoS`, циклов и смешивания Tier C
    out: AnalyticExtractResult,         // накапливаемый результат Tier A / Tier B / Tier C
}

impl AnalyticWalker<'_, '_> {
    /// Отключает Tier A и источник Tier C; при `hard` очищает части, ставит `2 мм` и стопорит `B-Rep`.
    fn drop_refine(&mut self, hard: bool) {
        self.can_tier_a = false;
        self.st.analytic_refine_blocked = true;
        self.out.refine_source = None;
        if hard {
            self.st.brep_attempted = true;
            self.out.tier_a_parts.clear();
            self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
        }
    }
    /// Учитывает листовой элемент; при `> 1` листе сбрасывает не-`B-Rep` источник Tier C.
    fn mark_leaf(&mut self) {
        self.st.leaf_items = self.st.leaf_items.saturating_add(1);
        let brep = matches!(self.out.refine_source, Some(Refine::RawBrepStep { .. }));
        if self.st.leaf_items > 1 && !brep {
            self.out.refine_source = None;
        }
    }
    /// Проверяет строгий контракт захвата `CircularExtrusion`/`SweptArc`.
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
    /// Повышает `chord_error_m` для полной окружности с капом сегментов `max_segs` в `ifc-lite`.
    fn bump_chord_segs(&mut self, r: f64, max_segs: u32, mat: &DMat4) {
        self.bump_arc_chord(r, TAU, max_segs, max_segs, mat);
    }
    /// Добавляет валидированную часть Tier A с мировым `Aabb3` и лимитом числа частей.
    fn push_part(&mut self, prim: Prim, world_pose: DPose3) -> Option<()> {
        if !self.can_tier_a {
            return Some(());
        }
        if self.out.tier_a_parts.len() >= MAX_TIER_A_PARTS_PER_ENTITY {
            self.can_tier_a = false;
            return None;
        }
        self.out.tier_a_parts.push(TlasPart {
            kind: TlasPartKind::Analytic(prim),
            world_pose,
            world_aabb: prim.world_aabb(&world_pose).ok()?,
        });
        Some(())
    }
    /// Обходит список `#id` элементов представления под матрицей `mat` с контролем лимита узлов.
    fn walk_ids(&mut self, ids: impl IntoIterator<Item = u32>, mat: &DMat4, depth: usize) {
        for id in ids {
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
        self.st.visited_nodes = self.st.visited_nodes.saturating_add(1);
        if self.st.visited_nodes > MAX_ANALYTIC_WALK_NODES || depth > MAX_MAPPED_ITEM_DEPTH {
            return self.drop_refine(true);
        }
        let ok = match &item.ifc_type {
            T::IfcMappedItem if self.walk_mapped(item, mat, depth).is_some() => true,
            T::IfcMappedItem => {
                self.drop_refine(true);
                false
            }
            T::IfcBooleanResult | T::IfcBooleanClippingResult => {
                self.drop_refine(false);
                let ops = [item.get_ref(1), item.get_ref(2)].into_iter().flatten();
                self.walk_ids(ops, mat, depth + 1);
                false
            }
            ty => {
                self.mark_leaf();
                match ty {
                    T::IfcExtrudedAreaSolid => self.walk_extrusion(item, mat).is_some(),
                    T::IfcSweptDiskSolid => self.walk_swept_disk(item, mat).is_some(),
                    // Строгий белый список плоскогранных типов без криволинейных граней.
                    T::IfcFacetedBrep
                    | T::IfcFacetedBrepWithVoids
                    | T::IfcTriangulatedFaceSet
                    | T::IfcPolygonalFaceSet
                    | T::IfcBlock
                    | T::IfcRectangularPyramid
                    | T::IfcHalfSpaceSolid
                    | T::IfcPolygonalBoundedHalfSpace
                    | T::IfcBoundingBox => false,
                    _ => self.capture_brep(),
                }
            }
        };
        self.can_tier_a &= ok;
    }
    /// Фиксирует консервативную хорду, однократно захватывает `STEP`-подграф и возвращает `false`.
    fn capture_brep(&mut self) -> bool {
        self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
        let (c, id) = (self.ctx, self.product_id);
        let cap = STEP_LIM.min(c.max_brep_bytes_remaining);
        let ok = !self.st.brep_attempted && c.capture_brep && !c.has_voids && cap > 0;
        if ok && self.out.refine_source.is_none() {
            self.st.brep_attempted = true;
            match extract_step(c.content, id, c.project_id, c.spans, cap) {
                Ok(b) => {
                    self.out.brep_bytes_used = b.len();
                    self.out.refine_source = Some(Refine::RawBrepStep {
                        step_id: id,
                        model_offset_rtc: c.rtc,
                        minimal_ifc_bytes: b,
                    });
                }
                Err(GeoError::BudgetExceeded(_)) => self.out.brep_bytes_used = cap,
                Err(_) => {}
            }
        }
        false
    }
    /// Обрабатывает `IfcMappedItem` с защитой от циклов `#id` и неизометрических матриц.
    fn walk_mapped(&mut self, item: &DecodedEntity, mat: &DMat4, depth: usize) -> Option<()> {
        (!self.st.active_mapped_ids.contains(&item.id)).then_some(())?;
        let src = self.decoder.decode_by_id(item.get_ref(0)?).ok()?;
        let (r, d) = (self.router, &mut *self.decoder);
        let m = r.resolve_scaled_mapped_item_transform(item, &src, d).ok()?;
        let child = m.map_or(*mat, |a| {
            let mm = DMat4::from_cols_array(&a);
            if rigid_rot(&mm).is_none() {
                self.drop_refine(false);
            }
            *mat * mm
        });
        child.is_finite().then_some(())?;
        let rep = self.decoder.decode_by_id(src.get_ref(1)?).ok()?;
        let refs = rep.get_refs(3).filter(|v| !v.is_empty())?;
        self.st.active_mapped_ids.push(item.id);
        self.walk_ids(refs, &child, depth + 1);
        self.st.active_mapped_ids.pop();
        Some(())
    }
    /// Анализирует `IfcExtrudedAreaSolid`: полный круг -> `Cylinder`, прямоугольник -> `Cuboid`.
    fn walk_extrusion(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        use AnalyticStatus::Complete;
        let scale = self.router.unit_scale();
        let ext = extract_analytic_extrusion(item, self.decoder);
        if let Some(prof_raw) = &ext.profile
            && prof_raw.status == Complete
        {
            let mut has_arc = false;
            for seg in prof_raw.loops.iter().flat_map(|lp| &lp.segments) {
                if let Some(a) = as_arc(seg) {
                    has_arc = true;
                    let (mf, cap) = if a.5.abs() >= TAU - 1e-4 {
                        (IFC_LITE_CIRCLE_SEGS, IFC_LITE_CIRCLE_SEGS)
                    } else {
                        (IFC_LITE_ARC_SEGS_FULL, IFC_LITE_PROFILE_ARC_CAP)
                    };
                    self.bump_arc_chord(a.3 * scale, a.5, mf, cap, mat);
                }
            }
            if ext.status != Complete && (has_arc || prof_raw.loops.is_empty()) {
                self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
            }
        } else if let Some((rad, max_segs)) = fallback_radius(self.decoder, ext.swept_area_id) {
            self.bump_chord_segs(rad * scale, max_segs, mat);
        } else {
            self.capture_brep();
        }
        let (prof, depth, axis) = (ext.profile.as_ref()?, ext.depth?, ext.axis_unit_vector?);
        let (height_m, az) = (depth * scale, axis[2].abs());
        let tr = |raw: Option<[f64; 16]>| {
            raw.map_or(DMat4::IDENTITY, |mut arr| {
                (arr[12], arr[13], arr[14]) = (arr[12] * scale, arr[13] * scale, arr[14] * scale);
                DMat4::from_cols_array(&arr)
            })
        };
        let total = *mat * tr(ext.position_matrix) * tr(prof.profile_position);
        let rot3 = rigid_rot(&total)?;
        let ok = ext.status == Complete && prof.status == Complete && prof.loops.len() == 1;
        (ok && height_m.is_finite() && height_m > 0.0 && az.is_finite() && az >= 1.0 - 1e-9)
            .then_some(())?;
        let (sign, segs) = (axis[2].signum(), &prof.loops[0].segments);
        let arc = segs.first().filter(|_| segs.len() == 1).and_then(as_arc);
        let Some(a) = arc else {
            let (prim, pose) = rect_cuboid(segs, (scale, height_m, sign), &total, &rot3)?;
            return self.push_part(prim, pose);
        };
        let (swa, nz) = (a.5.abs(), a.1[2].abs());
        let ok_a = a.3 > 0.0 && a.3.is_finite() && swa >= TAU - 1e-4 && swa.is_finite();
        (ok_a && nz.is_finite() && nz >= 1.0 - 1e-6).then_some(())?;
        let (r_m, c_loc) = (a.3 * scale, DVec3::from_array(a.0) * scale);
        let q0 = DQuat::from_mat3(&rot3);
        let flip = DQuat::from_rotation_x(if sign < 0.0 { PI } else { 0.0 });
        let world_pose = DPose3::from_parts(total.transform_point3(c_loc), (q0 * flip).normalize());
        if self.can_refine() && is_valid_pose(&world_pose) {
            self.out.refine_source = Some(Refine::CircularExtrusion {
                radius_m: r_m,
                height_m,
                start_angle: 0.0,
                sweep_angle: TAU,
                world_pose,
            });
        }
        let c_w = total.transform_point3(c_loc + DVec3::Z * (sign * 0.5 * height_m));
        let cq = (q0 * DQuat::from_rotation_arc(DVec3::Y, DVec3::Z)).normalize();
        let prim = Prim::try_cylinder(0.5 * height_m, r_m).ok()?;
        self.push_part(prim, DPose3::from_parts(c_w, cq))
    }
    /// Анализирует `IfcSweptDiskSolid`: 1-сегментная прямая труба -> `Cylinder`, отвод -> `SweptArc`.
    fn walk_swept_disk(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        const ERR: f64 = COMPLEX_CURVE_CHORD_ERROR_M;
        let scale = self.router.unit_scale();
        let Ok(disk) = extract_swept_disk(item, self.decoder) else {
            self.out.chord_error_m = self.out.chord_error_m.max(ERR);
            return None;
        };
        let (r_m, lin) = (disk.radius * scale, linear_scale(mat));
        let tube_segs = self.ctx.chord_segments.min(IFC_LITE_SWEPT_DISK_SEGS);
        let dir_segs = self.ctx.chord_segments.min(IFC_LITE_ARC_SEGS_FULL);
        self.bump_chord_segs(r_m, IFC_LITE_SWEPT_DISK_SEGS, mat);
        for seg in &disk.segments {
            if let Some(a) = as_arc(seg) {
                let err = lin
                    .and_then(|ls| {
                        let (or, tr) = ((a.3 * scale + r_m) * ls, r_m * ls);
                        let ok = a.3 > 0.0 && r_m > 0.0 && or.is_finite() && tr.is_finite();
                        (ok && a.5.is_finite() && a.5.abs() > 0.0).then(|| {
                            arc_chord_error(or, a.5, dir_segs, IFC_LITE_DIRECTRIX_ARC_CAP)
                                + circle_chord_error(tr, tube_segs)
                        })
                    })
                    .filter(|e| e.is_finite())
                    .unwrap_or(ERR);
                self.out.chord_error_m = self.out.chord_error_m.max(err);
            }
        }
        if disk.status != AnalyticStatus::Complete {
            self.out.chord_error_m = self.out.chord_error_m.max(ERR);
            return None;
        }
        let rot3 = rigid_rot(mat)?;
        let seg = (disk.inner_radius.is_none() && disk.segments.len() == 1)
            .then(|| disk.segments.first())??;
        if let Some(a) = as_arc(seg) {
            let dir_r = a.3 * scale;
            let ok = self.can_refine() && dir_r > r_m && dir_r.is_finite() && r_m > 0.0;
            (ok && a.4.is_finite() && a.5.is_finite() && a.5.abs() > 1e-6).then_some(())?;
            let ez = DVec3::from_array(a.1).try_normalize()?;
            let ey = ez.cross(DVec3::from_array(a.2)).try_normalize()?;
            let ex = ey.cross(ez).try_normalize()?;
            let rot = DQuat::from_mat3(&(rot3 * DMat3::from_cols(ex, ey, ez))).normalize();
            let pos = mat.transform_point3(DVec3::from_array(a.0) * scale);
            let world_pose = DPose3::from_parts(pos, rot);
            if is_valid_pose(&world_pose) {
                self.out.refine_source = Some(Refine::SweptArc {
                    directrix_radius_m: dir_r,
                    tube_radius_m: r_m,
                    start_angle: a.4,
                    sweep_angle: a.5,
                    world_pose,
                });
            }
            return None;
        }
        self.can_tier_a.then_some(())?;
        if let Seg::Line { start, end } = seg {
            let p0 = mat.transform_point3(DVec3::from_array(*start) * scale);
            let p1 = mat.transform_point3(DVec3::from_array(*end) * scale);
            let (delta, len) = (p1 - p0, (p1 - p0).length());
            (len.is_finite() && len > 1e-9).then_some(())?;
            let prim = Prim::try_cylinder(0.5 * len, r_m).ok()?;
            let q = DQuat::from_rotation_arc(DVec3::Y, delta / len).normalize();
            return self.push_part(prim, DPose3::from_parts((p0 + p1) * 0.5, q));
        }
        None
    }
}

/// Читает характерный радиус (в единицах файла) и кап сегментов `ifc-lite` для профиля.
fn fallback_radius(dec: &mut EntityDecoder, id: Option<u32>) -> Option<(f64, u32)> {
    let a = dec.decode_by_id(id?).ok()?;
    let (rad, segs) = match a.ifc_type {
        IfcType::IfcCircleHollowProfileDef => (a.get_float(3)?, IFC_LITE_CIRCLE_SEGS),
        IfcType::IfcRoundedRectangleProfileDef => (a.get_float(5)?, IFC_LITE_SWEPT_DISK_SEGS),
        IfcType::IfcEllipseProfileDef => {
            let (x, y) = (a.get_float(3)?, a.get_float(4)?);
            (x.is_finite() && y.is_finite() && x > 0.0 && y > 0.0).then_some(())?;
            (x.max(y), IFC_LITE_CIRCLE_SEGS)
        }
        _ => return None,
    };
    (rad.is_finite() && rad > 0.0).then_some((rad, segs))
}
