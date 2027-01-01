//! Модуль типизированного `Core IR` (`RulePackageIr`, `RuleIr`, `Expr`, `SmartTable`, `RuleSelector`).

pub mod expr;
pub(crate) mod expr_raw;
pub mod limits;
pub mod rule;
pub mod scope;
pub mod selector;
pub mod table;
pub(crate) mod table_checks;
pub(crate) mod table_validate;
pub mod types;

pub use expr::{AggregateOp, BinaryOp, Expr, UnaryOp};
pub use rule::{
    AlternativeCompliance, DerivedPropertyDef, RuleBody, RuleIr, RulePackageIr, TableCmpOp,
};
pub use scope::{
    ChapterScope, ClauseScope, DocumentMeta, DocumentScope, MergedScope, PartialRegulatoryScope,
    RegulatoryScope, RuleScopeOverride, RuleSelector, SelectorCmpOp, SelectorPredicate,
};
pub use table::{
    AxisKey, AxisMatchMode, BonusDirection, CellValue, InterpolationMode, ModifierOp,
    ModifierPolicy, SimplicialDiagonal, SmartTable, TableAxis, TableDomain, TableEntry,
    TableEvalOutcome, TableModifier,
};
pub use types::{
    AggregationScope, CORE_IR_SCHEMA_VERSION, ClauseVerifiability, DecidabilityProfile,
    IrValidationError, LiteralValue, MAX_ALTERNATIVE_BRANCHES, MAX_CROSS_REF_DEPTH,
    MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_EVAL_STEPS, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS, MAX_MODIFIER_RATIONAL_BITS,
    MAX_MODIFIERS_PER_TABLE, MAX_RULES_PER_PKG, MAX_SCOPE_ITEMS, MAX_SELECTOR_PREDICATES,
    MAX_SOURCE_BYTES, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES, MAX_TABLE_ENTRIES, MAX_TABLES_PER_PKG,
    MAX_TEXT_FIELD_LEN, MandatoryLevel, ProjectContextField, RuleHeader, SiteContextField,
    SpatialLocality, SpatialPredicateKind,
};
