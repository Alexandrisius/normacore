//! Регуляторные области, иерархия `Scope Inheritance` и селекторы `RuleSelector`.

use std::collections::HashSet;

use normacore_core::{
    Jurisdiction, LifecycleScope, NormDate, OntologyGraph, OntologyScope, PhysicalQuantity, PropId,
    PropertyType, convert_exact,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ir::rule::DerivedPropertyDef;
use crate::ir::types::{
    IrValidationError, LiteralValue, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS,
    MAX_SELECTOR_PREDICATES, MandatoryLevel, check_limit, validate_ontology_scope,
};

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
    /// Проверяет структурные инварианты регуляторной области (`effective_from <= effective_until`).
    pub fn validate(&self) -> Result<(), IrValidationError> {
        check_limit(
            "lifecycle_scope",
            self.lifecycle_scope.len(),
            MAX_META_LIST_ITEMS,
        )?;
        if let (Some(from), Some(until)) = (self.effective_from, self.effective_until)
            && from > until
        {
            return Err(IrValidationError::InvalidScope(
                "effective_from не может быть позже effective_until",
            ));
        }
        Ok(())
    }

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

    /// Проверяет лимиты и валидность литералов/границ предиката селектора.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        match self {
            Self::PropEq { value, .. }
            | Self::PropNeq { value, .. }
            | Self::PropCmp { value, .. } => value.validate(),
            Self::PropRange {
                min,
                max,
                inclusive_min,
                inclusive_max,
                ..
            } => {
                min.validate()?;
                max.validate()?;
                validate_literal_range(min, max, *inclusive_min, *inclusive_max)
            }
            Self::PropIn { values, .. } => {
                check_limit("selector_prop_in", values.len(), MAX_IN_SET_ITEMS)?;
                for lit in values {
                    lit.validate()?;
                }
                Ok(())
            }
            Self::PropBool { .. } => Ok(()),
        }
    }

    /// Проверяет, безопасно ли индексировать данный предикат по типу свойства `value_type` в CSC.
    fn is_sound_for_type(&self, value_type: &PropertyType) -> bool {
        if self.validate().is_err() {
            return false;
        }
        match self {
            Self::PropBool { .. } => matches!(value_type, PropertyType::ScalarBool),
            Self::PropEq { value, .. } | Self::PropNeq { value, .. } => {
                literal_matches_csc_type(value, value_type, false)
            }
            Self::PropCmp { value, .. } => literal_matches_csc_type(value, value_type, true),
            Self::PropRange { min, max, .. } => {
                literal_matches_csc_type(min, value_type, true)
                    && literal_matches_csc_type(max, value_type, true)
            }
            Self::PropIn { values, .. } => values
                .iter()
                .all(|lit| literal_matches_csc_type(lit, value_type, false)),
        }
    }
}

/// Проверяет упорядоченность и совместимость границ `SelectorPredicate::PropRange`.
fn validate_literal_range(
    min: &LiteralValue,
    max: &LiteralValue,
    inc_min: bool,
    inc_max: bool,
) -> Result<(), IrValidationError> {
    let ord = match (min, max) {
        (LiteralValue::Int(a), LiteralValue::Int(b)) => Some(a.cmp(b)),
        (LiteralValue::Rational(a), LiteralValue::Rational(b)) => Some(a.cmp(b)),
        (LiteralValue::Date(a), LiteralValue::Date(b)) => Some(a.cmp(b)),
        (
            LiteralValue::Quantity {
                value: a,
                quantity: qa,
                unit: ua,
            },
            LiteralValue::Quantity {
                value: b,
                quantity: qb,
                unit: ub,
            },
        ) if qty_compat(*qa, *qb) => {
            let c = qa.canonical_unit();
            let ca = convert_exact(a, *ua, c).map_err(|_| IrValidationError::InvalidRangeBounds)?;
            let cb = convert_exact(b, *ub, c).map_err(|_| IrValidationError::InvalidRangeBounds)?;
            Some(ca.cmp(&cb))
        }
        _ => None,
    };
    match ord {
        Some(std::cmp::Ordering::Greater) => Err(IrValidationError::InvalidRangeBounds),
        Some(std::cmp::Ordering::Equal) if !inc_min || !inc_max => {
            Err(IrValidationError::InvalidRangeBounds)
        }
        Some(_) => Ok(()),
        None => Err(IrValidationError::InvalidScope(
            "границы PropRange должны быть совместимыми упорядоченными литералами",
        )),
    }
}

/// Проверяет совместимость двух физических размерностей (`Dimensionless` <-> `Slope`).
const fn qty_compat(a: PhysicalQuantity, b: PhysicalQuantity) -> bool {
    matches!(
        (a, b),
        (PhysicalQuantity::Dimensionless, PhysicalQuantity::Slope)
            | (PhysicalQuantity::Slope, PhysicalQuantity::Dimensionless)
    ) || (a as u8 == b as u8)
}

/// Проверяет, принадлежит ли `ty` индексируемому скалярному типу CSC и совместим ли с `lit`.
fn literal_matches_csc_type(lit: &LiteralValue, ty: &PropertyType, ordered: bool) -> bool {
    match (ty, lit) {
        (
            PropertyType::ScalarQuantity { quantity: tq, .. },
            LiteralValue::Quantity {
                quantity: lq, unit, ..
            },
        ) => unit.is_compatible_with(*lq) && qty_compat(*tq, *lq),
        (
            PropertyType::ScalarQuantity {
                quantity:
                    PhysicalQuantity::Dimensionless | PhysicalQuantity::Slope | PhysicalQuantity::Count,
                ..
            }
            | PropertyType::ScalarInt,
            LiteralValue::Rational(_) | LiteralValue::Int(_),
        )
        | (PropertyType::ScalarDate, LiteralValue::Date(_)) => true,
        (PropertyType::ScalarBool, LiteralValue::Bool(_))
        | (PropertyType::ScalarString, LiteralValue::String(_))
        | (PropertyType::ScalarEnum { .. }, LiteralValue::Enum(_) | LiteralValue::String(_)) => {
            !ordered
        }
        _ => false,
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
    /// Проверяет структурные инварианты и `DoS`-лимиты селектора правила.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.regulatory_scope.validate()?;
        if let Some(fs) = &self.facility_scope {
            validate_ontology_scope(fs)?;
        }
        validate_ontology_scope(&self.subject_scope)?;
        check_limit(
            "selector_context_predicates",
            self.context_predicates.len(),
            MAX_SELECTOR_PREDICATES,
        )?;
        for pred in &self.context_predicates {
            pred.validate()?;
        }
        Ok(())
    }

    /// Проверяет, безопасны ли все `context_predicates` для раннего bitmap-pushdown в `engine`:
    /// каждое свойство существует в `graph`, не является `DerivedProperty`, а тип и оператор
    /// предиката звучно совместимы с CSC-индексом (без проглатывания ошибок типов `Err`).
    #[must_use]
    pub fn is_pushdown_safe(&self, graph: &OntologyGraph, derived: &[DerivedPropertyDef]) -> bool {
        let derived_set: HashSet<PropId> = derived.iter().map(|d| d.prop_id).collect();
        self.is_pushdown_safe_with_set(graph, &derived_set)
    }

    /// Быстрая $O(P)$ версия `is_pushdown_safe` с предвычисленным множеством `derived_ids`.
    #[must_use]
    #[allow(clippy::implicit_hasher)]
    pub fn is_pushdown_safe_with_set(
        &self,
        graph: &OntologyGraph,
        derived_ids: &HashSet<PropId>,
    ) -> bool {
        self.context_predicates.iter().all(|pred| {
            let pid = pred.prop_id();
            !derived_ids.contains(&pid)
                && graph
                    .property(pid)
                    .is_some_and(|def| !def.is_derived && pred.is_sound_for_type(&def.value_type))
        })
    }
}
