//! Контекст проекта строительства (`ProjectContextData`) и площадки (`SiteContextData`).
//!
//! Все числовые величины хранятся строго в `ExactRational` или целых типах без чисел с плавающей
//! точкой (инвариант I8).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::date::NormDate;
use crate::math::ExactRational;
use crate::status::SubstantiationRef;

/// Юрисдикция нормативного регулирования проекта строительства.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Jurisdiction {
    /// Республика Беларусь (СН, СП, ТКП, СТБ).
    By,
    /// Российская Федерация (СП, ГОСТ, ФЗ-123, ФЗ-384).
    Ru,
    /// Евразийский экономический союз (ТР ЕАЭС / ТР ТС).
    Eaeu,
}

/// Этап жизненного цикла объекта строительства, определяющий применимость ТНПА.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LifecycleScope {
    /// Новое строительство.
    NewBuild,
    /// Реконструкция и модернизация существующего объекта.
    Reconstruction,
    /// Капитальный ремонт.
    Overhaul,
}

/// Класс расчётных параметров наружного климата (СН 4.02.03 прил. Г / СП 131.13330).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClimateParameterClass {
    /// Параметры А (для систем вентиляции и воздушного душирования).
    ClassA,
    /// Параметры Б (для систем отопления и кондиционирования).
    ClassB,
}

/// Нормативный контекст проекта строительства (`ProjectContext` в Upper Ontology).
///
/// Фиксирует юрисдикцию, климатические/нагрузочные зоны, базовую дату среза ТНПА
/// и перечень приложенных документов-обоснований отступлений.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectContextData {
    /// Юрисдикция проекта (РБ, РФ или ЕАЭС).
    pub jurisdiction: Jurisdiction,
    /// Климатический район и подрайон (например, `"IIБ"` или `"IIВ"`).
    pub climate_region: String,
    /// Расчётный класс параметров наружного климата (А или Б).
    pub climate_param_class: ClimateParameterClass,
    /// Географическая широта площадки в градусах (`ExactRational` для инсоляции).
    pub latitude_deg: ExactRational,
    /// Ветровой район площадки (например, `"I"`, `"II"`, `"III"`).
    pub wind_region: String,
    /// Снеговой район площадки (например, `"III"`, `"IV"`).
    pub snow_region: String,
    /// Расчётная сейсмичность площадки в баллах по шкале MSK-64 (`0..=12`).
    pub seismic_intensity: u8,
    /// Стадия проектирования (например, `"А"`, `"С"`, `"П"`, `"Р"`).
    pub design_stage: String,
    /// Характер строительства (новое строительство, реконструкция, капремонт).
    pub lifecycle_scope: LifecycleScope,
    /// Базовая календарная дата среза действующих ТНПА (зафиксирована ТЗ/договором).
    pub regulatory_baseline_date: NormDate,
    /// Приложенные документы-обоснования отступлений (расчёты риска, СТУ, протоколы).
    pub substantiations: Vec<SubstantiationRef>,
}

impl ProjectContextData {
    /// Проверяет, приложен ли к проекту документ-обоснование с указанным идентификатором.
    #[must_use]
    pub fn has_substantiation(&self, artifact_id: &str) -> bool {
        self.substantiations
            .iter()
            .any(|item| item.artifact_id == artifact_id)
    }
}

/// Характеристики соседнего здания на генплане для проверок разрывов и инсоляции.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NeighborBuildingInfo {
    /// Идентификатор соседнего здания на генплане.
    pub building_id: String,
    /// Степень огнестойкости соседнего здания (например, `"I"`, `"II"`, `"III"`, `"IV"`).
    pub fire_resistance_degree: String,
    /// Класс конструктивной пожарной опасности (например, `"С0"`, `"С1"`, `"С2"`, `"С3"`).
    pub fire_hazard_class: String,
    /// Высота соседнего здания в метрах (точное рациональное число `ExactRational`).
    pub height_m: ExactRational,
    /// Минимальное расстояние до проектируемого здания в метрах (`ExactRational`).
    pub distance_m: ExactRational,
}

/// Контекст земельного участка и окружающей застройки (`SiteContext` в Upper Ontology).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SiteContextData {
    /// Идентификатор строительной площадки / генерального плана.
    pub site_id: String,
    /// Перечень соседних зданий, влияющих на противопожарные разрывы и затенение.
    pub neighbors: Vec<NeighborBuildingInfo>,
    /// Признак наличия запроектированных пожарных проездов вокруг объекта.
    pub has_fire_lanes: bool,
    /// Признак наличия затеняющей застройки (для проверок инсоляции и КЕО).
    pub has_shading_buildings: bool,
}

impl SiteContextData {
    /// Возвращает минимальное расстояние до ближайшего соседнего здания, если соседи заданы.
    #[must_use]
    pub fn min_neighbor_distance(&self) -> Option<&ExactRational> {
        self.neighbors.iter().map(|n| &n.distance_m).min()
    }
}
