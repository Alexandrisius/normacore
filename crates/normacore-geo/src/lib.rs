//! Геометрическое и пространственное ядро `NormaCore` (`f64` + единый `federation_origin`).
//! Отвечает за пошардовый IFC-ingest, safe `BlasStore`/`TLAS`, `rstar`, 6 Solibri-ядер и эвакуацию СН/СП.

use normacore_core::GeometryQuality;

/// Трёхмерная точка в двойной точности (`f64`) в локальной системе модели (метры).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPoint3 {
    /// Координата X после вычитания `federation_origin`.
    pub x: f64,
    /// Координата Y после вычитания `federation_origin`.
    pub y: f64,
    /// Координата Z после вычитания `federation_origin`.
    pub z: f64,
}

/// Заголовок канонического геометрического элемента в снапшоте.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElementGeometryMeta {
    /// Компактный внутренний индекс элемента в снапшоте.
    pub element_idx: u32,
    /// Статус качества геометрии для Fail-Closed контроля.
    pub quality: GeometryQuality,
    /// Опорная точка элемента в локальной системе координат (`f64`).
    pub anchor: LocalPoint3,
}
