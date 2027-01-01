//! Правила `RuleIr`, производные свойства `DerivedPropertyDef` и пакет `RulePackageIr`.

use std::collections::HashSet;

use normacore_core::{DeonticModality, OntologyScope, PropId, SubstantiationKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ir::expr::Expr;
use crate::ir::scope::{DocumentMeta, DocumentScope, RuleSelector};
use crate::ir::table::SmartTable;
use crate::ir::types::{
    CORE_IR_SCHEMA_VERSION, ClauseVerifiability, DecidabilityProfile, IrValidationError,
    MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_RULES_PER_PKG, MAX_TABLES_PER_PKG, RuleHeader,
};

/// Альтернативные пути соблюдения требования и допустимые документы-обоснования отступлений.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AlternativeCompliance {
    /// Плоские альтернативные ветки (дизъюнкция `primary || branch_1 || ... || branch_k`).
    pub branches: Vec<Expr>,
    /// Виды нормативных обоснований (ФЗ-384/ФЗ-653, ФЗ-123), покрывающих отступление.
    pub allowed_substantiations: Vec<SubstantiationKind>,
}

impl AlternativeCompliance {
    /// Проверяет все выражения альтернативных веток на лимиты `DoS` и инварианты.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        for expr in &self.branches {
            expr.validate()?;
        }
        Ok(())
    }
}

/// Оператор сравнения фактического значения объекта с итогом таблицы `SmartTable`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TableCmpOp {
    /// Фактическое значение равно табличному (`actual == table`).
    Eq,
    /// Фактическое значение не равно табличному (`actual != table`).
    Neq,
    /// Фактическое значение строго меньше табличного (`actual < table`).
    Lt,
    /// Фактическое значение не превышает табличное (`actual <= table`).
    Le,
    /// Фактическое значение строго больше табличного (`actual > table`).
    Gt,
    /// Фактическое значение не меньше табличного (`actual >= table`).
    Ge,
    /// Фактическое значение попадает в замкнутый табличный диапазон `[min, max]`.
    InRange,
    /// Фактический предел огнестойкости удовлетворяет табличному (`actual.meets(table)`).
    MeetsFireRating,
}

/// Исполняемое тело нормативного правила (3 взаимоисключающих режима).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleBody {
    /// Логическое утверждение (`target: Bool`) с опциональными альтернативами и обоснованиями.
    Assertion {
        /// Основное булево требование правила.
        target: Expr,
        /// Альтернативные ветки выполнения и допустимые обоснования отступлений.
        alternatives: AlternativeCompliance,
    },
    /// Табличная проверка через `SmartTable` с ленивым `target_expr`, альтернативами и обоснованиями.
    TableCheck {
        /// Идентификатор таблицы `SmartTable` в пакете.
        table_id: String,
        /// Выражения входных аргументов таблицы.
        args: Vec<Expr>,
        /// Выражение фактического значения объекта (вычисляется лениво только для `Value | Range`).
        target_expr: Expr,
        /// Оператор сравнения `target_expr` с итогом таблицы.
        cmp: TableCmpOp,
        /// Альтернативные ветки выполнения и допустимые обоснования отступлений.
        alternatives: AlternativeCompliance,
    },
    /// Субъективная или документарная норма, требующая участия эксперта (`HumanRequired`).
    ManualCheck {
        /// Инструкция для эксперта на русском языке.
        instruction_ru: String,
        /// Перечень требуемых подтверждающих документов/доказательств.
        required_evidence: Vec<String>,
    },
}

impl RuleBody {
    /// Проверяет все вложенные выражения тела правила на лимиты `DoS` и инварианты.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        match self {
            Self::Assertion {
                target,
                alternatives,
            } => {
                target.validate()?;
                alternatives.validate()
            }
            Self::TableCheck {
                args,
                target_expr,
                alternatives,
                ..
            } => {
                for arg in args {
                    arg.validate()?;
                }
                target_expr.validate()?;
                alternatives.validate()
            }
            Self::ManualCheck { .. } => Ok(()),
        }
    }
}

/// Полное скомпилированное нормативное правило в `Core IR`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleIr {
    /// Уникальный идентификатор правила в пакете.
    pub id: String,
    /// Номер пункта/подпункта нормативного документа (связывает `SubstantiationRef.basis_clause`).
    pub clause_id: String,
    /// Человекочитаемая ссылка на источник (документ, раздел, пункт, строка).
    pub source_span: String,
    /// Ранг юридической силы документа (`lex superior` в `ascent`: ФЗ > СН/СП > ТКП/ГОСТ).
    pub authority_rank: u16,
    /// Идентификаторы правил, которые данное правило явно перекрывает (`overrides`).
    pub overrides: Vec<String>,
    /// Категория проверяемости пункта нормы.
    pub verifiability: ClauseVerifiability,
    /// Деонтическая модальность требования (`Must`, `MustNot`, `May`, `Recommended`).
    pub modality: DeonticModality,
    /// Профиль формальной разрешимости правила в SMT-движке.
    pub profile: DecidabilityProfile,
    /// Индексированный селектор области применимости и sound pushdown.
    pub selector: RuleSelector,
    /// Опциональное булево условие применимости правила (`when`, оценивается целиком в `K_3 + Err`).
    pub context: Option<Expr>,
    /// Опциональное условие исключения (`exclude_when`: `Ok(true) -> NotApplicable`).
    pub exclude_when: Option<Expr>,
    /// Тело правила (`Assertion`, `TableCheck` или `ManualCheck`).
    pub body: RuleBody,
}

impl RuleIr {
    /// Возвращает компактный заголовок `RuleHeader` для стыков с `engine`, `formal` и `ai`.
    #[must_use]
    pub fn header(&self) -> RuleHeader {
        RuleHeader {
            id: self.id.clone(),
            source_span: self.source_span.clone(),
            modality: self.modality,
            profile: self.profile,
        }
    }

    /// Проверяет все выражения правила на лимиты `DoS` и структурные инварианты.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        if let Some(ctx) = &self.context {
            ctx.validate()?;
        }
        if let Some(exc) = &self.exclude_when {
            exc.validate()?;
        }
        self.body.validate()
    }
}

/// Определение стратифицированного производного свойства (`DerivedProperties`, слои `1..=64`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DerivedPropertyDef {
    /// Идентификатор вычисляемого свойства (`PropertyDefinition.is_derived == true`).
    pub prop_id: PropId,
    /// Область объектов T-Box, для которых вычисляется это свойство.
    pub owner_scope: OntologyScope,
    /// Номер слоя вычисления (`1..=MAX_DERIVED_LAYERS` поверх Layer 0 IFC/Geo).
    pub layer: u16,
    /// Свойства, от которых зависит `expr` (проверяется и заполняется стратификатором).
    pub depends_on: Vec<PropId>,
    /// Выражение расчёта значения свойства.
    pub expr: Expr,
    /// Ссылка на пункт/методику расчёта в нормативном документе.
    pub source_span: String,
}

impl DerivedPropertyDef {
    /// Проверяет лимиты слоя и выражения производного свойства.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        if self.layer > MAX_DERIVED_LAYERS {
            return Err(IrValidationError::CollectionLimitExceeded {
                kind: "derived_layer",
                actual: usize::from(self.layer),
                max: usize::from(MAX_DERIVED_LAYERS),
            });
        }
        self.expr.validate()
    }
}

/// Непроверенный DTO для валидирующей десериализации `RulePackageIr`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(rename = "RulePackageIr")]
pub(crate) struct RawRulePackageIr {
    schema_version: u32,
    document: DocumentMeta,
    document_scope: DocumentScope,
    derived_properties: Vec<DerivedPropertyDef>,
    tables: Vec<SmartTable>,
    rules: Vec<RuleIr>,
}

/// Корневой пакет `Core IR` (SSOT нормативного документа, `contracts/core-ir.schema.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawRulePackageIr")]
pub struct RulePackageIr {
    /// Версия схемы `Core IR` (`CORE_IR_SCHEMA_VERSION == 1`).
    pub schema_version: u32,
    /// Метаданные нормативного документа.
    pub document: DocumentMeta,
    /// Базовая область применимости уровня документа.
    pub document_scope: DocumentScope,
    /// Стратифицированные производные свойства документа.
    pub derived_properties: Vec<DerivedPropertyDef>,
    /// Таблицы `SmartTables v3` документа.
    pub tables: Vec<SmartTable>,
    /// Список скомпилированных правил документа.
    pub rules: Vec<RuleIr>,
}

impl RulePackageIr {
    /// Проверяет версию схемы, `DoS`-лимиты, уникальность идентификаторов и инварианты всего пакета.
    pub fn validate_ir(&self) -> Result<(), IrValidationError> {
        if self.schema_version != CORE_IR_SCHEMA_VERSION {
            return Err(IrValidationError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: CORE_IR_SCHEMA_VERSION,
            });
        }
        if self.derived_properties.len() > MAX_DERIVED_PER_PKG {
            return Err(IrValidationError::CollectionLimitExceeded {
                kind: "derived_properties",
                actual: self.derived_properties.len(),
                max: MAX_DERIVED_PER_PKG,
            });
        }
        if self.tables.len() > MAX_TABLES_PER_PKG {
            return Err(IrValidationError::CollectionLimitExceeded {
                kind: "tables",
                actual: self.tables.len(),
                max: MAX_TABLES_PER_PKG,
            });
        }
        if self.rules.len() > MAX_RULES_PER_PKG {
            return Err(IrValidationError::CollectionLimitExceeded {
                kind: "rules",
                actual: self.rules.len(),
                max: MAX_RULES_PER_PKG,
            });
        }
        let mut derived_ids = HashSet::with_capacity(self.derived_properties.len());
        for def in &self.derived_properties {
            if !derived_ids.insert(def.prop_id) {
                return Err(IrValidationError::DuplicateId {
                    kind: "derived_property",
                    id: def.prop_id.0.to_string(),
                });
            }
            def.validate()?;
        }
        let mut table_ids = HashSet::with_capacity(self.tables.len());
        for table in &self.tables {
            if !table_ids.insert(table.id.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "table",
                    id: table.id.clone(),
                });
            }
            table.validate()?;
        }
        let mut rule_ids = HashSet::with_capacity(self.rules.len());
        for rule in &self.rules {
            if !rule_ids.insert(rule.id.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "rule",
                    id: rule.id.clone(),
                });
            }
            rule.validate()?;
        }
        Ok(())
    }
}

impl TryFrom<RawRulePackageIr> for RulePackageIr {
    type Error = IrValidationError;

    fn try_from(raw: RawRulePackageIr) -> Result<Self, Self::Error> {
        let pkg = Self {
            schema_version: raw.schema_version,
            document: raw.document,
            document_scope: raw.document_scope,
            derived_properties: raw.derived_properties,
            tables: raw.tables,
            rules: raw.rules,
        };
        pkg.validate_ir()?;
        Ok(pkg)
    }
}
