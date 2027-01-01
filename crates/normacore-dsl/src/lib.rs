//! Типизированный `Core IR`, парсер `Rule DSL` и модель `SmartTables`
//! с поддержкой диапазонов и 1D/2D линейной интерполяции.

use normacore_core::DeonticModality;

/// Профиль формальной разрешимости правила в SMT-движке (`docs/specs/rule-dsl-v2.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecidabilityProfile {
    /// Чистая таблица решений (геометрическая проверка + SMT).
    DecidableTable,
    /// Линейная арифметика и конечные домены (`QF_UFLIRA`).
    DecidableLinear,
    /// Нелинейные выражения с ограниченным таймаутом (`QF_NRA`).
    NonlinearBestEffort,
    /// Внешний геометрический предикат (Uninterpreted Function в SMT).
    SpatialOracle,
}

/// Минимальный заголовок скомпилированного правила в `Core IR`.
#[derive(Debug, Clone, PartialEq, Eq)]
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
