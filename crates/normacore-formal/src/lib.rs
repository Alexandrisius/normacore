//! Формальный валидатор непротиворечивости нормативной базы `NormaCore`:
//! трансляция `Core IR → SMT-LIB2`, тёплый пул Z3/CVC5, ReMUS/MARCO,
//! геометрический верификатор таблиц и графовый анализ ссылок (`ascent`).

use normacore_dsl::RuleHeader;

/// Класс дефекта, обнаруженного формальным верификатором внутри корпуса норм.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormativeDefectKind {
    /// Прямое или составное противоречие (UNSAT Core / MUS).
    DirectContradiction,
    /// Деонтический конфликт без явного приоритета.
    DeonticConflict,
    /// Поглощение / избыточный дубль правила.
    Redundancy,
    /// Пробел или коллизия в `SmartTable`.
    TableAnomaly,
    /// Битая или циклическая перекрёстная ссылка.
    BrokenOrCyclicReference,
}

/// Запись об обнаруженном конфликте между правилами нормативной базы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsistencyFinding {
    /// Тип формального дефекта.
    pub kind: NormativeDefectKind,
    /// Идентификаторы правил, входящих в минимальный конфликтный набор (MUS).
    pub involved_rule_ids: Vec<String>,
    /// Краткое пояснение для эксперта.
    pub summary: String,
}

/// Проверяет, совместимо ли правило с полной доказательной верификацией в SMT.
#[must_use]
pub fn is_fully_smt_decidable(rule: &RuleHeader) -> bool {
    matches!(
        rule.profile,
        normacore_dsl::DecidabilityProfile::DecidableTable
            | normacore_dsl::DecidabilityProfile::DecidableLinear
    )
}
