//! Регуляторные области, иерархия `Scope Inheritance` и селекторы `RuleSelector`.

use normacore_core::{
    Jurisdiction, LifecycleScope, NormDate, OntologyGraph, OntologyScope, PropId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ir::rule::DerivedPropertyDef;
use crate::ir::types::{LiteralValue, MandatoryLevel};

/// Полная регуляторная область применимости правила (юрисдикция, статус, жизненный цикл, даты).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RegulatoryScope {
    /// Юрисдикция нормы (`BY`, `RU`, `EAEU`).
    pub jurisdiction: Jurisdiction,
    /// Уровень обязательности нормы.
    pub mandatory_level: MandatoryLevel,
    /// Допустимые виды строительства (`[]` означает применимость ко всем видам).
    pub lifecycle_scope: Vec<LifecycleScope>,
    /// Дата вступления редакции в силу (включительно).
    pub effective_from: Option<NormDate>,
    /// Дата окончания действия редакции (включительно).
    pub effective_until: Option<NormDate>,
}

impl RegulatoryScope {
    /// Проверяет применимость регуляторной области к проекту (юрисдикция, цикл и дата среза).
    #[must_use]
    pub fn matches_project(
        &self,
        project_jurisdiction: Jurisdiction,
        project_lifecycle: LifecycleScope,
        baseline_date: NormDate,
    ) -> bool {
        let jur_ok =
            self.jurisdiction == Jurisdiction::Eaeu || self.jurisdiction == project_jurisdiction;
        let lc_ok =
            self.lifecycle_scope.is_empty() || self.lifecycle_scope.contains(&project_lifecycle);
        let from_ok = self.effective_from.is_none_or(|d| baseline_date >= d);
        let until_ok = self.effective_until.is_none_or(|d| baseline_date <= d);
        jur_ok && lc_ok && from_ok && until_ok
    }
}

/// Частичное переопределение регуляторной области для уровней раздела, пункта и правила.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PartialRegulatoryScope {
    /// Уточнённая юрисдикция (должна быть совместима с родительской).
    pub jurisdiction: Option<Jurisdiction>,
    /// Переопределённый уровень обязательности.
    pub mandatory_level: Option<MandatoryLevel>,
    /// Суженный список видов строительства (пересекается с родительским).
    pub lifecycle_scope: Option<Vec<LifecycleScope>>,
    /// Уточнённая нижняя дата действия (берётся `max`).
    pub effective_from: Option<NormDate>,
    /// Уточнённая верхняя дата действия (берётся `min`).
    pub effective_until: Option<NormDate>,
}

/// Метаданные нормативного документа (без дублирования полей `DocumentScope`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentMeta {
    /// Уникальный машиночитаемый идентификатор документа.
    pub doc_id: String,
    /// Обозначение ТНПА (например, `"СН 4.02.03-2019"` или `"СП 1.13130.2020"`).
    pub code: String,
    /// Наименование документа на русском языке.
    pub title_ru: String,
    /// Идентификаторы/коды нормативных документов, на которые ссылается данный документ.
    pub references: Vec<String>,
}

/// Область применимости уровня документа (`DocumentScope`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentScope {
    /// Базовая регуляторная область документа.
    pub regulatory: RegulatoryScope,
    /// Область объекта/здания в целом (`Building` / `Facility`), если ограничена документом.
    pub facility_scope: Option<OntologyScope>,
    /// Базовая область проверяемых элементов, если задана на уровне всего документа.
    pub subject_scope: Option<OntologyScope>,
}

/// Область применимости уровня раздела/главы документа (`ChapterScope`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChapterScope {
    /// Уточнение регуляторной области.
    pub regulatory: PartialRegulatoryScope,
    /// Уточнение области объекта/здания.
    pub facility_scope: Option<OntologyScope>,
    /// Уточнение области проверяемого элемента.
    pub subject_scope: Option<OntologyScope>,
}

/// Область применимости уровня пункта документа (`ClauseScope`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClauseScope {
    /// Уточнение регуляторной области.
    pub regulatory: PartialRegulatoryScope,
    /// Уточнение области объекта/здания.
    pub facility_scope: Option<OntologyScope>,
    /// Уточнение области проверяемого элемента.
    pub subject_scope: Option<OntologyScope>,
}

/// Локальное переопределение области применимости на уровне отдельного правила.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleScopeOverride {
    /// Уточнение регуляторной области.
    pub regulatory: PartialRegulatoryScope,
    /// Уточнение области объекта/здания.
    pub facility_scope: Option<OntologyScope>,
    /// Уточнение области проверяемого элемента.
    pub subject_scope: Option<OntologyScope>,
}

/// Итоговая слитая область применимости после прохождения 4 уровней `Scope Inheritance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MergedScope {
    /// Итоговая регуляторная область.
    pub regulatory: RegulatoryScope,
    /// Итоговая область объекта/здания (опционально).
    pub facility_scope: Option<OntologyScope>,
    /// Итоговая непустая область проверяемого элемента.
    pub subject_scope: OntologyScope,
}

/// Оператор сравнения для индексации предикатов селектора.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SelectorCmpOp {
    /// Строго меньше (`<`).
    Lt,
    /// Меньше или равно (`<=`).
    Le,
    /// Строго больше (`>`).
    Gt,
    /// Больше или равно (`>=`).
    Ge,
}

/// Атомарный предикат контекста для sound `RoaringBitmap` pushdown в `normacore-engine`.
///
/// Формула безопасного отбора кандидатов в движке: `candidates &= (matches(P) | !present(prop))`,
/// чтобы элементы с отсутствующим свойством попадали в оценку и получали `InsufficientInformation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SelectorPredicate {
    /// Свойство равно константе (`prop == val`).
    PropEq {
        /// Идентификатор свойства.
        prop: PropId,
        /// Ожидаемое значение.
        value: LiteralValue,
    },
    /// Свойство не равно константе (`prop != val`).
    PropNeq {
        /// Идентификатор свойства.
        prop: PropId,
        /// Исключаемое значение.
        value: LiteralValue,
    },
    /// Сравнение свойства с константой (`prop op val`).
    PropCmp {
        /// Идентификатор свойства.
        prop: PropId,
        /// Оператор сравнения.
        op: SelectorCmpOp,
        /// Пороговое значение.
        value: LiteralValue,
    },
    /// Принадлежность свойства интервалу (`min <= prop <= max`).
    PropRange {
        /// Идентификатор свойства.
        prop: PropId,
        /// Нижняя граница диапазона.
        min: LiteralValue,
        /// Верхняя граница диапазона.
        max: LiteralValue,
        /// Включена ли нижняя граница.
        inclusive_min: bool,
        /// Включена ли верхняя граница.
        inclusive_max: bool,
    },
    /// Принадлежность свойства конечному множеству констант.
    PropIn {
        /// Идентификатор свойства.
        prop: PropId,
        /// Допустимые значения.
        values: Vec<LiteralValue>,
    },
    /// Булево свойство равно `expected`.
    PropBool {
        /// Идентификатор свойства.
        prop: PropId,
        /// Ожидаемое булево значение.
        expected: bool,
    },
}

impl SelectorPredicate {
    /// Возвращает идентификатор свойства `PropId`, к которому обращается предикат.
    #[must_use]
    pub const fn prop_id(&self) -> PropId {
        match self {
            Self::PropEq { prop, .. }
            | Self::PropNeq { prop, .. }
            | Self::PropCmp { prop, .. }
            | Self::PropRange { prop, .. }
            | Self::PropIn { prop, .. }
            | Self::PropBool { prop, .. } => *prop,
        }
    }
}

/// Индексированный селектор правила для быстрого отбора кандидатов на мега-BIM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleSelector {
    /// Область применимости к зданию/объекту в целом (если задана).
    pub facility_scope: Option<OntologyScope>,
    /// Область применимости к проверяемому элементу (классы + роли, без дублей).
    pub subject_scope: OntologyScope,
    /// Регуляторная область применимости (юрисдикция, цикл, окно дат).
    pub regulatory_scope: RegulatoryScope,
    /// Выведенные из `RuleIr.context` атомарные предикаты для sound pushdown.
    pub context_predicates: Vec<SelectorPredicate>,
}

impl RuleSelector {
    /// Проверяет, безопасны ли все `context_predicates` для раннего bitmap-pushdown в `engine`:
    /// каждое свойство должно существовать в `graph` и не быть вычисляемым (`DerivedProperty`).
    #[must_use]
    pub fn is_pushdown_safe(&self, graph: &OntologyGraph, derived: &[DerivedPropertyDef]) -> bool {
        self.context_predicates.iter().all(|pred| {
            let pid = pred.prop_id();
            graph.property(pid).is_some_and(|def| !def.is_derived)
                && !derived.iter().any(|d| d.prop_id == pid)
        })
    }
}
