//! Геометрическое и пространственное ядро `NormaCore` (`f64` + сдвиг `model_origin`).
//! Отвечает за IFC-ingest в канонический снапшот, R-tree, 3D-предикаты и пути эвакуации.

use normacore_core::GeometryQuality;

/// Трёхмерная точка в двойной точности (`f64`) в локальной системе модели (метры).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPoint3 {
    /// Координата X после вычитания `model_origin`.
    pub x: f64,
    /// Координата Y после вычитания `model_origin`.
    pub y: f64,
    /// Координата Z после вычитания `model_origin`.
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
