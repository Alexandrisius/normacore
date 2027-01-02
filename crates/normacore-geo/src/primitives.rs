//! Ограничивающие объёмы `Aabb3` и валидированные аналитические примитивы Tier A
//! (`AnalyticPrimitive`: `Cylinder` с плоскими торцами и `Cuboid`/OBB, строго `f64`).

use glam::{DMat3, DVec3};
use glamx::DPose3;
use parry3d_f64::query::PointQuery;
use parry3d_f64::shape::{Cuboid, Cylinder};
use serde::{Deserialize, Deserializer, Serialize};

use crate::types::GeoError;

/// Осевыровненный ограничивающий параллелепипед в `f64` (метры) с гарантией `min <= max` и конечности.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Aabb3 {
    /// Минимальный угол по осям `(x, y, z)`.
    min: DVec3,
    /// Максимальный угол по осям `(x, y, z)`.
    max: DVec3,
}

/// Непроверенный DTO для валидирующей десериализации `Aabb3`.
#[derive(Deserialize)]
struct RawAabb3 {
    /// Минимальный угол.
    min: DVec3,
    /// Максимальный угол.
    max: DVec3,
}

impl<'de> Deserialize<'de> for Aabb3 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawAabb3::deserialize(deserializer)?;
        Self::try_new(raw.min, raw.max).map_err(serde::de::Error::custom)
    }
}

impl Aabb3 {
    /// Создаёт `Aabb3` с проверкой конечности всех координат и инварианта `min <= max`.
    pub fn try_new(min: DVec3, max: DVec3) -> Result<Self, GeoError> {
        if !min.is_finite() || !max.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечные координаты Aabb3"));
        }
        if min.x > max.x || min.y > max.y || min.z > max.z {
            return Err(GeoError::InvalidGeometry("Aabb3: min больше max"));
        }
        Ok(Self { min, max })
    }

    /// Строит `Aabb3` по непустому срезу конечных 3D-точек.
    pub fn from_points(points: &[DVec3]) -> Result<Self, GeoError> {
        let Some(&first) = points.first() else {
            return Err(GeoError::InvalidGeometry("пустой набор точек для Aabb3"));
        };
        if !first.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечная точка в Aabb3"));
        }
        let (mut min, mut max) = (first, first);
        for &p in &points[1..] {
            if !p.is_finite() {
                return Err(GeoError::InvalidGeometry("неконечная точка в Aabb3"));
            }
            min = min.min(p);
            max = max.max(p);
        }
        Ok(Self { min, max })
    }

    /// Возвращает минимальный угол `Aabb3`.
    #[must_use]
    pub const fn min(&self) -> DVec3 {
        self.min
    }

    /// Возвращает максимальный угол `Aabb3`.
    #[must_use]
    pub const fn max(&self) -> DVec3 {
        self.max
    }

    /// Возвращает центр параллелепипеда `Aabb3`.
    #[must_use]
    pub fn center(&self) -> DVec3 {
        (self.min + self.max) * 0.5
    }

    /// Возвращает полные размеры `(dx, dy, dz)` по осям в метрах.
    #[must_use]
    pub fn extents(&self) -> DVec3 {
        self.max - self.min
    }

    /// Объединяет два `Aabb3` в минимальный охватывающий параллелепипед.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    /// Проверяет замкнутое пересечение (включая касание граней) двух `Aabb3`.
    #[must_use]
    pub fn intersects(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }

    /// Возвращает параллелепипед пересечения двух `Aabb3`, если они пересекаются.
    #[must_use]
    pub fn intersection_box(&self, other: &Self) -> Option<Self> {
        let lo = self.min.max(other.min);
        let hi = self.max.min(other.max);
        (lo.x <= hi.x && lo.y <= hi.y && lo.z <= hi.z).then_some(Self { min: lo, max: hi })
    }

    /// Расширяет `Aabb3` на неотрицательный отступ `margin_m` по всем 3 осям.
    pub fn expanded(&self, margin_m: f64) -> Result<Self, GeoError> {
        if !margin_m.is_finite() || margin_m < 0.0 {
            return Err(GeoError::InvalidGeometry(
                "отступ расширения Aabb3 обязан быть конечным и >= 0",
            ));
        }
        let d = DVec3::splat(margin_m);
        Self::try_new(self.min - d, self.max + d)
    }

    /// Вычисляет минимальное евклидово расстояние между двумя `Aabb3` (`0.0` при пересечении).
    #[must_use]
    pub fn min_distance_to(&self, other: &Self) -> f64 {
        let dx = (self.min.x - other.max.x)
            .max(other.min.x - self.max.x)
            .max(0.0);
        let dy = (self.min.y - other.max.y)
            .max(other.min.y - self.max.y)
            .max(0.0);
        let dz = (self.min.z - other.max.z)
            .max(other.min.z - self.max.z)
            .max(0.0);
        (dx * dx + dy * dy + dz * dz).sqrt()
    }

    /// Нарезает вытянутый `1D`-элемент (`max_extent > max_len_m` и `max_extent >= 3 * mid_extent`)
    /// на смежные сегменты длиной `<= max_len_m` (не более `max_segments`) для защиты `rstar`.
    pub fn split_long_axis(
        &self,
        max_len_m: f64,
        max_segments: usize,
    ) -> Result<Vec<Self>, GeoError> {
        if !max_len_m.is_finite() || max_len_m <= 0.0 || max_segments == 0 {
            return Err(GeoError::InvalidGeometry(
                "некорректные параметры нарезки Aabb3",
            ));
        }
        let ext = self.extents();
        let mut sorted = [ext.x, ext.y, ext.z];
        sorted.sort_by(f64::total_cmp);
        let (mid_ext, max_ext) = (sorted[1], sorted[2]);
        if max_ext <= max_len_m || max_ext < 3.0 * mid_ext {
            return Ok(vec![*self]);
        }
        let axis = if ext.x >= ext.y && ext.x >= ext.z {
            0usize
        } else if ext.y >= ext.z {
            1usize
        } else {
            2usize
        };
        let mut k = 1usize;
        while k < max_segments
            && max_ext > u32::try_from(k).map_or(f64::INFINITY, f64::from) * max_len_m
        {
            k += 1;
        }
        let lo_arr = self.min.to_array();
        let hi_arr = self.max.to_array();
        let span = hi_arr[axis] - lo_arr[axis];
        let k_f64 = u32::try_from(k).map_or(f64::from(u32::MAX), f64::from);
        let mut out = Vec::with_capacity(k);
        for idx in 0..k {
            let t0 = u32::try_from(idx).map_or(0.0, f64::from) / k_f64;
            let t1 = if idx + 1 == k {
                1.0
            } else {
                u32::try_from(idx + 1).map_or(1.0, f64::from) / k_f64
            };
            let mut seg_lo = lo_arr;
            let mut seg_hi = hi_arr;
            seg_lo[axis] = lo_arr[axis] + span * t0;
            seg_hi[axis] = lo_arr[axis] + span * t1;
            out.push(Self::try_new(
                DVec3::from_array(seg_lo),
                DVec3::from_array(seg_hi),
            )?);
        }
        Ok(out)
    }
}

/// Внутреннее представление аналитического примитива Tier A (0,000 мм ошибки хорды).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
enum AnalyticKind {
    /// Прямой круговой цилиндр с плоскими торцами (вдоль локальной оси Y в `parry3d-f64`, НЕ `Capsule`!).
    Cylinder {
        /// Половина высоты цилиндра в метрах (`> 0`).
        half_height: f64,
        /// Радиус поперечного сечения в метрах (`> 0`).
        radius: f64,
    },
    /// Прямоугольный параллелепипед (`Cuboid`/OBB), центрированный в начале локальной системы.
    Cuboid {
        /// Полуразмеры по осям `(hx, hy, hz)` в метрах (`> 0`).
        half_extents: DVec3,
    },
}

/// Точный аналитический примитив Tier A (строго валидируемый: `> 0.0`, конечный, без `Capsule`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct AnalyticPrimitive(AnalyticKind);

/// Непроверенный DTO для валидирующей десериализации `AnalyticPrimitive`.
#[derive(Deserialize)]
enum RawAnalyticPrimitive {
    /// Цилиндр с плоскими торцами.
    Cylinder {
        /// Половина высоты.
        half_height: f64,
        /// Радиус.
        radius: f64,
    },
    /// Прямоугольный параллелепипед.
    Cuboid {
        /// Полуразмеры.
        half_extents: DVec3,
    },
}

impl<'de> Deserialize<'de> for AnalyticPrimitive {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match RawAnalyticPrimitive::deserialize(deserializer)? {
            RawAnalyticPrimitive::Cylinder {
                half_height,
                radius,
            } => Self::try_cylinder(half_height, radius).map_err(serde::de::Error::custom),
            RawAnalyticPrimitive::Cuboid { half_extents } => {
                Self::try_cuboid(half_extents).map_err(serde::de::Error::custom)
            }
        }
    }
}

impl AnalyticPrimitive {
    /// Создаёт валидированный прямой цилиндр Tier A (ось `Y` в `parry3d-f64`, плоские торцы).
    pub fn try_cylinder(half_height: f64, radius: f64) -> Result<Self, GeoError> {
        if !half_height.is_finite() || !radius.is_finite() || half_height <= 0.0 || radius <= 0.0 {
            return Err(GeoError::InvalidGeometry(
                "Cylinder требует конечные half_height > 0 и radius > 0",
            ));
        }
        Ok(Self(AnalyticKind::Cylinder {
            half_height,
            radius,
        }))
    }

    /// Создаёт валидированный прямоугольный параллелепипед `Cuboid` Tier A.
    pub fn try_cuboid(half_extents: DVec3) -> Result<Self, GeoError> {
        if !half_extents.is_finite()
            || half_extents.x <= 0.0
            || half_extents.y <= 0.0
            || half_extents.z <= 0.0
        {
            return Err(GeoError::InvalidGeometry(
                "Cuboid требует конечные half_extents > 0 по всем осям",
            ));
        }
        Ok(Self(AnalyticKind::Cuboid { half_extents }))
    }

    /// Возвращает параметры цилиндра `(half_height, radius)`, если это `Cylinder`.
    #[must_use]
    pub const fn as_cylinder(&self) -> Option<(f64, f64)> {
        match self.0 {
            AnalyticKind::Cylinder {
                half_height,
                radius,
            } => Some((half_height, radius)),
            AnalyticKind::Cuboid { .. } => None,
        }
    }

    /// Возвращает полуразмеры `half_extents`, если это `Cuboid`.
    #[must_use]
    pub const fn as_cuboid(&self) -> Option<DVec3> {
        match self.0 {
            AnalyticKind::Cuboid { half_extents } => Some(half_extents),
            AnalyticKind::Cylinder { .. } => None,
        }
    }

    /// Конвертирует цилиндр в `parry3d_f64::shape::Cylinder`.
    #[must_use]
    pub fn to_parry_cylinder(&self) -> Option<Cylinder> {
        self.as_cylinder().map(|(h, r)| Cylinder::new(h, r))
    }

    /// Конвертирует параллелепипед в `parry3d_f64::shape::Cuboid`.
    #[must_use]
    pub fn to_parry_cuboid(&self) -> Option<Cuboid> {
        self.as_cuboid().map(Cuboid::new)
    }

    /// Вычисляет локальный `Aabb3` примитива в его собственной системе координат.
    #[must_use]
    pub fn local_aabb(&self) -> Aabb3 {
        let he = match self.0 {
            AnalyticKind::Cylinder {
                half_height,
                radius,
            } => DVec3::new(radius, half_height, radius),
            AnalyticKind::Cuboid { half_extents } => half_extents,
        };
        Aabb3 { min: -he, max: he }
    }

    /// Вычисляет точный мировой `Aabb3` примитива под твёрдотельной позой `pose` (`DPose3`).
    pub fn world_aabb(&self, pose: &DPose3) -> Result<Aabb3, GeoError> {
        if !pose.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечная поза DPose3"));
        }
        let half = match self.0 {
            AnalyticKind::Cylinder {
                half_height,
                radius,
            } => {
                // Точная полуширина проекции цилиндра с осью `u` на каждую координатную ось.
                let u = (pose.rotation * DVec3::Y).normalize_or_zero();
                let sx = half_height * u.x.abs() + radius * (1.0 - u.x * u.x).max(0.0).sqrt();
                let sy = half_height * u.y.abs() + radius * (1.0 - u.y * u.y).max(0.0).sqrt();
                let sz = half_height * u.z.abs() + radius * (1.0 - u.z * u.z).max(0.0).sqrt();
                DVec3::new(sx, sy, sz)
            }
            AnalyticKind::Cuboid { half_extents } => {
                let m = DMat3::from_quat(pose.rotation);
                let abs_m = DMat3::from_cols(m.x_axis.abs(), m.y_axis.abs(), m.z_axis.abs());
                abs_m * half_extents
            }
        };
        Aabb3::try_new(pose.translation - half, pose.translation + half)
    }

    /// Проверяет точную принадлежность мировой точки `pt` выпуклому телу Tier A (`solid`).
    #[must_use]
    pub fn contains_world_point(&self, pose: &DPose3, pt: DVec3) -> bool {
        if !pose.is_finite() || !pt.is_finite() {
            return false;
        }
        match self.0 {
            AnalyticKind::Cylinder {
                half_height,
                radius,
            } => Cylinder::new(half_height, radius).contains_point(pose, pt),
            AnalyticKind::Cuboid { half_extents } => {
                Cuboid::new(half_extents).contains_point(pose, pt)
            }
        }
    }

    /// Вычисляет неотрицательное расстояние от мировой точки `pt` до поверхности примитива.
    #[must_use]
    pub fn surface_distance_to_world_point(&self, pose: &DPose3, pt: DVec3) -> f64 {
        let proj = match self.0 {
            AnalyticKind::Cylinder {
                half_height,
                radius,
            } => Cylinder::new(half_height, radius).project_point(pose, pt, false),
            AnalyticKind::Cuboid { half_extents } => {
                Cuboid::new(half_extents).project_point(pose, pt, false)
            }
        };
        (pt - proj.point).length()
    }

    /// Возвращает набор репрезентативных точек (центр и опорные точки) для проверок вложенности.
    #[must_use]
    pub fn sample_world_points(&self, pose: &DPose3) -> Vec<DVec3> {
        let mut pts = vec![pose.translation];
        match self.0 {
            AnalyticKind::Cylinder { half_height, .. } => {
                let offset = pose.rotation * DVec3::new(0.0, half_height * 0.5, 0.0);
                pts.push(pose.translation + offset);
                pts.push(pose.translation - offset);
            }
            AnalyticKind::Cuboid { half_extents } => {
                let q = half_extents * 0.5;
                for &v in &[
                    DVec3::new(q.x, 0.0, 0.0),
                    DVec3::new(-q.x, 0.0, 0.0),
                    DVec3::new(0.0, q.y, 0.0),
                    DVec3::new(0.0, -q.y, 0.0),
                    DVec3::new(0.0, 0.0, q.z),
                    DVec3::new(0.0, 0.0, -q.z),
                ] {
                    pts.push(pose.transform_point(v));
                }
            }
        }
        pts
    }
}
