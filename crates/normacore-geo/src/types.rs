//! Базовые идентификаторы, лимиты `DoS`, ошибки `GeoError`, трёхуровневый `GeoResult`,
//! бюджет памяти `MemoryBudget` и координатный канон `ShardCoordMode` (`normacore-geo`).

use glam::DVec3;
use glamx::DPose3;
use normacore_core::{EntityId, FederationError, GeometryQuality};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::primitives::{Aabb3, AnalyticPrimitive};

/// Максимальное число связных компонент одного меша (защита от `DoS` в `GWN`).
pub const MAX_COMPONENTS_PER_MESH: usize = 4_096;
/// Пороговая длина ребра `1D`-элемента в метрах для нарезки в `rstar` (стояки/магистрали).
pub const MAX_SEGMENT_LEN_M: f64 = 10.0;
/// Максимальное число сегментов нарезки одного вытянутого элемента в `rstar`.
pub const MAX_SEGMENTS_PER_ENTITY: usize = 64;
/// Максимальный сжатый размер одной записи `BLAS` (32 МБ).
pub const MAX_BLAS_COMPRESSED_BYTES: usize = 32 * 1024 * 1024;
/// Максимальный несжатый размер одной записи `BLAS` (64 МБ, защита от `zstd`-бомб).
pub const MAX_BLAS_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
/// Максимальный размер одного pack-файла `BlasStore` (256 МБ).
pub const MAX_PACK_BYTES: u64 = 256 * 1024 * 1024;
/// Максимальное число сегментов дуги при локальной перетесселяции Tier C.
pub const MAX_REFINE_SEGMENTS: usize = 1_024;
/// Максимальный размер выходного `.obj` файла `IfcConvertFallback` (32 МБ).
pub const MAX_OBJ_BYTES: usize = 32 * 1024 * 1024;
/// Максимальный размер минимального `STEP`-подграфа для Tier C (2 МБ).
pub const MAX_STEP_SUBGRAPH_BYTES: usize = 2 * 1024 * 1024;
/// Максимальное число вершин одного `2D`-полигона в `i_overlay`.
pub const MAX_FOOTPRINT_VERTICES: usize = 16_384;
/// Защитный потолок модуля `2D`-координат в `i_overlay` (метры; строго ниже предела `2^500` в `i_float`).
pub const MAX_FOOTPRINT_COORD_M: f64 = 1.0e12;
/// Максимальное число записей в бинарном индексе `BlasStore` (защита от `DoS`).
pub const MAX_INDEX_ENTRIES: usize = 1_000_000;
/// Максимальный размер файла индекса `BlasStore` в байтах (64 МБ).
pub const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
/// Максимальное число геометрических торцов в `PortTopology` (защита от `DoS`).
pub const MAX_PORT_ENDPOINTS: usize = 2_000_000;
/// Максимальное число соседних стыков на один торец в `PortTopology`.
pub const MAX_PORT_NEIGHBORS_PER_ENDPOINT: usize = 64;
/// Максимальное число этажей в таблице `StoreyTable` федерации.
pub const MAX_STOREYS: usize = 1_024;
/// Верхний защитный предел объёма кэша `MemoryBudget` в байтах (64 ГБ).
pub const MAX_MEMORY_BUDGET_BYTES: usize = 64 * 1024 * 1024 * 1024;
/// Верхний защитный предел числа записей `MemoryBudget`.
pub const MAX_MEMORY_BUDGET_ENTRIES: usize = 10_000_000;

/// Проверяет конечность всех компонент `DPose3` и нормированность кватерниона поворота.
#[must_use]
pub fn is_valid_pose(pose: &DPose3) -> bool {
    pose.is_finite() && pose.rotation.is_normalized()
}

/// Трёхмерная точка в двойной точности (`f64`) в локальной системе модели (метры).
///
/// Сохраняется для обратной совместимости с `normacore-engine` до Волны 4 (`#6`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LocalPoint3 {
    /// Координата X после вычитания `federation_origin`.
    pub x: f64,
    /// Координата Y после вычитания `federation_origin`.
    pub y: f64,
    /// Координата Z после вычитания `federation_origin`.
    pub z: f64,
}

impl From<DVec3> for LocalPoint3 {
    fn from(v: DVec3) -> Self {
        Self {
            x: v.x,
            y: v.y,
            z: v.z,
        }
    }
}

impl From<LocalPoint3> for DVec3 {
    fn from(p: LocalPoint3) -> Self {
        Self::new(p.x, p.y, p.z)
    }
}

/// Заголовок канонического геометрического элемента в снапшоте.
///
/// Сохраняется для обратной совместимости с `normacore-engine` до Волны 4 (`#6`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ElementGeometryMeta {
    /// Компактный внутренний индекс элемента в снапшоте.
    pub element_idx: u32,
    /// Статус качества геометрии для Fail-Closed контроля.
    pub quality: GeometryQuality,
    /// Опорная точка элемента в локальной системе координат (`f64`).
    pub anchor: LocalPoint3,
}

/// Плотный идентификатор шаблона геометрии `BLAS` в `BlasStore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BlasId(pub u32);

/// Плотный идентификатор инженерной системы (`IfcSystem`) внутри федерации.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SystemId(pub u32);

/// Непрозрачный стабильный идентификатор этажа федерации (`StoreyTable`) при инкрементальном
/// добавлении шардов.
///
/// Вертикальный порядок этажей снизу вверх задаётся исключительно методами `StoreyTable`
/// (`storeys()`, `storey_above()`, `z_interval_for()`), а не сравнением `StoreyId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StoreyId(pub i32);

/// Координата пространственного тайла `(storey, tx, ty)` в сетке `Tile + Halo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TileCoord {
    /// Индекс этажного слоя (`StoreyId`).
    pub storey: StoreyId,
    /// Индекс тайла по оси X (`floor(x / tile_size_m)`).
    pub tx: i32,
    /// Индекс тайла по оси Y (`floor(y / tile_size_m)`).
    pub ty: i32,
}

/// Ошибки геометрического ядра, `BlasStore`, парсинга `IFC` и Tier C fallback.
#[derive(Debug, Error)]
pub enum GeoError {
    /// Ошибка координат или регистрации шардов федерации (`normacore-core`).
    #[error("ошибка федерации моделей: {0}")]
    Federation(#[from] FederationError),
    /// Ошибка ввода-вывода при чтении/записи `BlasStore` или временных файлов.
    #[error("ошибка ввода-вывода геометрического хранилища: {0}")]
    Io(#[from] std::io::Error),
    /// Запрошенный шаблон `BlasId` отсутствует в индексе `BlasStore`.
    #[error("шаблон BLAS #{0} не найден в хранилище")]
    BlasNotFound(u32),
    /// Повреждённый бинарный блок `BLAS`, несовпадение контрольной суммы `xxh3` или невалидный заголовок.
    #[error("повреждённая запись BLAS: {0}")]
    CorruptedBlas(&'static str),
    /// Превышен предел несжатого размера записи `BLAS` (защита от `zstd`-бомб).
    #[error("превышен предел распакованного размера BLAS ({max_bytes} байт)")]
    BlasDecompressLimit {
        /// Допустимый максимум в байтах.
        max_bytes: usize,
    },
    /// Некорректные геометрические параметры (неконечные числа, неположительный размер, вырожденный меш).
    #[error("некорректная геометрия: {0}")]
    InvalidGeometry(&'static str),
    /// Превышено максимальное число связных компонент в одном меше (`Fail-Closed`).
    #[error("слишком много связных компонент меша: {actual} > {max}")]
    MeshTooManyComponents {
        /// Обнаруженное число компонент.
        actual: usize,
        /// Предельно допустимое число компонент.
        max: usize,
    },
    /// Ошибка разбора `IFC`/`STEP` при пошардовом инжесте.
    #[error("ошибка разбора IFC: {0}")]
    IfcParse(String),
    /// Ошибка внешнего перетесселятора Tier C (`IfcConvertFallback`).
    #[error("ошибка внешнего Tier C перетесселятора: {0}")]
    ExternalFallback(String),
    /// Превышен защитный бюджет памяти, размера входа или числа элементов.
    #[error("превышен защитный лимит ресурса: {0}")]
    BudgetExceeded(&'static str),
}

/// Причина возврата Fail-Closed неопределённости `GeoResult::Indeterminate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IndeterminateReason {
    /// Элемент имеет `GeometryQuality::Failed` (CSG-сбой, отказ бюджета или дырявый проём).
    FailedGeometry(EntityId),
    /// Результат лежит в «серой зоне» ошибки хорды (`|signed_d - thr| <= err_sum`) и не разрешён Tier C.
    ToleranceBoundary,
    /// Точка попала в неопределённую полосу `0.25 < |GWN| < 0.75` или на поверхность дырявого меша.
    AmbiguousWindingNumber,
    /// На вход геометрического запроса поступили неконечные числа (`NaN`/`Inf`).
    NonFiniteInput,
    /// Неподдерживаемая комбинация примитивов в `parry3d-f64`.
    UnsupportedPrimitive,
    /// Внешний перетесселятор Tier C отсутствует или завершился ошибкой/таймаутом.
    ExternalFallbackFailed,
}

/// Трёхуровневый результат геометрического вычисления по принципу Fail-Closed (I8).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GeoResult<T> {
    /// Точный результат (нулевая ошибка хорды или строго вне «серой зоны»).
    Exact(T),
    /// Приближённый результат с явной верхней границей ошибки `max_error_m` в метрах.
    Approximate {
        /// Вычисленное значение.
        value: T,
        /// Верхняя граница геометрической погрешности в метрах.
        max_error_m: f64,
    },
    /// Неопределённость (Fail-Closed): запрещено трактовать как тихий `PASS`.
    Indeterminate(IndeterminateReason),
}

impl<T> GeoResult<T> {
    /// Возвращает `true`, если результат является неопределённым (`Indeterminate`).
    #[must_use]
    pub const fn is_indeterminate(&self) -> bool {
        matches!(self, Self::Indeterminate(_))
    }

    /// Преобразует внутреннее значение `Exact`/`Approximate`, сохраняя `Indeterminate`.
    #[must_use]
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> GeoResult<U> {
        match self {
            Self::Exact(v) => GeoResult::Exact(f(v)),
            Self::Approximate { value, max_error_m } => GeoResult::Approximate {
                value: f(value),
                max_error_m,
            },
            Self::Indeterminate(r) => GeoResult::Indeterminate(r),
        }
    }
}

/// Макрос валидирующей сериализации поверх `#[serde(remote = "Self")]` без дублирования DTO.
macro_rules! validated_serde {
    ($ty:ty) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                Self::serialize(self, s)
            }
        }
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let val = Self::deserialize(d)?;
                val.validate().map_err(serde::de::Error::custom)?;
                Ok(val)
            }
        }
    };
    (map $ty:ty, $f:expr) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                Self::serialize(self, s)
            }
        }
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let raw = Self::deserialize(d)?;
                ($f)(raw).map_err(serde::de::Error::custom)
            }
        }
    };
}
pub(crate) use validated_serde;

/// Адаптивный бюджет оперативной памяти LRU-кэша `BlasStore` (`ADR-0002`).
///
/// Параметр конфигурации хоста с верхним защитным пределом (`MAX_MEMORY_BUDGET_BYTES` = 64 ГБ,
/// `MAX_MEMORY_BUDGET_ENTRIES` = 10 000 000).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct MemoryBudget {
    /// Максимальный суммарный объём кэшированных `BlasMesh` в байтах.
    max_bytes: usize,
    /// Максимальное число кэшированных шаблонов `BlasMesh`.
    max_entries: usize,
}
validated_serde!(map MemoryBudget, |b: Self| Self::try_new(b.max_bytes, b.max_entries));

impl MemoryBudget {
    /// Создаёт бюджет памяти LRU (`0` допускается для режима без кэширования).
    ///
    /// Параметр конфигурации хоста: значения выше `MAX_MEMORY_BUDGET_BYTES` (64 ГБ) или
    /// `MAX_MEMORY_BUDGET_ENTRIES` отклоняются с `GeoError::BudgetExceeded`.
    pub const fn try_new(max_bytes: usize, max_entries: usize) -> Result<Self, GeoError> {
        if max_bytes > MAX_MEMORY_BUDGET_BYTES {
            return Err(GeoError::BudgetExceeded(
                "превышен верхний предел MemoryBudget::max_bytes (64 ГБ)",
            ));
        }
        if max_entries > MAX_MEMORY_BUDGET_ENTRIES {
            return Err(GeoError::BudgetExceeded(
                "превышен верхний предел MemoryBudget::max_entries",
            ));
        }
        Ok(Self {
            max_bytes,
            max_entries,
        })
    }

    /// Стандартный бюджет для рабочей станции (`2 ГБ`, до `250 000` шаблонов).
    #[must_use]
    pub const fn default_workstation() -> Self {
        Self {
            max_bytes: 2 * 1024 * 1024 * 1024,
            max_entries: 250_000,
        }
    }

    /// Возвращает лимит памяти в байтах.
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Возвращает лимит числа записей в кэше.
    #[must_use]
    pub const fn max_entries(&self) -> usize {
        self.max_entries
    }
}

/// Геометрическая категория элемента `IFC`, не зависящая от `OntologyGraph` (для Ядер 1–3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GeoElementKind {
    /// Стена (`IfcWall`, `IfcWallStandardCase`).
    Wall,
    /// Плита / перекрытие (`IfcSlab`).
    Slab,
    /// Колонна (`IfcColumn`).
    Column,
    /// Балка (`IfcBeam`).
    Beam,
    /// Дверь (`IfcDoor`).
    Door,
    /// Окно (`IfcWindow`).
    Window,
    /// Помещение (`IfcSpace`).
    Space,
    /// Трубопровод / фитинг (`IfcPipeSegment`, `IfcPipeFitting`).
    Pipe,
    /// Воздуховод / фитинг (`IfcDuctSegment`, `IfcDuctFitting`).
    Duct,
    /// Кабельный лоток / короб (`IfcCableCarrierSegment`, `IfcCableSegment`).
    CableTray,
    /// Оконечный прибор / терминал (`IfcFlowTerminal`, `IfcSpaceHeater`, `IfcDistributionControlElement`).
    Terminal,
    /// Противопожарный клапан / муфта / проходка (`IfcDamper`, `IfcFireSuppressionTerminal`).
    FireSeal,
    /// Лестница-контейнер (`IfcStair`).
    Stair,
    /// Лестничный марш (`IfcStairFlight`).
    StairFlight,
    /// Витраж / навесная стена (`IfcCurtainWall`).
    CurtainWall,
    /// Стержневой/пластинчатый элемент (`IfcMember`, `IfcPlate`).
    Member,
    /// Проём (`IfcOpeningElement`).
    Opening,
    /// Участок / площадка (`IfcSite`).
    Site,
    /// Прочий строительный элемент.
    Other,
}

/// Режим исходных координат `IFC`-шарда относительно `ModelFederation::federation_origin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShardCoordMode {
    /// Шард хранит мировые госкоординаты (`500_000, 6_000_000, 150`); вычитаем `federation_origin - local_offset`.
    GeoreferencedWorld,
    /// Шард хранит локальные координаты около `(0, 0, 0)`; прибавляем `local_origin_offset` (`rtc = -local_offset`).
    LocalRelative,
}

/// Вычисляет единый `RTC`-сдвиг шарда в `f64`, одинаковый для Tier A и Tier B (`p_fed = p_ifc - rtc`).
pub fn compute_shard_rtc(
    federation_origin: DVec3,
    local_origin_offset: DVec3,
    mode: ShardCoordMode,
) -> Result<DVec3, GeoError> {
    if !federation_origin.is_finite() || !local_origin_offset.is_finite() {
        return Err(GeoError::InvalidGeometry(
            "неконечный federation_origin или local_origin_offset",
        ));
    }
    let rtc = match mode {
        ShardCoordMode::GeoreferencedWorld => federation_origin - local_origin_offset,
        ShardCoordMode::LocalRelative => -local_origin_offset,
    };
    if !rtc.is_finite() {
        return Err(GeoError::InvalidGeometry("переполнение при расчёте RTC"));
    }
    Ok(rtc)
}
