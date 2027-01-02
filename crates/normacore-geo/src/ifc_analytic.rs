//! Извлечение аналитических примитивов Tier A (`Cylinder`/`Cuboid`), расчёт верхней границы
//! ошибки хорды `chord_error_m` и захват источников локального уточнения Tier C (`IFC`).

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use glam::{DMat3, DMat4, DQuat, DVec3};
use glamx::DPose3;
use ifc_lite_core::{DecodedEntity, EntityDecoder, IfcType};
use ifc_lite_geometry::{
    AnalyticCurveSegment as Seg, AnalyticStatus, GeometryRouter, extract_analytic_extrusion,
    extract_swept_disk,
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
/// Максимальное число аналитических примитивов Tier A на один продукт `IFC`.
const MAX_TIER_A_PARTS_PER_ENTITY: usize = 1_024;

/// Результат анализа аналитической геометрии Tier A и метаданных криволинейности для Tier B/C.
#[derive(Debug, Clone, Default)]
pub struct AnalyticExtractResult {
    /// Примитивы Tier A (заполнено строго если весь элемент аналитический без проёмов и булевых).
    pub tier_a_parts: Vec<TlasPart>,
    /// Верхняя граница ошибки хорды в метрах (`0.0` для плоскогранных тел без дуг).
    pub chord_error_m: f64,
    /// Источник точного аналитического или `STEP`-описания для локального уточнения Tier C.
    pub refine_source: Option<Refine>,
    /// Число байт `RawBrepStep`, захваченных этим продуктом (`0`, если подграф не захватывался).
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
    // Отбираем телесные `IfcShapeRepresentation`: `"Body"` или единственное без имени.
    let Some(rep_id) = product.get_ref(6) else {
        return Ok(AnalyticExtractResult::default());
    };
    let shape = decoder.decode_by_id(rep_id);
    let shape = shape.map_err(|e| GeoError::IfcParse(e.to_string()))?;
    let mut bodies = Vec::new();
    let mut unnamed = Vec::new();
    let mut n = 0usize;
    for id in shape.get_refs(2).into_iter().flatten() {
        if let Ok(r) = decoder.decode_by_id(id)
            && r.ifc_type == IfcType::IfcShapeRepresentation
        {
            n += 1;
            match r.get_string(1) {
                Some(t) if t.eq_ignore_ascii_case("Body") => bodies.push(r),
                None | Some("") => unnamed.push(r),
                _ => {}
            }
        }
    }
    if bodies.is_empty() && n == 1 {
        bodies = unnamed;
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
    w.walk_ids(
        bodies.iter().filter_map(|r| r.get_refs(3)).flatten(),
        &pmat,
        0,
    );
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
    in_boolean: bool,     // обход внутри операндов булевой операции
    saw_boolean: bool,    // в представлении продукта встречались булевы операции
    saw_non_rigid: bool,  // в представлении встречался неизометрический `IfcMappedItem`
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
    /// Отключает Tier A и сбрасывает источник Tier C; при `hard` очищает части и ставит `2 мм`.
    fn drop_refine(&mut self, hard: bool) {
        self.can_tier_a = false;
        (self.out.refine_source, self.out.brep_bytes_used) = (None, 0);
        if hard {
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
        let s = &self.st;
        let blocked = self.ctx.has_voids || s.in_boolean || s.saw_boolean || s.saw_non_rigid;
        !blocked && s.leaf_items == 1 && self.out.refine_source.is_none()
    }
    /// Повышает верхнюю границу `chord_error_m` с учётом линейного масштаба `mat`.
    fn bump_chord(&mut self, r: f64, mat: &DMat4) {
        let (n, c) = (self.ctx.chord_segments, COMPLEX_CURVE_CHORD_ERROR_M);
        let err = linear_scale(mat).map_or(c, |ls| circle_chord_error(r * ls, n));
        self.out.chord_error_m = self.out.chord_error_m.max(err);
    }
    /// Добавляет валидированную часть Tier A с мировым `Aabb3` и лимитом числа частей.
    fn push_part(&mut self, prim: Prim, world_pose: DPose3) -> Option<()> {
        if !self.can_tier_a {
            return Some(());
        }
        if self.out.tier_a_parts.len() >= MAX_TIER_A_PARTS_PER_ENTITY {
            self.can_tier_a = false;
            self.out.tier_a_parts.clear();
            return None;
        }
        let kind = TlasPartKind::Analytic(prim);
        let world_aabb = prim.world_aabb(&world_pose).ok()?;
        self.out.tier_a_parts.push(TlasPart {
            kind,
            world_pose,
            world_aabb,
        });
        Some(())
    }
    /// Обходит список `#id` элементов представления под матрицей `mat` с контролем лимита узлов.
    fn walk_ids(&mut self, ids: impl IntoIterator<Item = u32>, mat: &DMat4, depth: usize) {
        for id in ids {
            if self.st.visited_nodes > MAX_ANALYTIC_WALK_NODES {
                return self.drop_refine(true);
            }
            if let Ok(sub) = self.decoder.decode_by_id(id) {
                self.walk_item(&sub, mat, depth);
            } else {
                self.can_tier_a = false;
                self.mark_leaf();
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
                self.mark_leaf();
                false
            }
            T::IfcBooleanResult | T::IfcBooleanClippingResult => {
                self.st.saw_boolean = true;
                self.drop_refine(false);
                let prev = std::mem::replace(&mut self.st.in_boolean, true);
                let ops = [item.get_ref(1), item.get_ref(2)].into_iter().flatten();
                self.walk_ids(ops, mat, depth + 1);
                self.st.in_boolean = prev;
                false
            }
            ty => {
                self.mark_leaf();
                match ty {
                    T::IfcExtrudedAreaSolid => self.walk_extrusion(item, mat).is_some(),
                    T::IfcSweptDiskSolid => self.walk_swept_disk(item, mat).is_some(),
                    T::IfcAdvancedBrep
                    | T::IfcAdvancedBrepWithVoids
                    | T::IfcBSplineSurface
                    | T::IfcBSplineSurfaceWithKnots
                    | T::IfcRationalBSplineSurfaceWithKnots
                    | T::IfcRevolvedAreaSolid
                    | T::IfcRevolvedAreaSolidTapered
                    | T::IfcSurfaceOfRevolution
                    | T::IfcCsgSolid
                    | T::IfcRightCircularCylinder
                    | T::IfcRightCircularCone
                    | T::IfcSphere
                    | T::IfcExtrudedAreaSolidTapered
                    | T::IfcSurfaceCurveSweptAreaSolid
                    | T::IfcFixedReferenceSweptAreaSolid
                    | T::IfcSweptDiskSolidPolygonal => self.capture_brep(),
                    _ => false,
                }
            }
        };
        self.can_tier_a &= ok;
    }
    /// Фиксирует консервативную хорду, захватывает `STEP`-подграф `B-Rep`/`CSG` и возвращает `false`.
    fn capture_brep(&mut self) -> bool {
        self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
        let (c, id) = (self.ctx, self.product_id);
        let cap = STEP_LIM.min(c.max_brep_bytes_remaining);
        let ok = c.capture_brep && !c.has_voids && self.out.refine_source.is_none() && cap > 0;
        if ok && let Ok(b) = extract_step(c.content, id, c.project_id, c.spans, cap) {
            self.out.brep_bytes_used = b.len();
            self.out.refine_source = Some(Refine::RawBrepStep {
                step_id: id,
                model_offset_rtc: c.rtc,
                minimal_ifc_bytes: b,
            });
        }
        false
    }
    /// Обрабатывает `IfcMappedItem` с защитой от циклов `#id` и неизометрических матриц.
    fn walk_mapped(&mut self, item: &DecodedEntity, mat: &DMat4, depth: usize) -> Option<()> {
        if self.st.active_mapped_ids.contains(&item.id) {
            self.drop_refine(true);
            return None;
        }
        let src = self.decoder.decode_by_id(item.get_ref(0)?).ok()?;
        let (r, d) = (self.router, &mut *self.decoder);
        let m = r.resolve_scaled_mapped_item_transform(item, &src, d).ok()?;
        let child = m.map_or(*mat, |a| {
            let mm = DMat4::from_cols_array(&a);
            if rigid_rot(&mm).is_none() {
                self.st.saw_non_rigid = true;
                self.drop_refine(false);
            }
            *mat * mm
        });
        if !child.is_finite() {
            self.drop_refine(true);
            return None;
        }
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
            for seg in prof_raw.loops.iter().flat_map(|lp| &lp.segments) {
                if let Seg::Arc { radius, .. } = seg {
                    self.bump_chord(*radius * scale, mat);
                }
            }
        } else if let Some(rad) = fallback_radius(self.decoder, ext.swept_area_id) {
            self.bump_chord(rad * scale, mat);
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
        let [
            Seg::Arc {
                center,
                normal,
                radius,
                sweep_angle: sw,
                ..
            },
        ] = segs.as_slice()
        else {
            let (prim, pose) = rect_cuboid(segs, (scale, height_m, sign), &total, &rot3)?;
            return self.push_part(prim, pose);
        };
        let (swa, nz) = (sw.abs(), normal[2].abs());
        let ok_a = *radius > 0.0 && radius.is_finite() && swa >= TAU - 1e-4 && swa.is_finite();
        (ok_a && nz.is_finite() && nz >= 1.0 - 1e-6).then_some(())?;
        let r_m = *radius * scale;
        let c_loc = DVec3::from_array(*center) * scale;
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
    /// Анализирует `IfcSweptDiskSolid`: 1-сегментная прямая труба -> `Cylinder`, 1-дуговой отвод -> `SweptArc`.
    fn walk_swept_disk(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        const ERR: f64 = COMPLEX_CURVE_CHORD_ERROR_M;
        let scale = self.router.unit_scale();
        let Ok(disk) = extract_swept_disk(item, self.decoder) else {
            self.out.chord_error_m = self.out.chord_error_m.max(ERR);
            return None;
        };
        let (r_m, lin, segs) = (
            disk.radius * scale,
            linear_scale(mat),
            self.ctx.chord_segments,
        );
        self.bump_chord(r_m, mat);
        for seg in &disk.segments {
            if let Seg::Arc { radius, .. } = seg {
                let err = lin.and_then(|ls| {
                    let (or, tr) = ((*radius * scale + r_m) * ls, r_m * ls);
                    (*radius > 0.0 && r_m > 0.0 && or.is_finite() && tr.is_finite())
                        .then(|| circle_chord_error(or, segs) + circle_chord_error(tr, segs))
                });
                self.out.chord_error_m = self.out.chord_error_m.max(err.unwrap_or(ERR));
            }
        }
        if disk.status != AnalyticStatus::Complete {
            self.out.chord_error_m = self.out.chord_error_m.max(ERR);
            return None;
        }
        let rot3 = rigid_rot(mat)?;
        match disk.segments.as_slice() {
            [
                Seg::Arc {
                    center,
                    normal,
                    x_axis,
                    radius: ar,
                    start_angle: sa,
                    sweep_angle: sw,
                },
            ] if disk.inner_radius.is_none() && self.can_refine() => {
                let dir_r = *ar * scale;
                let ok = dir_r > r_m
                    && dir_r.is_finite()
                    && r_m > 0.0
                    && sa.is_finite()
                    && sw.is_finite()
                    && sw.abs() > 1e-6;
                ok.then_some(())?;
                let ez = DVec3::from_array(*normal).try_normalize()?;
                let ey = ez.cross(DVec3::from_array(*x_axis)).try_normalize()?;
                let ex = ey.cross(ez).try_normalize()?;
                let rot = DQuat::from_mat3(&(rot3 * DMat3::from_cols(ex, ey, ez))).normalize();
                let pos = mat.transform_point3(DVec3::from_array(*center) * scale);
                let world_pose = DPose3::from_parts(pos, rot);
                if is_valid_pose(&world_pose) {
                    self.out.refine_source = Some(Refine::SweptArc {
                        directrix_radius_m: dir_r,
                        tube_radius_m: r_m,
                        start_angle: *sa,
                        sweep_angle: *sw,
                        world_pose,
                    });
                }
                None
            }
            [Seg::Line { start, end }] if disk.inner_radius.is_none() && self.can_tier_a => {
                let p0 = mat.transform_point3(DVec3::from_array(*start) * scale);
                let p1 = mat.transform_point3(DVec3::from_array(*end) * scale);
                let (delta, len) = (p1 - p0, (p1 - p0).length());
                (len.is_finite() && len > 1e-9).then_some(())?;
                let prim = Prim::try_cylinder(0.5 * len, r_m).ok()?;
                let q = DQuat::from_rotation_arc(DVec3::Y, delta / len).normalize();
                self.push_part(prim, DPose3::from_parts((p0 + p1) * 0.5, q))
            }
            _ => None,
        }
    }
}

/// Читает характерный радиус кривизны (в единицах файла) у профиля вне `AnalyticProfile`.
fn fallback_radius(dec: &mut EntityDecoder, id: Option<u32>) -> Option<f64> {
    let a = dec.decode_by_id(id?).ok()?;
    match a.ifc_type {
        IfcType::IfcCircleHollowProfileDef => a.get_float(3),
        IfcType::IfcRoundedRectangleProfileDef => a.get_float(5),
        IfcType::IfcEllipseProfileDef => {
            let (x, y) = (a.get_float(3), a.get_float(4));
            x.zip(y).map(|(p, q)| p.max(q)).or(x).or(y)
        }
        _ => None,
    }
}
