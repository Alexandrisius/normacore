//! Ядро базовых доменных типов `NormaCore`:
//! статусы вердиктов, деонтика, профили разрешимости и базовые ошибки.

/// Итоговый вердикт проверки объекта по нормативному правилу (инвариант I8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComplianceStatus {
    /// Объект удовлетворяет требованию нормы.
    Compliant,
    /// Объект нарушает требование нормы.
    NonCompliant,
    /// В данных проекта отсутствуют необходимые атрибуты или связи.
    InsufficientInformation,
    /// Норма субъективна или требует экспертной оценки человека.
    HumanRequired,
    /// Геометрия объекта повреждена или не тесселирована (Fail-Closed).
    Indeterminate,
}

/// Деонтическая модальность нормативного требования.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeonticModality {
    /// Обязательное требование («должно», «следует»).
    Must,
    /// Прямой запрет («не допускается», «запрещается»).
    MustNot,
    /// Допустимое решение («допускается»).
    May,
    /// Рекомендуемое требование («как правило», «рекомендуется»).
    Recommended,
}

/// Качество геометрии элемента после извлечения из BIM/IFC (Fail-Closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryQuality {
    /// Точная геометрия (аналитический примитив или корректный CSG-меш).
    Exact,
    /// Приближённая геометрия с контролируемой погрешностью.
    Approximate,
    /// Не удалось построить корректную геометрию.
    Failed,
}

impl GeometryQuality {
    /// Возвращает `true`, если геометрию допустимо использовать в строгой проверке.
    #[must_use]
    pub const fn is_usable_for_strict_check(self) -> bool {
        matches!(self, Self::Exact)
    }
}

#[cfg(test)]
mod tests {
    use super::GeometryQuality;

    #[test]
    fn fail_closed_blocks_failed_and_approximate_geometry() {
        assert!(GeometryQuality::Exact.is_usable_for_strict_check());
        assert!(!GeometryQuality::Approximate.is_usable_for_strict_check());
        assert!(!GeometryQuality::Failed.is_usable_for_strict_check());
    }
}
