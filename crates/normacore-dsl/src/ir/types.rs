//! Базовые типы, деонтические профили, контекстные поля, 3D-предикаты и литералы `Core IR`.

use normacore_core::{
    ClassId, DeonticModality, ExactRational, FireResistanceRating, NormDate, PhysicalQuantity,
    PropertyType, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use crate::ir::limits::{
    CORE_IR_SCHEMA_VERSION, IrValidationError, MAX_ALTERNATIVE_BRANCHES, MAX_CROSS_REF_DEPTH,
    MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_EVAL_STEPS, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS, MAX_MODIFIER_RATIONAL_BITS,
    MAX_MODIFIERS_PER_TABLE, MAX_RULES_PER_PKG, MAX_SCOPE_ITEMS, MAX_SELECTOR_PREDICATES,
    MAX_SOURCE_BYTES, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES, MAX_TABLE_ENTRIES, MAX_TABLES_PER_PKG,
    MAX_TEXT_FIELD_LEN,
};
pub(crate) use crate::ir::limits::{
    check_limit, parse_json_bounded, validate_ident, validate_ontology_scope, validate_text,
};

/// Уровень обязательности применения нормативного положения.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MandatoryLevel {
    /// Обязательное требование (обеспечивает безопасность).
    Mandatory,
    /// Добровольное применение (допустимы альтернативы / обоснования).
    Voluntary,
    /// Рекомендуемое положение.
    Recommended,
}

/// Пространственная локальность геометрического предиката (используется `normacore-engine`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SpatialLocality {
    /// Локальный 3D-тайл с буферной зоной `halo_mm` (в миллиметрах, без `f64`).
    LocalTile {
        /// Ширина буферной зоны в миллиметрах.
        halo_mm: u32,
    },
    /// Пределы одного этажа здания.
    SameStorey,
    /// Текущий и смежные этажи (например, стояки, лестничные клетки).
    AdjacentStorey,
    /// Глобальный топологический граф здания / федерации (например, пути эвакуации).
    GlobalGraph,
}

/// Область агрегации кванторов и агрегатных функций `Expr::Aggregate`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AggregationScope {
    /// В пределах одного помещения (`Space`).
    PerSpace,
    /// В пределах одного этажа (`BuildingStorey`).
    PerStorey,
    /// В пределах одного пожарного отсека (`FireCompartment`).
    PerFireCompartment,
    /// В пределах одной секции / зоны здания.
    PerSection,
    /// В пределах всей федерации моделей (`Building` / `Federation`).
    PerFederation,
}

/// Категория проверяемости пункта нормативного документа.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClauseVerifiability {
    /// Полностью исполняемое правило движка и SMT-верификатора.
    ExecutableNative,
    /// Требует приложенного расчётного артефакта или внешнего моделирования.
    RequiresCalcArtifact,
    /// Проверяется только по проектной документации человеком (`HumanRequired`).
    DocumentOnly,
    /// Определение термина или граница применимости (не порождает вердикта нарушения).
    DefinitionOrScope,
}

/// Профиль формальной разрешимости правила в SMT-движке (`docs/specs/rule-dsl-v2.md`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DecidabilityProfile {
    /// Чистая таблица решений (геометрическая проверка + `QF_LRA`).
    DecidableTable,
    /// Линейная арифметика и конечные домены (`QF_LRA` / `QF_LIRA`, без `UF`).
    DecidableLinear,
    /// Ограниченные кванторы / агрегации с `AggregationScope`.
    AggregateBounded,
    /// Нелинейные выражения (`QF_NRA`, например `Bilinear` или `Mul` двух переменных).
    NonlinearBestEffort,
    /// Внешний геометрический предикат (`Uninterpreted Function` в SMT).
    SpatialOracle,
}

impl DecidabilityProfile {
    /// Вычисляет верхнюю грань (join) двух профилей по решётке доминирования:
    /// `SpatialOracle > NonlinearBestEffort > AggregateBounded > DecidableTable > DecidableLinear`.
    #[must_use]
    pub const fn join(self, other: Self) -> Self {
        if self.rank() >= other.rank() {
            self
        } else {
            other
        }
    }

    /// Числовой ранг профиля в решётке доминирования.
    const fn rank(self) -> u8 {
        match self {
            Self::DecidableLinear => 0,
            Self::DecidableTable => 1,
            Self::AggregateBounded => 2,
            Self::NonlinearBestEffort => 3,
            Self::SpatialOracle => 4,
        }
    }
}

/// Минимальный заголовок скомпилированного правила в `Core IR`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleHeader {
    /// Уникальный идентификатор правила.
    pub id: String,
    /// Ссылка на документ и пункт нормы.
    pub source_span: String,
    /// Деонтическая модальность требования.
    pub modality: DeonticModality,
    /// Профиль разрешимости, присвоенный тайпчекером.
    pub profile: DecidabilityProfile,
}

/// Поле нормативного контекста проекта `ProjectContextData` (точное соответствие `normacore-core`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ProjectContextField {
    /// Юрисдикция проекта (`"BY"`, `"RU"`, `"EAEU"`).
    Jurisdiction,
    /// Климатический район и подрайон (например, `"IIБ"`).
    ClimateRegion,
    /// Класс расчётных параметров наружного климата (`"CLASS_A"`, `"CLASS_B"`).
    ClimateParamClass,
    /// Географическая широта площадки в градусах (`Angle`, `Degree`).
    LatitudeDeg,
    /// Ветровой район площадки.
    WindRegion,
    /// Снеговой район площадки.
    SnowRegion,
    /// Расчётная сейсмичность площадки в баллах MSK-64 (`0..=12`).
    SeismicIntensity,
    /// Стадия проектирования (`"А"`, `"С"`, `"П"`, `"Р"`).
    DesignStage,
    /// Характер строительства (`"NEW_BUILD"`, `"RECONSTRUCTION"`, `"OVERHAUL"`).
    LifecycleScope,
    /// Базовая дата среза действующих ТНПА (`NormDate`).
    RegulatoryBaselineDate,
}

impl ProjectContextField {
    /// Возвращает статический тип значения поля `ProjectContextData` для тайпчекера.
    #[must_use]
    pub fn value_type(self) -> PropertyType {
        match self {
            Self::Jurisdiction => PropertyType::ScalarEnum {
                allowed_values: vec!["BY".into(), "RU".into(), "EAEU".into()],
            },
            Self::ClimateParamClass => PropertyType::ScalarEnum {
                allowed_values: vec!["CLASS_A".into(), "CLASS_B".into()],
            },
            Self::LifecycleScope => PropertyType::ScalarEnum {
                allowed_values: vec![
                    "NEW_BUILD".into(),
                    "RECONSTRUCTION".into(),
                    "OVERHAUL".into(),
                ],
            },
            Self::ClimateRegion | Self::WindRegion | Self::SnowRegion | Self::DesignStage => {
                PropertyType::ScalarString
            }
            Self::LatitudeDeg => PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Angle,
                canonical_unit: UnitOfMeasure::Degree,
            },
            Self::SeismicIntensity => PropertyType::ScalarInt,
            Self::RegulatoryBaselineDate => PropertyType::ScalarDate,
        }
    }
}

/// Поле контекста площадки `SiteContextData` (точное соответствие `normacore-core`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SiteContextField {
    /// Идентификатор площадки / генплана.
    SiteId,
    /// Минимальное расстояние до ближайшего соседнего здания в метрах (`Missing`, если соседей нет).
    MinNeighborDistanceM,
    /// Количество соседних зданий на генплане.
    NeighborCount,
    /// Признак наличия запроектированных пожарных проездов.
    HasFireLanes,
    /// Признак наличия затеняющей застройки.
    HasShadingBuildings,
}

impl SiteContextField {
    /// Возвращает статический тип значения поля `SiteContextData` для тайпчекера.
    #[must_use]
    pub const fn value_type(self) -> PropertyType {
        match self {
            Self::SiteId => PropertyType::ScalarString,
            Self::MinNeighborDistanceM => PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Meter,
            },
            Self::NeighborCount => PropertyType::ScalarInt,
            Self::HasFireLanes | Self::HasShadingBuildings => PropertyType::ScalarBool,
        }
    }
}

/// Вид 3D-геометрического предиката (`docs/specs/geo-algebra-solibri.md`, 6 ядер).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SpatialPredicateKind {
    /// Минимальное расстояние в свету между границами объектов (м).
    ClearDistance,
    /// Расстояние по осям / центрам тяжести (м).
    CenterlineDistance,
    /// Факт пересечения (коллизии) 3D-тел.
    Intersects,
    /// Факт транзита инженерной трассы через заданное помещение / конструкцию.
    TransitThrough,
    /// Факт пространственного вложения объекта в целевую область.
    ContainedIn,
    /// Минимальная высота прохода в свету над путём / лестницей (м).
    ClearHeadroom,
    /// Наличие свободной разворотной площадки для МГН (например, диаметр 1,5 м).
    FreeTurningCircle,
    /// Отсутствие блокировки зоны открывания дверного полотна.
    DoorSwingClearance,
    /// Длина пути эвакуации по 2.5D/3D навигационному графу (м).
    EgressPathLength,
    /// Минимальное рассредоточение между эвакуационными выходами (м).
    EgressExitDispersal,
}

impl SpatialPredicateKind {
    /// Возвращает замороженный тип результата предиката (единый для тайпчекера и оценщика).
    #[must_use]
    pub const fn return_type(self) -> PropertyType {
        match self {
            Self::ClearDistance
            | Self::CenterlineDistance
            | Self::ClearHeadroom
            | Self::EgressPathLength
            | Self::EgressExitDispersal => PropertyType::ScalarQuantity {
                quantity: PhysicalQuantity::Length,
                canonical_unit: UnitOfMeasure::Meter,
            },
            Self::Intersects
            | Self::TransitThrough
            | Self::ContainedIn
            | Self::FreeTurningCircle
            | Self::DoorSwingClearance => PropertyType::ScalarBool,
        }
    }
}

/// Типизированный константный литерал `Core IR` (строго без `f64`, инвариант I8).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LiteralValue {
    /// Безразмерное точное рациональное число.
    Rational(ExactRational),
    /// Физическая величина с явной размерностью СИ и единицей измерения.
    Quantity {
        /// Точное рациональное значение в единице `unit`.
        value: ExactRational,
        /// Физическая размерность величины.
        quantity: PhysicalQuantity,
        /// Единица измерения значения.
        unit: UnitOfMeasure,
    },
    /// Точное 64-битное целое число.
    Int(i64),
    /// Логическая константа.
    Bool(bool),
    /// Строковая константа.
    String(String),
    /// Код значения перечисления.
    Enum(String),
    /// Календарная дата (`NormDate`).
    Date(NormDate),
    /// Композитный предел огнестойкости конструкции (`R/E/I/W/S`).
    FireRating(FireResistanceRating),
    /// Идентификатор класса T-Box (для `Ontology`-осей `SmartTables`).
    Class(ClassId),
}

impl LiteralValue {
    /// Проверяет внутреннюю согласованность литерала (единицы СИ, коды `Enum` и строковые поля).
    pub fn validate(&self) -> Result<(), IrValidationError> {
        match self {
            Self::Quantity { quantity, unit, .. } if !unit.is_compatible_with(*quantity) => {
                Err(IrValidationError::IncompatibleLiteralUnit {
                    quantity: *quantity,
                    unit: *unit,
                })
            }
            Self::Enum(code) => validate_ident("literal.enum", code),
            Self::String(text) => validate_text("literal.string", text),
            _ => Ok(()),
        }
    }
}
