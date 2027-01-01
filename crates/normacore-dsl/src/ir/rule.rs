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
    MAX_ALTERNATIVE_BRANCHES, MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_META_LIST_ITEMS,
    MAX_RULES_PER_PKG, MAX_SOURCE_BYTES, MAX_TABLE_AXES, MAX_TABLES_PER_PKG, RuleHeader,
    check_limit, validate_ontology_scope,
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
    /// Проверяет лимиты и (при `check_exprs`) все выражения альтернативных веток.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Внутренняя проверка лимитов с опциональным обходом вложенных `Expr`.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        check_limit(
            "alternative_branches",
            self.branches.len(),
            MAX_ALTERNATIVE_BRANCHES,
        )?;
        check_limit(
            "allowed_substantiations",
            self.allowed_substantiations.len(),
            MAX_META_LIST_ITEMS,
        )?;
        if check_exprs {
            for expr in &self.branches {
                expr.validate()?;
            }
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
    /// Проверяет лимиты и все вложенные выражения тела правила.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Внутренняя проверка лимитов тела правила с опциональным обходом `Expr`.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        match self {
            Self::Assertion {
                target,
                alternatives,
            } => {
                if check_exprs {
                    target.validate()?;
                }
                alternatives.validate_inner(check_exprs)
            }
            Self::TableCheck {
                args,
                target_expr,
                alternatives,
                ..
            } => {
                check_limit("table_check_args", args.len(), MAX_TABLE_AXES)?;
                if check_exprs {
                    for arg in args {
                        arg.validate()?;
                    }
                    target_expr.validate()?;
                }
                alternatives.validate_inner(check_exprs)
            }
            Self::ManualCheck {
                required_evidence, ..
            } => check_limit(
                "required_evidence",
                required_evidence.len(),
                MAX_META_LIST_ITEMS,
            ),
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

    /// Проверяет идентификаторы, селектор, `DoS`-лимиты и все выражения правила.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Внутренняя проверка правила; `check_exprs = false` избегает двойного обхода при `TryFrom`.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        if self.id.trim().is_empty() {
            return Err(IrValidationError::EmptyIdentifier { kind: "rule.id" });
        }
        if self.clause_id.trim().is_empty() {
            return Err(IrValidationError::EmptyIdentifier {
                kind: "rule.clause_id",
            });
        }
        check_limit("rule.overrides", self.overrides.len(), MAX_META_LIST_ITEMS)?;
        self.selector.validate()?;
        if check_exprs {
            if let Some(ctx) = &self.context {
                ctx.validate()?;
            }
            if let Some(exc) = &self.exclude_when {
                exc.validate()?;
            }
        }
        self.body.validate_inner(check_exprs)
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
    /// Проверяет допустимость слоя (`1..=MAX_DERIVED_LAYERS`), лимиты и выражение.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Внутренняя проверка производного свойства с опциональным обходом `Expr`.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        if self.layer == 0 || self.layer > MAX_DERIVED_LAYERS {
            return Err(IrValidationError::InvalidDerivedLayer {
                layer: self.layer,
                max: MAX_DERIVED_LAYERS,
            });
        }
        check_limit(
            "derived.depends_on",
            self.depends_on.len(),
            MAX_META_LIST_ITEMS,
        )?;
        validate_ontology_scope(&self.owner_scope)?;
        if check_exprs {
            self.expr.validate()?;
        }
        Ok(())
    }
}

/// Непроверенный DTO для валидирующей десериализации `RulePackageIr`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(rename = "RulePackageIr")]
pub(crate) struct RawRulePackageIr {
    /// Версия схемы `Core IR` (`CORE_IR_SCHEMA_VERSION == 1`).
    schema_version: u32,
    /// Метаданные нормативного документа.
    document: DocumentMeta,
    /// Базовая область применимости уровня документа.
    document_scope: DocumentScope,
    /// Стратифицированные производные свойства документа.
    derived_properties: Vec<DerivedPropertyDef>,
    /// Таблицы `SmartTables v3` документа.
    tables: Vec<SmartTable>,
    /// Список скомпилированных правил документа.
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
    /// Десериализует `RulePackageIr` из среза `JSON`-байтов с Fail-Closed лимитом `MAX_SOURCE_BYTES`.
    pub fn from_json_slice_bounded(bytes: &[u8]) -> Result<Self, IrValidationError> {
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(IrValidationError::SourceTooLarge {
                actual: bytes.len(),
                max: MAX_SOURCE_BYTES,
            });
        }
        serde_json::from_slice(bytes).map_err(|e| IrValidationError::JsonParse(e.to_string()))
    }

    /// Проверяет версию схемы, `DoS`-лимиты, уникальность идентификаторов и инварианты всего пакета.
    pub fn validate_ir(&self) -> Result<(), IrValidationError> {
        self.validate_package_inner(true)
    }

    /// Общая валидация пакета; при `deep = false` не дублирует проверку уже валидированных `Table`/`Expr`.
    fn validate_package_inner(&self, deep: bool) -> Result<(), IrValidationError> {
        if self.schema_version != CORE_IR_SCHEMA_VERSION {
            return Err(IrValidationError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: CORE_IR_SCHEMA_VERSION,
            });
        }
        if self.document.doc_id.trim().is_empty() {
            return Err(IrValidationError::EmptyIdentifier {
                kind: "document.doc_id",
            });
        }
        check_limit(
            "document.references",
            self.document.references.len(),
            MAX_META_LIST_ITEMS,
        )?;
        self.document_scope.regulatory.validate()?;
        if let Some(fs) = &self.document_scope.facility_scope {
            validate_ontology_scope(fs)?;
        }
        if let Some(ss) = &self.document_scope.subject_scope {
            validate_ontology_scope(ss)?;
        }
        check_limit(
            "derived_properties",
            self.derived_properties.len(),
            MAX_DERIVED_PER_PKG,
        )?;
        check_limit("tables", self.tables.len(), MAX_TABLES_PER_PKG)?;
        check_limit("rules", self.rules.len(), MAX_RULES_PER_PKG)?;
        let mut derived_ids = HashSet::with_capacity(self.derived_properties.len());
        for def in &self.derived_properties {
            if !derived_ids.insert(def.prop_id) {
                return Err(IrValidationError::DuplicateId {
                    kind: "derived_property",
                    id: def.prop_id.0.to_string(),
                });
            }
            def.validate_inner(deep)?;
        }
        let mut table_ids = HashSet::with_capacity(self.tables.len());
        for table in &self.tables {
            if !table_ids.insert(table.id.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "table",
                    id: table.id.clone(),
                });
            }
            if deep {
                table.validate()?;
            }
        }
        let mut rule_ids = HashSet::with_capacity(self.rules.len());
        for rule in &self.rules {
            if !rule_ids.insert(rule.id.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "rule",
                    id: rule.id.clone(),
                });
            }
            rule.validate_inner(deep)?;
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
        // `SmartTable` и `Expr` уже прошли `TryFrom<Raw*>`, избегаем двойного прохода 100K записей.
        pkg.validate_package_inner(false)?;
        Ok(pkg)
    }
}
