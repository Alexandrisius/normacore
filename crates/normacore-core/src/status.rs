//! Статусы соответствия, деонтические модальности, качество геометрии и обоснования отступлений.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::date::NormDate;

/// Итоговый вердикт проверки объекта по нормативному правилу (6 статусов, инварианты I8 и I9).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ComplianceStatus {
    /// Объект удовлетворяет требованию нормы.
    Compliant,
    /// Объект нарушает требование нормы.
    NonCompliant,
    /// Правило не применимо к данному объекту (`when == false` или сработало `exclude_when`).
    NotApplicable,
    /// В данных проекта отсутствуют необходимые атрибуты или связи.
    InsufficientInformation,
    /// Норма субъективна или требует экспертной оценки человека (`RuleBody::ManualCheck`).
    HumanRequired,
    /// Геометрия повреждена или пограничный случай не разрешён (Fail-Closed).
    Indeterminate,
}

/// Тип документа-обоснования отступления от типовых требований (ФЗ-384 в ред. ФЗ-653, ФЗ-123).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubstantiationKind {
    /// Расчёт пожарного риска (ст. 6 ФЗ-123 / ТКП).
    FireRiskCalculation,
    /// Специальные технические условия (СТУ).
    SpecialTechnicalConditions,
    /// Протокол огневых или конструктивных испытаний (ГОСТ 30247 / СТБ 1961).
    TestProtocol,
    /// Расчётное или численное моделирование (CFD, прочностной расчёт).
    ModelingReport,
    /// Экспертное заключение уполномоченной организации.
    ExpertOpinion,
}

/// Ссылка на приложенный к проекту артефакт обоснования отступления.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct SubstantiationRef {
    /// Идентификатор приложенного документа-артефакта.
    pub artifact_id: String,
    /// Вид нормативного обоснования.
    pub kind: SubstantiationKind,
    /// Ссылка на пункт нормы, допускающий данное обоснование.
    pub basis_clause: String,
    /// Дата утверждения или выдачи документа-обоснования.
    pub issued_on: Option<NormDate>,
}

/// Расширенный вердикт правила с опциональным флагом законного отступления по обоснованию.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ComplianceVerdict {
    /// Один из шести канонических статусов проверки.
    pub status: ComplianceStatus,
    /// Заполняется, если отступление от требования покрыто валидным артефактом обоснования.
    pub waived_by: Option<SubstantiationRef>,
}

impl ComplianceVerdict {
    /// Создаёт вердикт без отступления по обоснованию.
    #[must_use]
    pub const fn new(status: ComplianceStatus) -> Self {
        Self {
            status,
            waived_by: None,
        }
    }

    /// Создаёт вердикт с прикреплённым обоснованием отступления (ФЗ-384/ФЗ-653).
    #[must_use]
    pub const fn waived(status: ComplianceStatus, artifact: SubstantiationRef) -> Self {
        Self {
            status,
            waived_by: Some(artifact),
        }
    }

    /// Возвращает `true`, если нарушение покрыто зарегистрированным обоснованием.
    #[must_use]
    pub const fn is_waived(&self) -> bool {
        self.waived_by.is_some()
    }
}

/// Деонтическая модальность нормативного требования.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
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

/// Качество геометрии элемента после извлечения из BIM/IFC (Fail-Closed, инвариант I8).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GeometryQuality {
    /// Точная геометрия с нулевой ошибкой хорды (Tier A аналитика или плоскогранный CSG-меш).
    Exact,
    /// Приближённая геометрия Tier B с известной верхней границей погрешности `chord_error_m`.
    Approximate,
    /// Не удалось построить корректную геометрию (CSG-сбой, превышение бюджета или дырявый меш).
    Failed,
}

impl GeometryQuality {
    /// Возвращает `true`, если геометрия имеет нулевую ошибку хорды и пригодна для строгой
    /// проверки без поправки на `chord_error_m` и Tier C (`ADR-0002`).
    ///
    /// Для `Approximate` (Tier B) строгий вердикт допустим вне «серой зоны» `|signed_d - thr| > err`.
    #[must_use]
    pub const fn is_usable_for_strict_check(self) -> bool {
        matches!(self, Self::Exact)
    }

    /// Возвращает `true`, если геометрия имеет нулевую ошибку хорды (эквивалент `Exact`).
    #[must_use]
    pub const fn has_zero_chord_error(self) -> bool {
        matches!(self, Self::Exact)
    }

    /// Возвращает `true`, если геометрия не построена и обязана давать Fail-Closed `Indeterminate`.
    #[must_use]
    pub const fn is_failed(self) -> bool {
        matches!(self, Self::Failed)
    }
}
