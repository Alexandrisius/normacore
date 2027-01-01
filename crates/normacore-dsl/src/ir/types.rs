//! Базовые типы, лимиты `DoS`, деонтика и литералы `Core IR` (`normacore-dsl`).

use normacore_core::{
    ClassId, DeonticModality, ExactRational, FireResistanceRating, NormDate, OntologyScope,
    PhysicalQuantity, PropertyType, UnitOfMeasure,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Текущая версия схемы `Core IR` (`contracts/core-ir.schema.json`).
pub const CORE_IR_SCHEMA_VERSION: u32 = 1;
/// Максимальная глубина вложенности выражения `Expr` (защита от переполнения стека).
pub const MAX_EXPR_DEPTH: usize = 64;
/// Максимальное число узлов в одном дереве выражения `Expr`.
pub const MAX_EXPR_NODES: usize = 4_096;
/// Максимальное число осей одной таблицы `SmartTable`.
pub const MAX_TABLE_AXES: usize = 8;
/// Максимальное число записей в одной таблице `SmartTable`.
pub const MAX_TABLE_ENTRIES: usize = 100_000;
/// Максимальное число модификаторов (сносок) на одну таблицу `SmartTable`.
pub const MAX_MODIFIERS_PER_TABLE: usize = 256;
/// Максимальное число таблиц в одном пакете `RulePackageIr`.
pub const MAX_TABLES_PER_PKG: usize = 1_000;
/// Максимальное число правил в одном пакете `RulePackageIr`.
pub const MAX_RULES_PER_PKG: usize = 10_000;
/// Максимальное число производных свойств `DerivedProperties` в одном пакете.
pub const MAX_DERIVED_PER_PKG: usize = 2_000;
/// Максимальное число слоёв стратификации `DerivedProperties`.
pub const MAX_DERIVED_LAYERS: u16 = 64;
/// Максимальная глубина цепочки перекрёстных ссылок `CellValue::CrossRef`.
pub const MAX_CROSS_REF_DEPTH: usize = 8;
/// Максимальный размер исходного текста правила `Rule DSL` в байтах (`2 MiB`).
pub const MAX_SOURCE_BYTES: usize = 2_097_152;
/// Максимальное число элементов в множестве `Expr::InSet`, `PropIn` и `TableDomain::EnumSet`.
pub const MAX_IN_SET_ITEMS: usize = 1_024;
/// Максимальное число альтернативных веток `AlternativeCompliance.branches` в одном правиле.
pub const MAX_ALTERNATIVE_BRANCHES: usize = 64;
/// Максимальное число предикатов `RuleSelector.context_predicates` в одном правиле.
pub const MAX_SELECTOR_PREDICATES: usize = 128;
/// Максимальное число классов/ролей в одном списке `OntologyScope`.
pub const MAX_SCOPE_ITEMS: usize = 512;
/// Максимальное число параметров одного вызова `Expr::SpatialCall`.
pub const MAX_SPATIAL_PARAMS: usize = 32;
/// Максимальное число элементов в мета-списках (`overrides`, `references`, `depends_on`, `required_evidence`).
pub const MAX_META_LIST_ITEMS: usize = 256;
/// Стандартный бюджет шагов вычисления для защиты от экспоненциального DAG CPU `DoS`.
pub const MAX_EVAL_STEPS: usize = 65_536;

/// Ошибка структурной валидации `Core IR` при десериализации или проверке инвариантов.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IrValidationError {
    /// Неподдерживаемая версия схемы `Core IR`.
    #[error("неподдерживаемая версия схемы Core IR: {found}, ожидается {expected}")]
    UnsupportedSchemaVersion {
        /// Обнаруженная версия.
        found: u32,
        /// Ожидаемая версия.
        expected: u32,
    },
    /// Превышена максимальная глубина вложенности выражения.
    #[error("превышена максимальная глубина выражения ({max})")]
    ExprDepthExceeded {
        /// Предельно допустимая глубина.
        max: usize,
    },
    /// Превышено максимальное число узлов в выражении.
    #[error("превышено максимальное число узлов выражения ({max})")]
    ExprNodesExceeded {
        /// Предельно допустимое число узлов.
        max: usize,
    },
    /// Шаг округления `Round` не является строго положительным.
    #[error("шаг округления Round обязан быть строго положительным")]
    NonPositiveRoundStep,
    /// Превышен лимит элементов в коллекции `Core IR`.
    #[error("превышен лимит коллекции {kind}: {actual} > {max}")]
    CollectionLimitExceeded {
        /// Имя ограниченной коллекции.
        kind: &'static str,
        /// Фактическое число элементов.
        actual: usize,
        /// Максимально допустимое число.
        max: usize,
    },
    /// Нарушен инвариант границ диапазона (`min > max`).
    #[error("некорректный диапазон: нижняя граница больше верхней")]
    InvalidRangeBounds,
    /// Модификатор `Scale` имеет неположительный коэффициент.
    #[error("коэффициент модификатора Scale обязан быть строго положительным")]
    NonPositiveModifierScale,
    /// Модификатор `Clamp` не задаёт ни одной границы (`min` и `max` оба `None`).
    #[error("модификатор Clamp обязан задавать хотя бы одну границу (min или max)")]
    EmptyClampBounds,
    /// Некорректное описание таблицы `SmartTable`.
    #[error("некорректная структура SmartTable `{table_id}`: {reason}")]
    InvalidTable {
        /// Идентификатор таблицы.
        table_id: String,
        /// Причина ошибки.
        reason: String,
    },
    /// Некорректное значение единицы измерения в литерале `Quantity`.
    #[error("единица измерения {unit:?} несовместима с размерностью {quantity:?}")]
    IncompatibleLiteralUnit {
        /// Размерность.
        quantity: PhysicalQuantity,
        /// Единица измерения.
        unit: UnitOfMeasure,
    },
    /// Дублирующийся идентификатор в пакете `RulePackageIr`.
    #[error("дублирующийся идентификатор {kind}: `{id}`")]
    DuplicateId {
        /// Категория сущности (`rule`, `table`, `derived_property`, `table_modifier`).
        kind: &'static str,
        /// Повторяющийся идентификатор.
        id: String,
    },
    /// Пустой обязательный идентификатор сущности (`doc_id`, `rule.id`, `clause_id`, `modifier.id`).
    #[error("пустой обязательный идентификатор {kind}")]
    EmptyIdentifier {
        /// Имя поля идентификатора.
        kind: &'static str,
    },
    /// Недопустимый номер слоя `DerivedPropertyDef` (разрешены строго `1..=MAX_DERIVED_LAYERS`).
    #[error("недопустимый слой производного свойства {layer} (ожидается 1..={max})")]
    InvalidDerivedLayer {
        /// Заданный номер слоя.
        layer: u16,
        /// Верхняя граница слоя.
        max: u16,
    },
    /// Структурная ошибка узла выражения `Expr`.
    #[error("некорректное выражение Core IR: {0}")]
    InvalidExpr(&'static str),
    /// Структурная ошибка области применимости или селектора правила.
    #[error("некорректная область применимости / селектор: {0}")]
    InvalidScope(&'static str),
    /// Входной JSON-буфер превышает лимит `MAX_SOURCE_BYTES`.
    #[error("размер входного документа ({actual} байт) превышает лимит {max} байт")]
    SourceTooLarge {
        /// Фактический размер в байтах.
        actual: usize,
        /// Предельно допустимый размер.
        max: usize,
    },
    /// Ошибка разбора `JSON` при ограниченной десериализации пакета.
    #[error("ошибка разбора JSON Core IR: {0}")]
    JsonParse(String),
}

/// Проверяет, что длина коллекции `actual` не превышает верхний предел `max`.
pub(crate) const fn check_limit(
    kind: &'static str,
    actual: usize,
    max: usize,
) -> Result<(), IrValidationError> {
    if actual > max {
        Err(IrValidationError::CollectionLimitExceeded { kind, actual, max })
    } else {
        Ok(())
    }
}

/// Проверяет лимиты списков `OntologyScope` (защита от `DoS`).
pub(crate) fn validate_ontology_scope(scope: &OntologyScope) -> Result<(), IrValidationError> {
    check_limit(
        "scope.include_classes",
        scope.include_classes.len(),
        MAX_SCOPE_ITEMS,
    )?;
    check_limit(
        "scope.exclude_classes",
        scope.exclude_classes.len(),
        MAX_SCOPE_ITEMS,
    )?;
    check_limit(
        "scope.required_roles",
        scope.required_roles.len(),
        MAX_SCOPE_ITEMS,
    )?;
    check_limit(
        "scope.excluded_roles",
        scope.excluded_roles.len(),
        MAX_SCOPE_ITEMS,
    )
}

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
    /// Проверяет внутреннюю согласованность литерала (совместимость единицы СИ с размерностью).
    pub fn validate(&self) -> Result<(), IrValidationError> {
        if let Self::Quantity { quantity, unit, .. } = self
            && !unit.is_compatible_with(*quantity)
        {
            return Err(IrValidationError::IncompatibleLiteralUnit {
                quantity: *quantity,
                unit: *unit,
            });
        }
        Ok(())
    }
}
