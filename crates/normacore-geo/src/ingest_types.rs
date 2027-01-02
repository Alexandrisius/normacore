//! Структуры этажей (`StoreyTable`), связей пошардового `IFC`-инжеста (`ShardIngestOutput`),
//! портов (`PortEndpoint`) и макро-топологии здания (`MacroNode`/`MacroEdge`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::DVec3;
use normacore_core::{EntityId, FederationDiscipline, IfcSchemaVersion, ShardId};
use serde::{Deserialize, Serialize};

use crate::model::{AnalyticRefineSource, TlasEntry, TlasPart};
use crate::types::{GeoError, MAX_STOREYS, ShardCoordMode, StoreyId, SystemId, validated_serde};

/// Проверяет конечность и строгую положительность физического параметра в метрах/м².
fn is_positive_finite(val: f64) -> bool {
    val.is_finite() && val > 0.0
}

/// Сведения об одном этаже федерации в `StoreyTable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoreyInfo {
    /// Непрозрачный стабильный идентификатор этажа (вертикальный порядок задаёт `StoreyTable`).
    pub id: StoreyId,
    /// Человекочитаемое имя этажа (`IfcBuildingStorey.Name`).
    pub name: String,
    /// Отметка уровня чистого пола в системе федерации (`f64`, метры).
    pub elevation_m: f64,
}

/// Нормализованная таблица этажей федерации со сшивкой шардов по отметке Z (`±0.15 м`).
///
/// Разбивает ось Z на смежные неперекрывающиеся полуинтервалы `(-∞, z_1), [z_1, z_2), ..., [z_k, +∞)`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct StoreyTable {
    /// Этажи, строго отсортированные по возрастанию `elevation_m`.
    storeys: Vec<StoreyInfo>,
}
validated_serde!(StoreyTable);

impl StoreyTable {
    /// Валидирует инварианты `StoreyTable` при десериализации (лимит, конечность, уникальность, порядок).
    fn validate(&self) -> Result<(), GeoError> {
        if self.storeys.len() > MAX_STOREYS {
            return Err(GeoError::BudgetExceeded("StoreyTable: лимит MAX_STOREYS"));
        }
        let mut seen = HashSet::with_capacity(self.storeys.len());
        let mut prev_elev: Option<f64> = None;
        for info in &self.storeys {
            if !info.elevation_m.is_finite() {
                return Err(GeoError::InvalidGeometry(
                    "StoreyTable: неконечный elevation_m",
                ));
            }
            if !seen.insert(info.id) {
                return Err(GeoError::InvalidGeometry("StoreyTable: дубль StoreyId"));
            }
            if prev_elev.is_some_and(|prev| prev >= info.elevation_m) {
                return Err(GeoError::InvalidGeometry(
                    "StoreyTable: порядок elevation_m",
                ));
            }
            prev_elev = Some(info.elevation_m);
        }
        Ok(())
    }
    /// Допуск сшивки отметок этажей между разными шардами (АР/КР/ОВ) в метрах.
    pub const MERGE_TOLERANCE_M: f64 = 0.15;

    /// Регистрирует этаж или возвращает ближайший существующий `StoreyId` в пределах `±0.15 м`.
    /// При равном расстоянии выбирается этаж с меньшей отметкой `elevation_m`.
    pub fn register_or_merge(
        &mut self,
        name: impl Into<String>,
        elevation_m: f64,
    ) -> Result<StoreyId, GeoError> {
        if !elevation_m.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечная отметка этажа"));
        }
        if let Some(existing) = self
            .storeys
            .iter()
            .filter(|s| (s.elevation_m - elevation_m).abs() <= Self::MERGE_TOLERANCE_M)
            .min_by(|a, b| {
                (a.elevation_m - elevation_m)
                    .abs()
                    .total_cmp(&(b.elevation_m - elevation_m).abs())
                    .then_with(|| a.elevation_m.total_cmp(&b.elevation_m))
            })
        {
            return Ok(existing.id);
        }
        if self.storeys.len() >= MAX_STOREYS {
            return Err(GeoError::BudgetExceeded("превышен лимит MAX_STOREYS"));
        }
        let next_idx = match self.storeys.iter().map(|s| s.id.0).max() {
            Some(max_id) => max_id
                .checked_add(1)
                .ok_or(GeoError::BudgetExceeded("переполнение числа этажей"))?,
            None => 0,
        };
        let id = StoreyId(next_idx);
        let info = StoreyInfo {
            id,
            name: name.into(),
            elevation_m,
        };
        self.storeys.push(info);
        self.storeys
            .sort_by(|a, b| a.elevation_m.total_cmp(&b.elevation_m));
        Ok(id)
    }

    /// Возвращает все этажи в порядке возрастания отметки Z.
    #[must_use]
    pub fn storeys(&self) -> &[StoreyInfo] {
        &self.storeys
    }

    /// Возвращает сведения об этаже по его `StoreyId`.
    #[must_use]
    pub fn get(&self, id: StoreyId) -> Option<&StoreyInfo> {
        self.storeys.iter().find(|s| s.id == id)
    }

    /// Возвращает следующий по высоте этаж выше `id` (для проверки «мокрое над жилым»).
    #[must_use]
    pub fn storey_above(&self, id: StoreyId) -> Option<&StoreyInfo> {
        let pos = self.storeys.iter().position(|s| s.id == id)?;
        self.storeys.get(pos + 1)
    }

    /// Возвращает вертикальный полуинтервал `(z_min, z_max)` для этажа `id` в разбиении `R^3`.
    #[must_use]
    pub fn z_interval_for(&self, id: StoreyId) -> (f64, f64) {
        let Some(pos) = self.storeys.iter().position(|s| s.id == id) else {
            return (f64::NEG_INFINITY, f64::INFINITY);
        };
        let z_min = if pos == 0 {
            f64::NEG_INFINITY
        } else {
            self.storeys[pos].elevation_m
        };
        let z_max = self
            .storeys
            .get(pos + 1)
            .map_or(f64::INFINITY, |n| n.elevation_m);
        (z_min, z_max)
    }

    /// Определяет `StoreyId`, которому принадлежит координата `z` в разбиении `R^3`.
    #[must_use]
    pub fn storey_for_z(&self, z: f64) -> StoreyId {
        if self.storeys.is_empty() {
            return StoreyId(0);
        }
        let idx = self
            .storeys
            .partition_point(|s| s.elevation_m <= z)
            .saturating_sub(1);
        self.storeys[idx].id
    }
}

/// Геометрическая точка подключения (торец/порт) инженерного элемента для fallback-стыковки.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct PortEndpoint {
    /// Владелец торца/порта.
    pub entity_id: EntityId,
    /// Позиция торца в локальной системе федерации (`f64`, метры).
    pub position: DVec3,
    /// Опциональный единичный вектор оси элемента в точке торца.
    pub axis: Option<DVec3>,
    /// Инженерная система элемента (`IfcSystem`).
    pub system_id: Option<SystemId>,
}
validated_serde!(PortEndpoint);

impl PortEndpoint {
    /// Проверяет конечность позиции и оси торца при десериализации.
    fn validate(&self) -> Result<(), GeoError> {
        if !self.position.is_finite() || !self.axis.is_none_or(DVec3::is_finite) {
            return Err(GeoError::InvalidGeometry(
                "PortEndpoint: неконечные position/axis",
            ));
        }
        Ok(())
    }
}

/// Связь границы помещения с ограждающей конструкцией (`IfcRelSpaceBoundary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SpaceBoundaryLink {
    /// Идентификатор помещения (`IfcSpace`).
    pub space_id: EntityId,
    /// Идентификатор ограждающего элемента (`IfcWall`, `IfcSlab`, `IfcDoor`, `IfcWindow`).
    pub element_id: EntityId,
    /// `true`, если граница наружная (`EXTERNAL` / `EXTERNAL_EARTH` / `EXTERNAL_FIRE`).
    pub is_external: bool,
}

/// Связь заполнения проёма дверью/окном (`IfcRelVoidsElement` + `IfcRelFillsElement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DoorFillingLink {
    /// Заполняющий элемент (`IfcDoor` или `IfcWindow`).
    pub filling_id: EntityId,
    /// Проём (`IfcOpeningElement`).
    pub opening_id: EntityId,
    /// Несущий элемент-хозяин (`IfcWall` или `IfcSlab`).
    pub host_id: EntityId,
}

/// Узел макро-топологического графа здания (`MacroTopologyGraph` на `petgraph::StableGraph`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum MacroNode {
    /// Этаж здания.
    Storey {
        /// Идентификатор этажа.
        storey: StoreyId,
        /// Отметка этажа в метрах.
        elevation_m: f64,
    },
    /// Помещение (`IfcSpace`).
    Space {
        /// Идентификатор помещения.
        entity_id: EntityId,
        /// Этаж помещения.
        storey: StoreyId,
    },
    /// Дверь / портал (`IfcDoor`).
    Door {
        /// Идентификатор двери.
        entity_id: EntityId,
        /// Этаж двери.
        storey: StoreyId,
        /// Ширина проёма в свету (метры).
        clear_width_m: f64,
    },
    /// Лестничный марш (`IfcStairFlight`).
    StairFlight {
        /// Идентификатор марша.
        entity_id: EntityId,
        /// Нижний этаж.
        from_storey: StoreyId,
        /// Верхний этаж.
        to_storey: StoreyId,
        /// Истинная 3D-длина наклонного марша (метры).
        slope_length_3d_m: f64,
    },
}
validated_serde!(MacroNode);

impl MacroNode {
    /// Проверяет конечность и положительность числовых параметров узла `MacroNode`.
    fn validate(&self) -> Result<(), GeoError> {
        let ok = match *self {
            Self::Storey { elevation_m, .. } => elevation_m.is_finite(),
            Self::Space { .. } => true,
            Self::Door { clear_width_m, .. } => is_positive_finite(clear_width_m),
            Self::StairFlight {
                slope_length_3d_m, ..
            } => is_positive_finite(slope_length_3d_m),
        };
        ok.then_some(())
            .ok_or(GeoError::InvalidGeometry("MacroNode: невалидный параметр"))
    }
}

/// Направленное/связующее ребро макро-топологического графа здания.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub enum MacroEdge {
    /// Смежность двух помещений через общую ограждающую конструкцию (для `FireBarrier`).
    AdjacentSpace {
        /// Разделяющая конструкция (`Wall`/`Slab`).
        boundary_entity: EntityId,
    },
    /// Проход между помещениями через дверной портал.
    DoorPortal {
        /// Идентификатор двери.
        door_entity: EntityId,
        /// Ширина прохода в свету (метры).
        clear_width_m: f64,
    },
    /// Межэтажный переход по лестничному маршу с истинной 3D-длиной.
    StairConnection {
        /// Истинная 3D-длина перехода в метрах.
        slope_length_3d_m: f64,
    },
    /// Вертикальное перекрытие помещений смежных этажей (для «мокрое над жилым»).
    VerticalOverlap {
        /// Площадь горизонтального перекрытия в м².
        overlap_area_m2: f64,
    },
}
validated_serde!(MacroEdge);

impl MacroEdge {
    /// Проверяет конечность и положительность числовых параметров ребра `MacroEdge`.
    fn validate(&self) -> Result<(), GeoError> {
        let ok = match *self {
            Self::AdjacentSpace { .. } => true,
            Self::DoorPortal { clear_width_m, .. } => is_positive_finite(clear_width_m),
            Self::StairConnection { slope_length_3d_m } => is_positive_finite(slope_length_3d_m),
            Self::VerticalOverlap { overlap_area_m2 } => is_positive_finite(overlap_area_m2),
        };
        ok.then_some(())
            .ok_or(GeoError::InvalidGeometry("MacroEdge: невалидный параметр"))
    }
}

/// Метаданные входного `IFC`-шарда для пошардового инжеста в `ModelFederation`.
#[derive(Debug, Clone, PartialEq)]
pub struct ShardMeta {
    /// Уникальное имя шарда внутри федерации (например, `AR_Sec1`).
    pub name: String,
    /// Инженерная дисциплина шарда.
    pub discipline: FederationDiscipline,
    /// Версия схемы `IFC`.
    pub source_schema: IfcSchemaVersion,
    /// Сдвиг собственного начала координат шарда относительно `federation_origin` (`f64`, метры).
    pub local_origin_offset: DVec3,
    /// Режим координат `IFC`-файла (`GeoreferencedWorld` или `LocalRelative`).
    pub coord_mode: ShardCoordMode,
}

/// Конфигурация пошардового `IFC`-инжеста с защитными бюджетами `DoS` и `CSG`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IngestConfig {
    /// Максимальный размер одного входного `IFC`-файла в байтах (по умолчанию `1 ГБ`).
    pub max_ifc_bytes: usize,
    /// Лимит операций `CSG` на одну булеву операцию в `ifc-lite-geometry`.
    pub budget_op_cap: u64,
    /// Лимит операций `CSG` на один элемент в `ifc-lite-geometry`.
    pub budget_element_cap: u64,
    /// Число сегментов окружности в тесселяции `ifc-lite` по умолчанию (`36`).
    pub chord_segments_default: u32,
    /// Сохранять ли минимальные `STEP`-подграфы `IfcAdvancedBrep`/`NURBS` для Tier C.
    pub capture_brep_subgraphs: bool,
    /// Предельное суммарное число частей `TlasPart` в одном шарде (защита от `OOM`).
    pub max_shard_parts: usize,
    /// Предельный суммарный объём захваченных `RawBrepStep`-подграфов в одном шарде (64 МБ).
    pub max_shard_brep_bytes: usize,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            max_ifc_bytes: 1024 * 1024 * 1024,
            budget_op_cap: 200_000,
            budget_element_cap: 500_000,
            chord_segments_default: 36,
            capture_brep_subgraphs: true,
            max_shard_parts: 4_000_000,
            max_shard_brep_bytes: 64 * 1024 * 1024,
        }
    }
}

/// Сводка Fail-Closed диагностик пошардового `IFC`-инжеста.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestDiagnostics {
    /// Число элементов, переведённых в Tier A (`AnalyticPrimitive`).
    pub tier_a_count: usize,
    /// Число элементов, переведённых в Tier B (`BlasStore`).
    pub tier_b_count: usize,
    /// Число элементов со сбоем геометрии (`GeometryQuality::Failed`).
    pub failed_count: usize,
    /// Суммарное число отказов `CSG` / `ProductFailures`.
    pub csg_failure_events: usize,
    /// Суммарное число отказов по бюджету `kernel::budget`.
    pub budget_refusal_events: u64,
    /// Суммарное число невырезанных проёмов (`no_ops` / `csg_failure_count`).
    pub failed_opening_events: u64,
    /// Число агрегаций `IfcRelAggregates`, применённых в пост-проходе.
    pub aggregates_resolved: usize,
}

/// Полный результат пошардового инжеста одного `IFC`-файла (вход для `TlasTable::append_shard`).
#[derive(Debug, Clone)]
pub struct ShardIngestOutput {
    /// Выделенный идентификатор шарда в `ModelFederation`.
    pub shard_id: ShardId,
    /// Записи `TLAS` всех проиндексированных элементов шарда.
    pub entries: Vec<TlasEntry>,
    /// Плоский пул геометрических частей элементов шарда.
    pub parts: Vec<TlasPart>,
    /// Разрежённая карта источников Tier C по локальному индексу части в `parts`.
    pub refine_sources: HashMap<u32, Arc<AnalyticRefineSource>>,
    /// Этажи шарда `(наименование, отметка Z в системе федерации, локальный StoreyId)`.
    pub storeys: Vec<StoreyInfo>,
    /// Явные пары состыкованных портов (`IfcRelConnectsPorts` / `PortToElement` / `Nests`).
    pub port_edges: Vec<(EntityId, EntityId)>,
    /// Геометрические торцы элементов для fallback-стыковки `PortTopology`.
    pub port_endpoints: Vec<PortEndpoint>,
    /// Транзитивные пары `(ancestor, descendant)` из `IfcRelAggregates` (исключаются от самоколлизий).
    pub aggregate_pairs: Vec<(EntityId, EntityId)>,
    /// Границы помещений (`IfcRelSpaceBoundary`) для Ядра 3 и `MacroTopologyGraph`.
    pub space_boundaries: Vec<SpaceBoundaryLink>,
    /// Связи заполнения проёмов дверями/окнами (`IfcRelFillsElement`).
    pub door_fillings: Vec<DoorFillingLink>,
    /// Сводка Fail-Closed диагностик инжеста.
    pub diagnostics: IngestDiagnostics,
}
