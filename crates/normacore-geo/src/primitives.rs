//! Ограничивающие объёмы `Aabb3` и валидированные аналитические примитивы Tier A (`f64`).

use glam::{DMat3, DVec3};
use glamx::DPose3;
use parry3d_f64::{
    query::PointQuery,
    shape::{Cuboid, Cylinder},
};
use serde::{Deserialize, Serialize};

use crate::types::{GeoError, is_valid_pose, validated_serde};

/// Преобразует `usize` в `f64` без сужающих `as`-кастов (через старшую и младшую `u32`-части).
fn usize_to_f64(value: usize) -> f64 {
    let wide = u64::try_from(value).unwrap_or(u64::MAX);
    f64::from(u32::try_from(wide >> 32).unwrap_or(u32::MAX)) * 4_294_967_296.0
        + f64::from(u32::try_from(wide & u64::from(u32::MAX)).unwrap_or(u32::MAX))
}

/// Осевыровненный ограничивающий параллелепипед в `f64` (метры) с гарантией `min <= max` и конечности.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Aabb3 {
    /// Минимальный угол по осям `(x, y, z)`.
    min: DVec3,
    /// Максимальный угол по осям `(x, y, z)`.
    max: DVec3,
}
validated_serde!(map Aabb3, |a: Self| Self::try_new(a.min, a.max));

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
        let (mut min, mut max) = (first, first);
        for &pt in points {
            if !pt.is_finite() {
                return Err(GeoError::InvalidGeometry("неконечная точка в Aabb3"));
            }
            (min, max) = (min.min(pt), max.max(pt));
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
        self.min.cmple(other.max).all() && self.max.cmpge(other.min).all()
    }
    /// Возвращает параллелепипед пересечения двух `Aabb3`, если они пересекаются.
    #[must_use]
    pub fn intersection_box(&self, other: &Self) -> Option<Self> {
        let (lo, hi) = (self.min.max(other.min), self.max.min(other.max));
        lo.cmple(hi).all().then_some(Self { min: lo, max: hi })
    }
    /// Расширяет `Aabb3` на неотрицательный отступ `margin_m` по всем 3 осям.
    pub fn expanded(&self, margin_m: f64) -> Result<Self, GeoError> {
        if !margin_m.is_finite() || margin_m < 0.0 {
            return Err(GeoError::InvalidGeometry(
                "отступ Aabb3 должен быть конечным и >= 0",
            ));
        }
        let delta = DVec3::splat(margin_m);
        Self::try_new(self.min - delta, self.max + delta)
    }
    /// Вычисляет минимальное евклидово расстояние между двумя `Aabb3` (`0.0` при пересечении).
    #[must_use]
    pub fn min_distance_to(&self, other: &Self) -> f64 {
        (self.min - other.max)
            .max(other.min - self.max)
            .max(DVec3::ZERO)
            .length()
    }
    /// Нарезает вытянутый `1D`-элемент (`max_ext > max_len_m` и `>= 3 * mid_ext`) на `<= max_segments`.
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
        let mut sorted = ext.to_array();
        sorted.sort_by(f64::total_cmp);
        if sorted[2] <= max_len_m || sorted[2] < 3.0 * sorted[1] {
            return Ok(vec![*self]);
        }
        let axis = if ext.x >= ext.y && ext.x >= ext.z {
            0
        } else {
            usize::from(ext.y < ext.z) + 1
        };
        let (lo_arr, hi_arr) = (self.min.to_array(), self.max.to_array());
        let span = hi_arr[axis] - lo_arr[axis];
        if !span.is_finite() {
            return Err(GeoError::InvalidGeometry("переполнение размаха Aabb3"));
        }
        // Бинарный поиск минимального `k ∈ [1, max_segments]` с `k * max_len_m >= span` за ≤ 64 шага.
        let (mut lo, mut hi) = (1usize, max_segments);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if span > usize_to_f64(mid) * max_len_m {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let k_f64 = usize_to_f64(lo);
        // Внутренняя точка разреза вдоль оси `axis`, зажатая в `[lo_arr[axis], hi_arr[axis]]`.
        let cut = |step: usize| {
            (lo_arr[axis] + span * (usize_to_f64(step) / k_f64)).clamp(lo_arr[axis], hi_arr[axis])
        };
        (0..lo)
            .map(|idx| {
                let (mut seg_lo, mut seg_hi) = (lo_arr, hi_arr);
                if idx > 0 {
                    seg_lo[axis] = cut(idx);
                }
                if idx + 1 < lo {
                    seg_hi[axis] = cut(idx + 1);
                }
                Self::try_new(DVec3::from_array(seg_lo), DVec3::from_array(seg_hi))
            })
            .collect()
    }
}

/// Внутреннее представление аналитического примитива Tier A (0,000 мм ошибки хорды).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
enum AnalyticKind {
    /// Прямой круговой цилиндр с плоскими торцами (ось Y в `parry3d-f64`, НЕ `Capsule`).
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
validated_serde!(map AnalyticKind, |k: Self| match k {
    Self::Cylinder { half_height, radius } => AnalyticPrimitive::try_cylinder(half_height, radius).map(|p| p.0),
    Self::Cuboid { half_extents } => AnalyticPrimitive::try_cuboid(half_extents).map(|p| p.0),
});

/// Точный аналитический примитив Tier A (строго валидируемый: `> 0.0`, конечный, без `Capsule`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnalyticPrimitive(AnalyticKind);

impl AnalyticPrimitive {
    /// Создаёт валидированный прямой цилиндр Tier A (ось `Y` в `parry3d-f64`, плоские торцы).
    pub fn try_cylinder(half_height: f64, radius: f64) -> Result<Self, GeoError> {
        if !half_height.is_finite() || !radius.is_finite() || half_height <= 0.0 || radius <= 0.0 {
            return Err(GeoError::InvalidGeometry(
                "Cylinder: half_height и radius должны быть > 0",
            ));
        }
        Ok(Self(AnalyticKind::Cylinder {
            half_height,
            radius,
        }))
    }
    /// Создаёт валидированный прямоугольный параллелепипед `Cuboid` Tier A.
    pub fn try_cuboid(half_extents: DVec3) -> Result<Self, GeoError> {
        if !half_extents.is_finite() || half_extents.cmple(DVec3::ZERO).any() {
            return Err(GeoError::InvalidGeometry(
                "Cuboid: half_extents должны быть конечны и > 0",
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
    /// Вычисляет точный мировой `Aabb3` примитива под валидной твёрдотельной позой `pose` (`DPose3`).
    pub fn world_aabb(&self, pose: &DPose3) -> Result<Aabb3, GeoError> {
        if !is_valid_pose(pose) {
            return Err(GeoError::InvalidGeometry(
                "неконечная или ненормированная поза DPose3",
            ));
        }
        let half = match self.0 {
            AnalyticKind::Cylinder {
                half_height,
                radius,
            } => {
                // Точная полуширина проекции цилиндра с осью `u` на каждую координатную ось.
                let axis = (pose.rotation * DVec3::Y).normalize_or_zero();
                let rad_sq = (DVec3::ONE - axis * axis).max(DVec3::ZERO);
                axis.abs() * half_height
                    + DVec3::from_array(rad_sq.to_array().map(f64::sqrt)) * radius
            }
            AnalyticKind::Cuboid { half_extents } => {
                let rot = DMat3::from_quat(pose.rotation);
                DMat3::from_cols(rot.x_axis.abs(), rot.y_axis.abs(), rot.z_axis.abs())
                    * half_extents
            }
        };
        Aabb3::try_new(pose.translation - half, pose.translation + half)
    }
    /// Проверяет точную принадлежность мировой точки `pt` телу Tier A (`false` при невалидном входе).
    #[must_use]
    pub fn contains_world_point(&self, pose: &DPose3, pt: DVec3) -> bool {
        if !is_valid_pose(pose) || !pt.is_finite() {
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
    /// Неотрицательное расстояние от `pt` до поверхности Tier A (`f64::NAN` при невалидном входе).
    #[must_use]
    pub fn surface_distance_to_world_point(&self, pose: &DPose3, pt: DVec3) -> f64 {
        if !is_valid_pose(pose) || !pt.is_finite() {
            return f64::NAN;
        }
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
    /// Возвращает репрезентативные мировые точки для проверок вложенности (пусто при невалидной `pose`).
    #[must_use]
    pub fn sample_world_points(&self, pose: &DPose3) -> Vec<DVec3> {
        if !is_valid_pose(pose) {
            return Vec::new();
        }
        let mut pts = vec![pose.translation];
        match self.0 {
            AnalyticKind::Cylinder { half_height, .. } => {
                let off = pose.rotation * DVec3::new(0.0, half_height * 0.5, 0.0);
                pts.extend([pose.translation + off, pose.translation - off]);
            }
            AnalyticKind::Cuboid { half_extents } => {
                let quarter = half_extents * 0.5;
                let dirs = [
                    DVec3::X,
                    DVec3::NEG_X,
                    DVec3::Y,
                    DVec3::NEG_Y,
                    DVec3::Z,
                    DVec3::NEG_Z,
                ];
                pts.extend(
                    dirs.into_iter()
                        .map(|dir| pose.transform_point(dir * quarter)),
                );
            }
        }
        pts
    }
}
