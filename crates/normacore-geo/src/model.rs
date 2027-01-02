//! Контракты геометрии снапшота `BlasMesh`, `TlasEntry`, `TlasPart`, источников Tier C
//! (`AnalyticRefineSource`, `RefinedPart`, `ExternalBrepFallback`).

use std::sync::Arc;

use glam::DVec3;
use glamx::DPose3;
use normacore_core::{ClassId, EntityId, GeometryQuality};
use parry3d_f64::shape::TriMesh;
use serde::{Deserialize, Serialize};

pub use crate::ingest_types::{
    DoorFillingLink, IngestConfig, IngestDiagnostics, MacroEdge, MacroNode, PortEndpoint,
    ShardIngestOutput, ShardMeta, SpaceBoundaryLink, StoreyInfo, StoreyTable,
};
use crate::types::{
    Aabb3, AnalyticPrimitive, BlasId, GeoElementKind, GeoError, MAX_COMPONENTS_PER_MESH, StoreyId,
    SystemId, is_valid_pose, validated_serde,
};

/// Инстанцированный дедуплицированный треугольный меш `BLAS` в локальной системе части (`f64`).
#[derive(Debug, Clone)]
pub struct BlasMesh {
    /// Верхняя граница ошибки хорды тесселяции в метрах (`0.0` для плоскогранных тел).
    chord_error_m: f64,
    /// Вершины меша в локальной системе части (`f64`, метры).
    vertices: Vec<DVec3>,
    /// Индексы треугольников `[i0, i1, i2]` (CCW наружу).
    indices: Vec<[u32; 3]>,
    /// По 1 реальной вершине от каждой связной компоненты для `O(1)` `GWN`-проверки полого `TriMesh`.
    component_samples: Vec<DVec3>,
    /// Предсобранный `parry3d_f64::shape::TriMesh` с внутренним `BVH`.
    trimesh: TriMesh,
    /// Локальный ограничивающий объём вершин меша.
    local_aabb: Aabb3,
    /// Оценка занимаемой памяти в байтах для адаптивного `MemoryBudget` LRU.
    estimated_bytes: usize,
}

impl BlasMesh {
    /// Валидирует входные буферы и строит `BlasMesh` с внутренним `parry3d_f64::shape::TriMesh`.
    pub fn try_from_parts(
        chord_error_m: f64,
        vertices: Vec<DVec3>,
        indices: Vec<[u32; 3]>,
        component_samples: Vec<DVec3>,
    ) -> Result<Self, GeoError> {
        if !chord_error_m.is_finite() || chord_error_m < 0.0 {
            return Err(GeoError::InvalidGeometry(
                "chord_error_m обязан быть конечным и >= 0",
            ));
        }
        if vertices.is_empty() || indices.is_empty() {
            return Err(GeoError::InvalidGeometry(
                "BlasMesh требует непустые вершины и треугольники",
            ));
        }
        if component_samples.is_empty() || component_samples.len() > MAX_COMPONENTS_PER_MESH {
            return Err(GeoError::MeshTooManyComponents {
                actual: component_samples.len(),
                max: MAX_COMPONENTS_PER_MESH,
            });
        }
        let local_aabb = Aabb3::from_points(&vertices)?;
        if component_samples.iter().any(|p| !p.is_finite()) {
            return Err(GeoError::InvalidGeometry(
                "неконечные координаты в component_samples",
            ));
        }
        let v_len = vertices.len();
        for tri in &indices {
            if tri
                .iter()
                .any(|&i| usize::try_from(i).ok().is_none_or(|u| u >= v_len))
            {
                return Err(GeoError::InvalidGeometry(
                    "индекс треугольника выходит за границы буфера вершин",
                ));
            }
        }
        let trimesh = TriMesh::new(vertices.clone(), indices.clone())
            .map_err(|_| GeoError::InvalidGeometry("parry3d отклонил построение TriMesh"))?;
        // Консервативная оценка памяти: буферы вершин/индексов + внутренний BVH `parry3d` (~3x).
        let base_bytes = vertices
            .len()
            .saturating_mul(std::mem::size_of::<DVec3>())
            .saturating_add(
                indices
                    .len()
                    .saturating_mul(std::mem::size_of::<[u32; 3]>()),
            )
            .saturating_add(
                component_samples
                    .len()
                    .saturating_mul(std::mem::size_of::<DVec3>()),
            );
        let estimated_bytes = base_bytes
            .saturating_mul(3)
            .saturating_add(std::mem::size_of::<Self>());
        Ok(Self {
            chord_error_m,
            vertices,
            indices,
            component_samples,
            trimesh,
            local_aabb,
            estimated_bytes,
        })
    }

    /// Возвращает верхнюю границу ошибки хорды в метрах.
    #[must_use]
    pub const fn chord_error_m(&self) -> f64 {
        self.chord_error_m
    }

    /// Возвращает срез локальных вершин меша (`f64`).
    #[must_use]
    pub fn vertices(&self) -> &[DVec3] {
        &self.vertices
    }

    /// Возвращает срез индексов треугольников `[i0, i1, i2]`.
    #[must_use]
    pub fn indices(&self) -> &[[u32; 3]] {
        &self.indices
    }

    /// Возвращает опорные вершины каждой связной компоненты для `|GWN|`.
    #[must_use]
    pub fn component_samples(&self) -> &[DVec3] {
        &self.component_samples
    }

    /// Возвращает ссылку на предсобранный `parry3d_f64::shape::TriMesh`.
    #[must_use]
    pub const fn trimesh(&self) -> &TriMesh {
        &self.trimesh
    }

    /// Возвращает локальный `Aabb3` меша.
    #[must_use]
    pub const fn local_aabb(&self) -> Aabb3 {
        self.local_aabb
    }

    /// Возвращает оценку памяти меша в байтах для `MemoryBudget`.
    #[must_use]
    pub const fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }

    /// Вычисляет мировой `Aabb3` меша под валидной позой `pose` (`DPose3`).
    pub fn world_aabb(&self, pose: &DPose3) -> Result<Aabb3, GeoError> {
        if !is_valid_pose(pose) {
            return Err(GeoError::InvalidGeometry(
                "неконечная или ненормированная поза DPose3",
            ));
        }
        let mut min = DVec3::splat(f64::INFINITY);
        let mut max = DVec3::splat(f64::NEG_INFINITY);
        for &v in &self.vertices {
            let w = pose.transform_point(v);
            min = min.min(w);
            max = max.max(w);
        }
        Aabb3::try_new(min, max)
    }
}

/// Источник точного аналитического или `STEP`-описания для локального уточнения Tier C.
#[derive(Debug, Clone)]
pub enum AnalyticRefineSource {
    /// Круговая/дуговая экструзия: дуга в локальной плоскости XY вокруг `(0, 0, 0)`, `z ∈ [0, height_m]`.
    CircularExtrusion {
        /// Радиус окружности/дуги в метрах (`> 0`).
        radius_m: f64,
        /// Высота экструзии вдоль локальной `+Z` в метрах (`> 0`).
        height_m: f64,
        /// Начальный угол дуги в радианах.
        start_angle: f64,
        /// Угловой размах дуги в радианах (ненулевой; `±2π` для полного круга).
        sweep_angle: f64,
        /// Полная мировая поза локальной системы координат в системе федерации.
        world_pose: DPose3,
    },
    /// Тороидальный отвод трубы: дуга направляющей в локальной XY вокруг `(0, 0, 0)`, нормаль `+Z`.
    SweptArc {
        /// Радиус кривизны оси отвода в метрах (`> tube_radius_m`).
        directrix_radius_m: f64,
        /// Радиус поперечного сечения трубы в метрах (`> 0`).
        tube_radius_m: f64,
        /// Начальный угол дуги от оси `+X` в радианах.
        start_angle: f64,
        /// Угловой размах дуги в радианах.
        sweep_angle: f64,
        /// Полная мировая поза локальной системы отвода в системе федерации.
        world_pose: DPose3,
    },
    /// Минимальный валидный `STEP`-подграф (`IFCPROJECT` + `IFCUNITASSIGNMENT` + сущность) для `IfcConvertFallback`.
    RawBrepStep {
        /// `STEP` `#id` исходного продукта.
        step_id: u32,
        /// `RTC`-сдвиг, вычитаемый из координат `IFC` (`--model-offset=-x;-y;-z`).
        model_offset_rtc: DVec3,
        /// Байты минимального самодостаточного `.ifc`-файла (`<= MAX_STEP_SUBGRAPH_BYTES`).
        minimal_ifc_bytes: Arc<[u8]>,
    },
}

/// Уточнённая часть геометрии, возвращаемая конвейером Tier C в единой системе координат.
#[derive(Debug, Clone)]
pub struct RefinedPart {
    /// Перетесселированный треугольный меш с актуализированной `chord_error_m`.
    pub mesh: BlasMesh,
    /// Полная поза меша в локальной системе федерации (`DPose3::IDENTITY` для мирового `.obj`).
    pub world_pose: DPose3,
}

/// Запрос к внешнему перетесселятору `B-Rep`/`NURBS` (`ExternalBrepFallback`).
#[derive(Debug, Clone)]
pub struct BrepRefineRequest {
    /// `STEP` `#id` уточняемого продукта.
    pub step_id: u32,
    /// `RTC`-сдвиг федерации в метрах (в `IfcConvert` передаётся со знаком минус).
    pub model_offset_rtc: DVec3,
    /// Желаемое линейное отклонение хорды в метрах (по умолчанию `5e-5` = `0.05 мм`).
    pub linear_deflection_m: f64,
    /// Минимальный самодостаточный `STEP`-файл с контекстом единиц и размещения.
    pub minimal_ifc_bytes: Arc<[u8]>,
}

/// Опциональный трейт внешнего перетесселятора `NURBS`/`IfcAdvancedBrep` (изолированный CLI, `I1`/`I12`).
pub trait ExternalBrepFallback: Send + Sync {
    /// Перетесселирует минимальный `STEP`-подграф в высокоточный `BlasMesh` (`f64`, координаты федерации).
    fn refine_to_mesh(&self, req: &BrepRefineRequest) -> Result<RefinedPart, GeoError>;
}

/// Геометрическое представление одной части элемента в `TlasTable`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum TlasPartKind {
    /// Аналитический примитив Tier A (0,000 мм ошибки хорды).
    Analytic(AnalyticPrimitive),
    /// Ссылка на дедуплицированный меш Tier B в `BlasStore`.
    Mesh {
        /// Идентификатор шаблона в `BlasStore`.
        blas_id: BlasId,
        /// Верхняя граница ошибки хорды (синхронна с `BlasMesh::chord_error_m()`).
        chord_error_m: f64,
    },
}
validated_serde!(TlasPartKind);

impl TlasPartKind {
    /// Проверяет инварианты вида части: для `Mesh` требуется конечный `chord_error_m >= 0`.
    pub fn validate(&self) -> Result<(), GeoError> {
        match self {
            Self::Analytic(_) => Ok(()),
            Self::Mesh { chord_error_m, .. }
                if chord_error_m.is_finite() && *chord_error_m >= 0.0 =>
            {
                Ok(())
            }
            Self::Mesh { .. } => Err(GeoError::InvalidGeometry(
                "TlasPartKind::Mesh требует конечный chord_error_m >= 0",
            )),
        }
    }
}

/// Одна геометрическая часть элемента в плоском `CSR`-пуле `TlasTable::parts_pool`.
///
/// Геометрия части всегда задаётся напрямую через `world_pose` (без повторного умножения на `entry.pose`),
/// что исключает двойные сдвиги при агрегации `IfcRelAggregates`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct TlasPart {
    /// Вид геометрии части (Tier A или ссылка на Tier B).
    pub kind: TlasPartKind,
    /// Полная поза части в локальной системе координат федерации (`f64`).
    pub world_pose: DPose3,
    /// Мировой ограничивающий параллелепипед части в локальной системе федерации.
    pub world_aabb: Aabb3,
}
validated_serde!(TlasPart);

impl TlasPart {
    /// Проверяет инварианты части: валидность `kind` и конечную нормированную `world_pose`.
    pub fn validate(&self) -> Result<(), GeoError> {
        self.kind.validate()?;
        if !is_valid_pose(&self.world_pose) {
            return Err(GeoError::InvalidGeometry(
                "TlasPart содержит неконечную или ненормированную world_pose",
            ));
        }
        Ok(())
    }
}

/// Компактная запись элемента в `TlasTable` (0 отдельных heap-аллокаций `Vec` на элемент!).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct TlasEntry {
    /// Сквозной идентификатор элемента в `ModelFederation`.
    pub entity_id: EntityId,
    /// Статус качества геометрии (`Exact`, `Approximate`, `Failed`).
    pub quality: GeometryQuality,
    /// Геометрическая категория `IFC` (для Ядер 1–3 без зависимости на `OntologyGraph`).
    pub kind: GeoElementKind,
    /// Опорная поза элемента в локальной системе федерации (для `LocalHostBasis` и ориентации).
    pub pose: DPose3,
    /// Суммарный мировой `Aabb3` всех частей элемента.
    pub aabb: Aabb3,
    /// Идентификатор этажа в `StoreyTable`.
    pub storey: StoreyId,
    /// Опциональный класс онтологии (заполняется слоем маппинга в Волне 4).
    pub class_id: Option<ClassId>,
    /// Опциональная инженерная система (`IfcSystem`).
    pub system_id: Option<SystemId>,
    /// Исходный `STEP` `#id` внутри шарда.
    pub step_id: u32,
    /// Начальный индекс частей элемента в плоском пуле `TlasTable::parts_pool`.
    pub part_offset: u32,
    /// Число частей элемента в `TlasTable::parts_pool` (`0` для `Failed` / бестелесных).
    pub part_count: u16,
}
validated_serde!(TlasEntry);

impl TlasEntry {
    /// Проверяет инварианты записи `TLAS`: конечность и нормированность опорной позы `pose`.
    pub fn validate(&self) -> Result<(), GeoError> {
        if !is_valid_pose(&self.pose) {
            return Err(GeoError::InvalidGeometry(
                "TlasEntry содержит неконечную или ненормированную pose",
            ));
        }
        Ok(())
    }
}
