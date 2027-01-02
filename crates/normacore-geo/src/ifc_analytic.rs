//! Извлечение аналитических примитивов Tier A (`Cylinder`/`Cuboid`), расчёт верхней границы
//! ошибки хорды `chord_error_m` и захват источников локального уточнения Tier C (`IFC`).

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use glam::{DMat3, DMat4, DQuat, DVec3, DVec4};
use glamx::DPose3;
use ifc_lite_core::{DecodedEntity, EntityDecoder, IfcType};
use ifc_lite_geometry::{
    AnalyticCurveSegment as Seg, AnalyticStatus, GeometryRouter, extract_analytic_extrusion,
    extract_swept_disk,
};

use crate::ifc_relations::extract_minimal_step_subgraph as extract_step;
use crate::model::{AnalyticRefineSource as Refine, TlasPart, TlasPartKind};
use crate::primitives::AnalyticPrimitive as Prim;
use crate::types::{GeoError, MAX_STEP_SUBGRAPH_BYTES as STEP_LIM, is_valid_pose};

/// Консервативная оценка ошибки хорды для сложных криволинейных `B-Rep`/`NURBS`/тел вращения (2 мм).
pub const COMPLEX_CURVE_CHORD_ERROR_M: f64 = 0.002;
/// Максимальная глубина вложенности `IfcMappedItem` при обходе геометрических представлений.
pub const MAX_MAPPED_ITEM_DEPTH: usize = 16;

/// Результат анализа аналитической геометрии Tier A и метаданных криволинейности для Tier B/C.
#[derive(Debug, Clone, Default)]
pub struct AnalyticExtractResult {
    /// Примитивы Tier A (заполнено строго если весь элемент аналитический без проёмов и булевых).
    pub tier_a_parts: Vec<TlasPart>,
    /// Верхняя граница ошибки хорды в метрах (`0.0` для плоскогранных тел без дуг).
    pub chord_error_m: f64,
    /// Источник точного аналитического или `STEP`-описания для локального уточнения Tier C.
    pub refine_source: Option<Refine>,
}

/// Контекст шарда для извлечения Tier A, оценки `chord_error_m` и захвата Tier C.
#[derive(Debug, Clone, Copy)]
pub struct AnalyticExtractContext<'a> {
    /// Наличие проёмов (`IfcRelVoidsElement`) у элемента — запрещает переход в Tier A.
    pub has_voids: bool,
    /// Единый `RTC`-сдвиг шарда в координатах федерации (`f64`, метры).
    pub rtc: DVec3,
    /// Число сегментов окружности в тесселяции `ifc-lite` для расчёта `chord_error_m`.
    pub chord_segments: u32,
    /// Сохранять ли минимальный `STEP`-подграф для `IfcAdvancedBrep`/`NURBS`.
    pub capture_brep: bool,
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
    if !radius_m.is_finite() || radius_m <= 0.0 {
        return 0.0;
    }
    (radius_m * (1.0 - (PI / f64::from(segments.max(3))).cos())).max(0.0)
}

/// Извлекает примитивы Tier A, ошибку хорды и источник Tier C для одного продукта `IFC`.
pub fn try_extract_tier_a_and_meta(
    product: &DecodedEntity,
    decoder: &mut EntityDecoder,
    router: &GeometryRouter,
    ctx: &AnalyticExtractContext<'_>,
) -> Result<AnalyticExtractResult, GeoError> {
    if router.length_unit_refused() {
        return Err(GeoError::InvalidGeometry("единица длины IFC отклонена"));
    }
    let s = router.unit_scale();
    if !s.is_finite() || s <= 0.0 || !ctx.rtc.is_finite() {
        return Err(GeoError::InvalidGeometry("невалидный масштаб IFC или RTC"));
    }
    let raw = router
        .resolve_scaled_placement_strict(product, decoder)
        .map_err(|e| GeoError::IfcParse(e.to_string()))?;
    let mut pmat = DMat4::from_cols_array(&raw);
    // Вычитаем `RTC` до композиции с локальными сдвигами для максимальной точности `f64`.
    pmat.w_axis -= ctx.rtc.extend(0.0);
    if !pmat.is_finite() {
        return Err(GeoError::InvalidGeometry("неконечная матрица размещения"));
    }
    let reps = body_reps(product, decoder)?;
    let mut w = AnalyticWalker {
        decoder,
        router,
        ctx,
        product_id: product.id,
        can_tier_a: !ctx.has_voids,
        out: AnalyticExtractResult::default(),
    };
    for id in reps.iter().filter_map(|r| r.get_refs(3)).flatten() {
        match w.decoder.decode_by_id(id) {
            Ok(item) => w.walk_item(&item, &pmat, 0),
            Err(_) => w.can_tier_a = false,
        }
    }
    if !w.can_tier_a || w.out.tier_a_parts.is_empty() {
        w.out.tier_a_parts.clear();
    }
    Ok(w.out)
}

/// Отбирает телесные `IfcShapeRepresentation` (`"Body"` или единственное без идентификатора;
/// `"Axis"`, `"FootPrint"`, `"Box"`, `"Annotation"`, `"Clearance"`, `"Reference"` отбрасываются).
fn body_reps(
    product: &DecodedEntity,
    dec: &mut EntityDecoder,
) -> Result<Vec<DecodedEntity>, GeoError> {
    // `IfcProduct.Representation`=6, `IfcProductDefinitionShape.Representations`=2, `Ident`=1.
    let Some(rep_id) = product.get_ref(6) else {
        return Ok(Vec::new());
    };
    let shape = dec
        .decode_by_id(rep_id)
        .map_err(|e| GeoError::IfcParse(e.to_string()))?;
    let (mut bodies, mut unnamed, mut count) = (Vec::new(), Vec::new(), 0usize);
    for id in shape.get_refs(2).into_iter().flatten() {
        if let Ok(rep) = dec.decode_by_id(id)
            && rep.ifc_type == IfcType::IfcShapeRepresentation
        {
            count += 1;
            match rep.get_string(1) {
                Some(ident) if ident.eq_ignore_ascii_case("Body") => bodies.push(rep),
                None | Some("") => unnamed.push(rep),
                Some(_) => {}
            }
        }
    }
    Ok(if bodies.is_empty() && count == 1 {
        unnamed
    } else {
        bodies
    })
}

/// Состояние рекурсивного обхода геометрических `IfcRepresentationItem` одного продукта.
struct AnalyticWalker<'a, 'd> {
    /// Декодер `IFC` для разрешения вложенных ссылок и `IfcMappedItem`.
    decoder: &'a mut EntityDecoder<'d>,
    /// Роутер геометрии для вычисления преобразований `IfcMappedItem`.
    router: &'a GeometryRouter,
    /// Контекст шарда (`rtc`, `chord_segments`, `capture_brep`, `spans`).
    ctx: &'a AnalyticExtractContext<'a>,
    /// `STEP` `#id` обрабатываемого продукта `IfcProduct`.
    product_id: u32,
    /// Признак допустимости полного перевода продукта в Tier A.
    can_tier_a: bool,
    /// Накапливаемый результат извлечения Tier A и метаданных Tier B/C.
    out: AnalyticExtractResult,
}

impl AnalyticWalker<'_, '_> {
    /// Декодирует сущность по ссылочному атрибуту `i`.
    fn decode_ref(&mut self, e: &DecodedEntity, i: usize) -> Option<DecodedEntity> {
        e.get_ref(i)
            .and_then(|id| self.decoder.decode_by_id(id).ok())
    }
    /// Повышает верхнюю границу `chord_error_m` по радиусу кривизны в метрах.
    fn bump_chord(&mut self, r: f64) {
        let err = circle_chord_error(r, self.ctx.chord_segments);
        self.out.chord_error_m = self.out.chord_error_m.max(err);
    }
    /// Добавляет валидированную аналитическую часть Tier A с мировым `Aabb3`.
    fn push_part(&mut self, prim: Prim, world_pose: DPose3) -> Option<()> {
        let world_aabb = prim.world_aabb(&world_pose).ok()?;
        self.out.tier_a_parts.push(TlasPart {
            kind: TlasPartKind::Analytic(prim),
            world_pose,
            world_aabb,
        });
        Some(())
    }
    /// Обходит один `IfcRepresentationItem` под мировой матрицей `mat`.
    fn walk_item(&mut self, item: &DecodedEntity, mat: &DMat4, depth: usize) {
        use IfcType as T;
        let ok = depth <= MAX_MAPPED_ITEM_DEPTH
            && match item.ifc_type {
                T::IfcMappedItem => self.walk_mapped(item, mat, depth).is_some(),
                T::IfcBooleanResult | T::IfcBooleanClippingResult => {
                    self.can_tier_a = false;
                    for i in [1, 2] {
                        if let Some(op) = self.decode_ref(item, i) {
                            self.walk_item(&op, mat, depth + 1);
                        }
                    }
                    false
                }
                T::IfcExtrudedAreaSolid => self.walk_extrusion(item, mat).is_some(),
                T::IfcSweptDiskSolid => self.walk_swept_disk(item, mat).is_some(),
                T::IfcAdvancedBrep
                | T::IfcAdvancedBrepWithVoids
                | T::IfcBSplineSurface
                | T::IfcBSplineSurfaceWithKnots
                | T::IfcRationalBSplineSurfaceWithKnots
                | T::IfcRevolvedAreaSolid
                | T::IfcRevolvedAreaSolidTapered
                | T::IfcSurfaceOfRevolution => {
                    self.capture_brep();
                    false
                }
                _ => false,
            };
        if !ok {
            self.can_tier_a = false;
        }
    }
    /// Фиксирует консервативную ошибку хорды и захватывает минимальный `STEP`-подграф `B-Rep`.
    fn capture_brep(&mut self) {
        self.out.chord_error_m = self.out.chord_error_m.max(COMPLEX_CURVE_CHORD_ERROR_M);
        let (c, id) = (self.ctx, self.product_id);
        if c.capture_brep
            && self.out.refine_source.is_none()
            && let Ok(b) = extract_step(c.content, id, c.project_id, c.spans, STEP_LIM)
        {
            self.out.refine_source = Some(Refine::RawBrepStep {
                step_id: id,
                model_offset_rtc: c.rtc,
                minimal_ifc_bytes: b,
            });
        }
    }
    /// Обрабатывает `IfcMappedItem`, композируя `MappingTarget · MappingOrigin` с `mat`.
    fn walk_mapped(&mut self, item: &DecodedEntity, mat: &DMat4, depth: usize) -> Option<()> {
        let src = self.decode_ref(item, 0)?;
        let (r, d) = (self.router, &mut *self.decoder);
        let m = r.resolve_scaled_mapped_item_transform(item, &src, d).ok()?;
        let child = m.map_or(*mat, |a| {
            let mm = DMat4::from_cols_array(&a);
            if rigid_rot(&mm).is_none() {
                self.can_tier_a = false;
            }
            *mat * mm
        });
        let rep = self.decode_ref(&src, 1)?;
        for id in rep.get_refs(3).filter(|v| !v.is_empty())? {
            match self.decoder.decode_by_id(id) {
                Ok(sub) => self.walk_item(&sub, &child, depth + 1),
                Err(_) => self.can_tier_a = false,
            }
        }
        Some(())
    }
    /// Анализирует `IfcExtrudedAreaSolid`: полный круг -> `Cylinder`, прямоугольник -> `Cuboid`.
    fn walk_extrusion(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        let s = self.router.unit_scale();
        let ext = extract_analytic_extrusion(item, self.decoder);
        if let Some(p) = &ext.profile
            && p.status == AnalyticStatus::Complete
        {
            for seg in p.loops.iter().flat_map(|l| &l.segments) {
                if let Seg::Arc { radius, .. } = seg {
                    self.bump_chord(*radius * s);
                }
            }
        } else if let Some(r) = fallback_radius(self.decoder, ext.swept_area_id) {
            self.bump_chord(r * s);
        }
        let (prof, depth, axis) = (ext.profile.as_ref()?, ext.depth?, ext.axis_unit_vector?);
        let h = depth * s;
        let tr = |raw: Option<[f64; 16]>| {
            raw.map_or(DMat4::IDENTITY, |mut a| {
                (a[12], a[13], a[14]) = (a[12] * s, a[13] * s, a[14] * s);
                DMat4::from_cols_array(&a)
            })
        };
        let total = *mat * tr(ext.position_matrix) * tr(prof.profile_position);
        let rot3 = rigid_rot(&total)?;
        let status_ok =
            ext.status == AnalyticStatus::Complete && prof.status == AnalyticStatus::Complete;
        let az = axis[2].abs();
        if !status_ok
            || prof.loops.len() != 1
            || !h.is_finite()
            || h <= 0.0
            || !az.is_finite()
            || az < 1.0 - 1e-9
        {
            return None;
        }
        let (sign, segs) = (axis[2].signum(), &prof.loops[0].segments);
        let (prim, pose) = if let [
            Seg::Arc {
                center,
                normal,
                radius,
                sweep_angle,
                ..
            },
        ] = segs.as_slice()
        {
            let (sw, nz) = (sweep_angle.abs(), normal[2].abs());
            let ok_arc = radius.is_finite() && *radius > 0.0 && sw.is_finite() && sw >= TAU - 1e-4;
            if !ok_arc || !nz.is_finite() || nz < 1.0 - 1e-6 {
                return None;
            }
            let (radius_m, c_loc) = (*radius * s, DVec3::from_array(*center) * s);
            let base_q = DQuat::from_mat3(&rot3);
            let flip = DQuat::from_rotation_x(if sign < 0.0 { PI } else { 0.0 });
            let world_pose =
                DPose3::from_parts(total.transform_point3(c_loc), (base_q * flip).normalize());
            if self.out.refine_source.is_none() && is_valid_pose(&world_pose) {
                self.out.refine_source = Some(Refine::CircularExtrusion {
                    radius_m,
                    height_m: h,
                    start_angle: 0.0,
                    sweep_angle: TAU,
                    world_pose,
                });
            }
            let c_w = total.transform_point3(c_loc + DVec3::Z * (sign * 0.5 * h));
            let cq = (base_q * DQuat::from_rotation_arc(DVec3::Y, DVec3::Z)).normalize();
            let prim = Prim::try_cylinder(0.5 * h, radius_m).ok()?;
            (prim, DPose3::from_parts(c_w, cq))
        } else {
            rect_cuboid(segs, (s, h, sign), &total, &rot3)?
        };
        if self.can_tier_a {
            self.push_part(prim, pose)?;
        }
        Some(())
    }
    /// Анализирует `IfcSweptDiskSolid`: прямая труба -> `Cylinder`, 1-дуговой отвод -> `SweptArc`.
    fn walk_swept_disk(&mut self, item: &DecodedEntity, mat: &DMat4) -> Option<()> {
        let s = self.router.unit_scale();
        let disk = extract_swept_disk(item, self.decoder).ok()?;
        let r_m = disk.radius * s;
        self.bump_chord(r_m);
        if disk.status != AnalyticStatus::Complete || disk.segments.is_empty() {
            return None;
        }
        let mut has_arc = false;
        for seg in &disk.segments {
            if let Seg::Arc { radius, .. } = seg {
                has_arc = true;
                self.bump_chord(r_m.max(*radius * s));
            }
        }
        let rot3 = rigid_rot(mat)?;
        if has_arc {
            if disk.inner_radius.is_none() {
                self.add_swept_arc(mat, &rot3, r_m, &disk.segments);
            }
            return None;
        }
        if disk.inner_radius.is_some() || !self.can_tier_a {
            return None;
        }
        for seg in &disk.segments {
            let Seg::Line { start, end } = seg else {
                return None;
            };
            let p0 = mat.transform_point3(DVec3::from_array(*start) * s);
            let p1 = mat.transform_point3(DVec3::from_array(*end) * s);
            let (delta, len) = (p1 - p0, (p1 - p0).length());
            if !len.is_finite() || len <= 1e-9 {
                return None;
            }
            let prim = Prim::try_cylinder(0.5 * len, r_m).ok()?;
            let q = DQuat::from_rotation_arc(DVec3::Y, delta / len).normalize();
            self.push_part(prim, DPose3::from_parts((p0 + p1) * 0.5, q))?;
        }
        Some(())
    }
    /// Приводит 1-дуговой отвод `IfcSweptDiskSolid` к канону `SweptArc` (дуга в `XY`, нормаль `+Z`).
    fn add_swept_arc(&mut self, mat: &DMat4, rot3: &DMat3, r: f64, segs: &[Seg]) {
        if self.out.refine_source.is_some() {
            return;
        }
        let [
            Seg::Arc {
                center,
                normal,
                x_axis,
                radius,
                start_angle: a0,
                sweep_angle: sw,
            },
        ] = segs
        else {
            return;
        };
        let s = self.router.unit_scale();
        let dr = *radius * s;
        let radii_ok = dr.is_finite() && r > 0.0 && dr > r;
        let angles_ok = a0.is_finite() && sw.is_finite() && sw.abs() > 1e-6;
        let ez = DVec3::from_array(*normal).normalize_or_zero();
        let ey = ez.cross(DVec3::from_array(*x_axis)).normalize_or_zero();
        let ex = ey.cross(ez).normalize_or_zero();
        let axes_ok = ex.is_normalized() && ey.is_normalized() && ez.is_normalized();
        if !radii_ok || !angles_ok || !axes_ok {
            return;
        }
        let rot = DQuat::from_mat3(&(*rot3 * DMat3::from_cols(ex, ey, ez))).normalize();
        let p = DPose3::from_parts(mat.transform_point3(DVec3::from_array(*center) * s), rot);
        if is_valid_pose(&p) {
            self.out.refine_source = Some(Refine::SweptArc {
                directrix_radius_m: dr,
                tube_radius_m: r,
                start_angle: *a0,
                sweep_angle: *sw,
                world_pose: p,
            });
        }
    }
}

/// Читает характерный радиус кривизны (в единицах файла) у профиля вне `AnalyticProfile`.
fn fallback_radius(dec: &mut EntityDecoder, id: Option<u32>) -> Option<f64> {
    use IfcType as T;
    let a = dec.decode_by_id(id?).ok()?;
    match a.ifc_type {
        T::IfcCircleHollowProfileDef => a.get_float(3),
        T::IfcRoundedRectangleProfileDef => a.get_float(5),
        T::IfcEllipseProfileDef => {
            let (x, y) = (a.get_float(3), a.get_float(4));
            x.zip(y).map(|(p, q)| p.max(q)).or(x).or(y)
        }
        _ => None,
    }
}

/// Проверяет аффинную жёсткость (`SO(3)`: `|R^T R - I| <= 1e-5`, `det > 0.999`, строка 3 = `[0,0,0,1]`).
fn rigid_rot(m: &DMat4) -> Option<DMat3> {
    if !m.is_finite() || (m.row(3) - DVec4::W).abs().max_element() > 1e-9 {
        return None;
    }
    let r = DMat3::from_mat4(*m);
    let g = r.transpose() * r - DMat3::IDENTITY;
    let err = g.x_axis.abs().max(g.y_axis.abs()).max(g.z_axis.abs());
    let det = r.determinant();
    (err.max_element() <= 1e-5 && det > 0.999 && det < 1.001).then_some(r)
}

/// Проверяет 4 отрезка профиля на замкнутый ортогональный прямоугольник и строит `Cuboid` Tier A.
fn rect_cuboid(
    segs: &[Seg],
    dims: (f64, f64, f64),
    mat: &DMat4,
    rot3: &DMat3,
) -> Option<(Prim, DPose3)> {
    let (scale, height, sign) = dims;
    if segs.len() != 4 {
        return None;
    }
    let (mut pts, mut ends) = ([DVec3::ZERO; 4], [DVec3::ZERO; 4]);
    for (i, seg) in segs.iter().enumerate() {
        let Seg::Line { start, end } = seg else {
            return None;
        };
        (pts[i], ends[i]) = (
            DVec3::from_array(*start) * scale,
            DVec3::from_array(*end) * scale,
        );
    }
    let z0 = pts[0].z;
    let closed = (0..4).all(|i| {
        pts[i].is_finite()
            && (pts[i].z - z0).abs() <= 1e-6
            && (ends[i] - pts[(i + 1) % 4]).length() <= 1e-5
    });
    let (edge_u, edge_v) = (pts[1] - pts[0], pts[3] - pts[0]);
    let (len_u, len_v) = (edge_u.length(), edge_v.length());
    let tol = 1e-5 * len_u.max(len_v).max(1.0);
    let ok = closed && len_u > 1e-6 && len_v > 1e-6 && (pts[2] - pts[1] - edge_v).length() <= tol;
    if !ok || (edge_u / len_u).dot(edge_v / len_v).abs() > 1e-5 {
        return None;
    }
    let ax_u = edge_u / len_u;
    let ax_v = DVec3::Z.cross(ax_u).normalize();
    let quat = DQuat::from_mat3(&(*rot3 * DMat3::from_cols(ax_u, ax_v, DVec3::Z))).normalize();
    let center_w =
        mat.transform_point3(pts[0] + (edge_u + edge_v) * 0.5 + DVec3::Z * (sign * 0.5 * height));
    let prim = Prim::try_cuboid(DVec3::new(0.5 * len_u, 0.5 * len_v, 0.5 * height)).ok()?;
    Some((prim, DPose3::from_parts(center_w, quat)))
}
