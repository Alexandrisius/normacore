//! Регуляторные области и иерархия `Scope Inheritance` (реэкспортирует `RuleSelector`).

use normacore_core::{Jurisdiction, LifecycleScope, NormDate, OntologyScope};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

pub use crate::ir::selector::{RuleSelector, SelectorCmpOp, SelectorPredicate};
use crate::ir::types::{
    IrValidationError, MAX_META_LIST_ITEMS, MandatoryLevel, check_limit as lim, validate_ident,
    validate_ontology_scope, validate_text,
};

type IrRes<T = ()> = Result<T, IrValidationError>;

/// Объявляет тип `Core IR` с Fail-Closed `Deserialize` через локальный `Raw` + валидацию.
macro_rules! validated_ir {
    ($(#[$m:meta])* pub struct $n:ident { $($(#[$fm:meta])* pub $f:ident : $t:ty),+ $(,)? }) => {
        $(#[$m])* #[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
        pub struct $n { $($(#[$fm])* pub $f: $t),+ }
        impl<'de> Deserialize<'de> for $n {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)] struct Raw { $($f: $t),+ }
                let r = Raw::deserialize(d)?;
                let v = Self { $($f: r.$f),+ };
                v.validate().map_err(serde::de::Error::custom)?; Ok(v)
            }
        }
    };
    ($chk:ident, $(#[$m:meta])* pub struct $n:ident { $($(#[$fm:meta])* pub $f:ident : $t:ty),+ $(,)? }) => {
        $(#[$m])* pub struct $n { $($(#[$fm])* pub $f: $t),+ }
        impl<'de> Deserialize<'de> for $n {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)] struct Raw { $($f: $t),+ }
                let r = Raw::deserialize(d)?;
                let v = Self { $($f: r.$f),+ };
                v.$chk(false).map_err(serde::de::Error::custom)?; Ok(v)
            }
        }
    };
    ($chk:ident, $(#[$m:meta])* pub enum $n:ident { $($(#[$vm:meta])* $var:ident { $($(#[$fm:meta])* $f:ident : $t:ty),+ $(,)? }),+ $(,)? }) => {
        $(#[$m])* pub enum $n { $($(#[$vm])* $var { $($(#[$fm])* $f: $t),+ }),+ }
        impl<'de> Deserialize<'de> for $n {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)] #[serde(rename_all = "snake_case")]
                enum Raw { $($var { $($f: $t),+ }),+ }
                let v = match Raw::deserialize(d)? { $(Raw::$var { $($f),+ } => Self::$var { $($f),+ }),+ };
                v.$chk(false).map_err(serde::de::Error::custom)?; Ok(v)
            }
        }
    };
    (ren, $(#[$m:meta])* pub enum $n:ident { $($(#[$vm:meta])* ($rn:literal, $rv:ident) $var:ident { $($(#[$fm:meta])* $f:ident : $t:ty),+ $(,)? }),+ $(,)? }) => {
        $(#[$m])* #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, JsonSchema)] #[serde(rename_all = "snake_case")]
        pub enum $n { $($(#[$vm])* $var { $($(#[$fm])* $f: $t),+ }),+ }
        impl<'de> Deserialize<'de> for $n {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)] enum Raw { $(#[serde(rename = $rn)] $rv { $($f: $t),+ }),+ }
                let v = match Raw::deserialize(d)? { $(Raw::$rv { $($f),+ } => Self::$var { $($f),+ }),+ };
                v.validate().map_err(serde::de::Error::custom)?; Ok(v)
            }
        }
    };
}
pub(crate) use validated_ir;

/// Объявляет однотипные слои области с `validate` и Fail-Closed `Deserialize`.
macro_rules! scope_layers {
    ($($(#[$m:meta])* $n:ident),+ $(,)?) => { $(
        validated_ir! {
            $(#[$m])* #[derive(Default)] pub struct $n {
                /// Уточнение регуляторной области.
                pub regulatory: PartialRegulatoryScope,
                /// Уточнение области объекта/здания.
                pub facility_scope: Option<OntologyScope>,
                /// Уточнение области проверяемого элемента.
                pub subject_scope: Option<OntologyScope>,
            }
        }
        impl $n {
            /// Проверяет регуляторные инварианты и `DoS`-лимиты онтологических областей слоя.
            pub fn validate(&self) -> IrRes {
                self.regulatory.validate()?;
                opt_scope(self.facility_scope.as_ref())?;
                opt_scope(self.subject_scope.as_ref())
            }
        }
    )+ };
}

validated_ir! {
    /// Полная регуляторная область применимости правила (юрисдикция, статус, жизненный цикл, даты).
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
}
impl RegulatoryScope {
    /// Проверяет структурные инварианты регуляторной области (`effective_from <= effective_until`).
    pub fn validate(&self) -> Result<(), IrValidationError> {
        let n = self.lifecycle_scope.len();
        lim("lifecycle_scope", n, MAX_META_LIST_ITEMS)?;
        check_dates(self.effective_from, self.effective_until)
    }
    /// Проверяет применимость регуляторной области к проекту (юрисдикция, цикл и дата среза).
    #[must_use]
    pub fn matches_project(&self, jur: Jurisdiction, lc: LifecycleScope, date: NormDate) -> bool {
        (self.jurisdiction == Jurisdiction::Eaeu || self.jurisdiction == jur)
            && (self.lifecycle_scope.is_empty() || self.lifecycle_scope.contains(&lc))
            && self.effective_from.is_none_or(|d| date >= d)
            && self.effective_until.is_none_or(|d| date <= d)
    }
}
validated_ir! {
    /// Частичное переопределение регуляторной области для уровней раздела, пункта и правила.
    #[derive(Default)]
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
}
impl PartialRegulatoryScope {
    /// Проверяет лимит `lifecycle_scope` и согласованность дат `effective_from <= effective_until`.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        if let Some(lc) = &self.lifecycle_scope {
            lim("lifecycle_scope", lc.len(), MAX_META_LIST_ITEMS)?;
        }
        check_dates(self.effective_from, self.effective_until)
    }
}
validated_ir! {
    /// Метаданные нормативного документа (без дублирования полей `DocumentScope`).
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
}
impl DocumentMeta {
    /// Проверяет идентификатор, текстовые поля и лимит ссылок документа.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        validate_ident("document.doc_id", &self.doc_id)?;
        validate_text("document.code", &self.code)?;
        validate_text("document.title_ru", &self.title_ru)?;
        let n = self.references.len();
        lim("document.references", n, MAX_META_LIST_ITEMS)?;
        self.references
            .iter()
            .try_for_each(|r| validate_text("document.references", r))
    }
}
validated_ir! {
    /// Область применимости уровня документа (`DocumentScope`).
    pub struct DocumentScope {
        /// Базовая регуляторная область документа.
        pub regulatory: RegulatoryScope,
        /// Область объекта/здания в целом (`Building` / `Facility`), если ограничена документом.
        pub facility_scope: Option<OntologyScope>,
        /// Базовая область проверяемых элементов, если задана на уровне всего документа.
        pub subject_scope: Option<OntologyScope>,
    }
}
impl DocumentScope {
    /// Проверяет регуляторную область и `DoS`-лимиты онтологических областей документа.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.regulatory.validate()?;
        opt_scope(self.facility_scope.as_ref())?;
        opt_scope(self.subject_scope.as_ref())
    }
}
scope_layers!(
    /// Область применимости уровня раздела/главы документа (`ChapterScope`).
    ChapterScope,
    /// Область применимости уровня пункта документа (`ClauseScope`).
    ClauseScope,
    /// Локальное переопределение области применимости на уровне отдельного правила.
    RuleScopeOverride,
);
validated_ir! {
    /// Итоговая слитая область применимости после прохождения 4 уровней `Scope Inheritance`.
    pub struct MergedScope {
        /// Итоговая регуляторная область.
        pub regulatory: RegulatoryScope,
        /// Итоговая область объекта/здания (опционально).
        pub facility_scope: Option<OntologyScope>,
        /// Итоговая непустая область проверяемого элемента.
        pub subject_scope: OntologyScope,
    }
}
impl MergedScope {
    /// Проверяет инварианты и `DoS`-лимиты итоговой слитой области применимости.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.regulatory.validate()?;
        opt_scope(self.facility_scope.as_ref())?;
        validate_ontology_scope(&self.subject_scope)?;
        if self.subject_scope.include_classes.is_empty() {
            return Err(IrValidationError::InvalidScope("subject_scope пуст"));
        }
        Ok(())
    }
}

/// Проверяет лимиты опциональной области `OntologyScope`.
pub(crate) fn opt_scope(sc: Option<&OntologyScope>) -> IrRes {
    sc.map_or(Ok(()), validate_ontology_scope)
}

/// Проверяет согласованность опционального окна дат (`effective_from <= effective_until`).
fn check_dates(a: Option<NormDate>, b: Option<NormDate>) -> IrRes {
    if a.zip(b).is_some_and(|(f, u)| f > u) {
        return Err(IrValidationError::InvalidScope(
            "effective_from > effective_until",
        ));
    }
    Ok(())
}
