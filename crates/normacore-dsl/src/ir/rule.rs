//! Правила `RuleIr`, производные свойства `DerivedPropertyDef` и пакет `RulePackageIr`.

use std::collections::HashSet;
use std::hash::BuildHasher;

use normacore_core::{
    DeonticModality, OntologyGraph, OntologyScope, PropId, PropertyType, SubstantiationKind,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::ir::expr::{BinaryOp, Expr, UnaryOp};
use crate::ir::scope::{DocumentMeta, DocumentScope, RuleSelector, validated_ir};
use crate::ir::table::SmartTable;
use crate::ir::types::{
    CORE_IR_SCHEMA_VERSION, ClauseVerifiability, DecidabilityProfile, IrValidationError,
    MAX_ALTERNATIVE_BRANCHES, MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_EVAL_STEPS,
    MAX_EXPR_DEPTH, MAX_EXPR_NODES, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS, MAX_RULES_PER_PKG,
    MAX_TABLE_AXES, MAX_TABLES_PER_PKG, RuleHeader, check_limit, parse_json_bounded,
    validate_ident, validate_ontology_scope, validate_text,
};
use crate::typecheck::{
    ExprType, types_eq_comparable, types_ordered_comparable, unify_branch_types,
};

validated_ir! {
    validate_inner,
    /// Альтернативные пути соблюдения требования и допустимые документы-обоснования отступлений.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
    pub struct AlternativeCompliance {
        /// Плоские альтернативные ветки (дизъюнкция `primary || branch_1 || ... || branch_k`).
        pub branches: Vec<Expr>,
        /// Виды нормативных обоснований (ФЗ-384/ФЗ-653, ФЗ-123), покрывающих отступление.
        pub allowed_substantiations: Vec<SubstantiationKind>,
    }
}
impl AlternativeCompliance {
    /// Проверяет лимиты и все выражения альтернативных веток.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }
    /// Внутренняя проверка лимитов с опциональным обходом вложенных `Expr`.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        let (nb, ns) = (self.branches.len(), self.allowed_substantiations.len());
        check_limit("alternative_branches", nb, MAX_ALTERNATIVE_BRANCHES)?;
        check_limit("allowed_substantiations", ns, MAX_META_LIST_ITEMS)?;
        if check_exprs {
            self.branches.iter().try_for_each(Expr::validate)?;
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

validated_ir! {
    validate_inner,
    /// Исполняемое тело нормативного правила (3 взаимоисключающих режима).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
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
}
impl RuleBody {
    /// Проверяет лимиты и все вложенные выражения тела правила.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }
    /// Проверяет лимиты и все выражения тела правила.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        match self {
            Self::Assertion {
                target: t,
                alternatives: a,
            } => {
                if check_exprs {
                    t.validate()?;
                }
                a.validate_inner(check_exprs)
            }
            Self::TableCheck {
                table_id: id,
                args,
                target_expr: te,
                alternatives: a,
                ..
            } => {
                validate_ident("table_check.table_id", id)?;
                check_limit("table_check_args", args.len(), MAX_TABLE_AXES)?;
                if check_exprs {
                    args.iter().try_for_each(Expr::validate)?;
                    te.validate()?;
                }
                a.validate_inner(check_exprs)
            }
            Self::ManualCheck {
                instruction_ru: ins,
                required_evidence: ev,
            } => {
                validate_text("manual_check.instruction_ru", ins)?;
                check_limit("required_evidence", ev.len(), MAX_META_LIST_ITEMS)?;
                ev.iter()
                    .try_for_each(|e| validate_text("manual_check.required_evidence", e))
            }
        }
    }
}

validated_ir! {
    validate_inner,
    /// Полное скомпилированное нормативное правило в `Core IR`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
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
}
impl RuleIr {
    /// Десериализует `RuleIr` из среза `JSON`-байтов с Fail-Closed лимитом `MAX_SOURCE_BYTES`.
    pub fn from_json_slice_bounded(bytes: &[u8]) -> Result<Self, IrValidationError> {
        parse_json_bounded(bytes)
    }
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
    /// Проверяет звучность раннего `RoaringBitmap`-pushdown для данного правила в `K_3 + Err`.
    #[must_use]
    pub fn is_pushdown_safe(&self, graph: &OntologyGraph, derived: &[DerivedPropertyDef]) -> bool {
        let set: HashSet<PropId> = derived.iter().map(|d| d.prop_id).collect();
        self.is_pushdown_safe_with_set(graph, &set)
    }
    /// Быстрая `O(P)` версия `is_pushdown_safe` с предвычисленным множеством `derived_set`:
    /// проверяет совместимость с CSC, типобезопасность и отсутствие `Err`-узлов/переполнения
    /// общего `EvalBudget` в `context`/`exclude_when`, а также извлечённость предикатов.
    #[must_use]
    pub fn is_pushdown_safe_with_set<S: BuildHasher>(
        &self,
        graph: &OntologyGraph,
        derived_set: &HashSet<PropId, S>,
    ) -> bool {
        if !self.selector.is_pushdown_safe_with_set(graph, derived_set) {
            return false;
        }
        if self.selector.context_predicates.is_empty() {
            return true;
        }
        let Some(ctx) = &self.context else {
            return false;
        };
        let mut st = (0usize, 1usize);
        let ok = |e, st: &mut _| {
            safe_pushdown_type(e, 1, graph, derived_set, st).is_some_and(|t| t.is_bool())
        };
        if !ok(ctx, &mut st) || self.exclude_when.as_ref().is_some_and(|e| !ok(e, &mut st)) {
            return false;
        }
        let ext: HashSet<_> = crate::scope::extract_selector_predicates(ctx)
            .into_iter()
            .collect();
        self.selector
            .context_predicates
            .iter()
            .all(|p| ext.contains(p))
    }
    /// Внутренняя проверка правила; `check_exprs = false` избегает двойного обхода при десериализации.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        validate_ident("rule.id", &self.id)?;
        validate_ident("rule.clause_id", &self.clause_id)?;
        validate_text("rule.source_span", &self.source_span)?;
        check_limit("rule.overrides", self.overrides.len(), MAX_META_LIST_ITEMS)?;
        self.overrides
            .iter()
            .try_for_each(|ov| validate_ident("rule.overrides", ov))?;
        self.selector.validate()?;
        if check_exprs {
            [&self.context, &self.exclude_when]
                .into_iter()
                .flatten()
                .try_for_each(Expr::validate)?;
        }
        self.body.validate_inner(check_exprs)
    }
}

/// Звучно выводит тип выражения для раннего pushdown, гарантируя отсутствие `Err` в `K_3 + Err`
/// и укладывание в общий бюджет шагов `MAX_EVAL_STEPS` (`st = (nodes, steps)`).
fn safe_pushdown_type<S: BuildHasher>(
    expr: &Expr,
    depth: usize,
    graph: &OntologyGraph,
    der: &HashSet<PropId, S>,
    st: &mut (usize, usize),
) -> Option<ExprType> {
    use self::{BinaryOp as B, Expr as E, ExprType as Et, PropertyType as Pt, UnaryOp::Not};
    (st.0, st.1) = (st.0 + 1, st.1.saturating_add(1));
    if depth > MAX_EXPR_DEPTH || st.0 > MAX_EXPR_NODES || st.1 > MAX_EVAL_STEPS {
        return None;
    }
    let (next, bool_ty) = (depth + 1, Et::Property(Pt::ScalarBool));
    match expr {
        E::Literal(lit) => {
            lit.validate().ok()?;
            Some(Et::from_literal(lit))
        }
        E::SelfProp(p) => {
            let def = (!der.contains(p)).then(|| graph.property(*p)).flatten()?;
            (!def.is_derived && def.value_type.has_valid_units())
                .then(|| Et::Property(def.value_type.clone()))
        }
        E::SelfClass => Some(Et::ClassRef),
        E::ProjectField(f) => Some(Et::Property(f.value_type())),
        E::SiteField(f) => Some(Et::Property(f.value_type())),
        E::HasRole(_) | E::IsClass(_) => Some(bool_ty),
        E::Unary { op: Not, expr: sub } => safe_pushdown_type(sub, next, graph, der, st)?
            .is_bool()
            .then_some(bool_ty),
        E::Binary { op, left, right } if !matches!(op, B::Add | B::Sub | B::Mul | B::Div) => {
            let lt = safe_pushdown_type(left, next, graph, der, st)?;
            let rt = safe_pushdown_type(right, next, graph, der, st)?;
            let ok = match op {
                B::And | B::Or | B::Implies => lt.is_bool() && rt.is_bool(),
                B::MeetsFireRating => lt.is_fire_rating() && rt.is_fire_rating(),
                B::Eq | B::Neq => types_eq_comparable(&lt, &rt),
                B::Lt | B::Le | B::Gt | B::Ge => types_ordered_comparable(&lt, &rt),
                _ => false,
            };
            ok.then_some(bool_ty)
        }
        E::If {
            cond,
            then_branch,
            else_branch,
        } => {
            safe_pushdown_type(cond, next, graph, der, st)?
                .is_bool()
                .then_some(())?;
            let lt = safe_pushdown_type(then_branch, next, graph, der, st)?;
            let le = safe_pushdown_type(else_branch, next, graph, der, st)?;
            unify_branch_types(&lt, &le)
        }
        E::InRange {
            expr: sub,
            min: lo,
            max: hi,
            ..
        } => {
            let val = safe_pushdown_type(sub, next, graph, der, st)?;
            let lo_ty = safe_pushdown_type(lo, next, graph, der, st)?;
            let hi_ty = safe_pushdown_type(hi, next, graph, der, st)?;
            (types_ordered_comparable(&val, &lo_ty) && types_ordered_comparable(&val, &hi_ty))
                .then_some(bool_ty)
        }
        E::InSet { expr: sub, values } => {
            st.1 = st.1.saturating_add(values.len());
            if values.len() > MAX_IN_SET_ITEMS || st.1 > MAX_EVAL_STEPS {
                return None;
            }
            let val = safe_pushdown_type(sub, next, graph, der, st)?;
            for lit in values {
                lit.validate().ok()?;
                if !types_eq_comparable(&val, &Et::from_literal(lit)) {
                    return None;
                }
            }
            Some(bool_ty)
        }
        _ => None,
    }
}

validated_ir! {
    validate_inner,
    /// Определение стратифицированного производного свойства (`DerivedProperties`, слои `1..=64`).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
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
}
impl DerivedPropertyDef {
    /// Проверяет допустимость слоя (`1..=MAX_DERIVED_LAYERS`), лимиты и выражение.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }
    /// Внутренняя проверка производного свойства с опциональным обходом `Expr`.
    fn validate_inner(&self, check_exprs: bool) -> Result<(), IrValidationError> {
        if self.layer == 0 || self.layer > MAX_DERIVED_LAYERS {
            let (layer, max) = (self.layer, MAX_DERIVED_LAYERS);
            return Err(IrValidationError::InvalidDerivedLayer { layer, max });
        }
        validate_text("derived.source_span", &self.source_span)?;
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

validated_ir! {
    validate_package_inner,
    /// Корневой пакет `Core IR` (SSOT нормативного документа, `contracts/core-ir.schema.json`).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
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
}
impl RulePackageIr {
    /// Десериализует `RulePackageIr` из среза `JSON`-байтов с Fail-Closed лимитом `MAX_SOURCE_BYTES`.
    pub fn from_json_slice_bounded(bytes: &[u8]) -> Result<Self, IrValidationError> {
        parse_json_bounded(bytes)
    }
    /// Проверяет версию схемы, `DoS`-лимиты, уникальность идентификаторов и инварианты всего пакета.
    pub fn validate_ir(&self) -> Result<(), IrValidationError> {
        self.validate_package_inner(true)
    }
    /// Общая валидация пакета; при `deep = false` не дублирует проверку уже валидированных `Table`/`Expr`.
    fn validate_package_inner(&self, deep: bool) -> Result<(), IrValidationError> {
        if self.schema_version != CORE_IR_SCHEMA_VERSION {
            let (found, expected) = (self.schema_version, CORE_IR_SCHEMA_VERSION);
            return Err(IrValidationError::UnsupportedSchemaVersion { found, expected });
        }
        self.document.validate()?;
        self.document_scope.validate()?;
        let (nd, nt, nr) = (
            self.derived_properties.len(),
            self.tables.len(),
            self.rules.len(),
        );
        check_limit("derived_properties", nd, MAX_DERIVED_PER_PKG)?;
        check_limit("tables", nt, MAX_TABLES_PER_PKG)?;
        check_limit("rules", nr, MAX_RULES_PER_PKG)?;
        let dup = |kind, id| IrValidationError::DuplicateId { kind, id };
        let mut d_ids = HashSet::with_capacity(nd);
        for d in &self.derived_properties {
            d.validate_inner(deep)?;
            if !d_ids.insert(d.prop_id) {
                return Err(dup("derived_property", d.prop_id.0.to_string()));
            }
        }
        let mut t_ids = HashSet::with_capacity(nt);
        for t in &self.tables {
            if deep {
                t.validate()?;
            } else {
                validate_ident("table.id", &t.id)?;
            }
            if !t_ids.insert(t.id.as_str()) {
                return Err(dup("table", t.id.clone()));
            }
        }
        let mut r_ids = HashSet::with_capacity(nr);
        for r in &self.rules {
            r.validate_inner(deep)?;
            if !r_ids.insert(r.id.as_str()) {
                return Err(dup("rule", r.id.clone()));
            }
        }
        Ok(())
    }
}
