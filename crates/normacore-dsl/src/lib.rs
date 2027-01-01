//! Базовый `Core IR` (`Expr`, `SmartTable`), движок `SmartTables v3` и контракты оценщика `NormaCore`.

pub mod eval;
pub mod ir;
pub mod tables;

pub use eval::{
    EvalBudget, EvalContext, EvalError, EvalVal, RuntimeValue, eval_and, eval_implies, eval_not,
    eval_or,
};
pub use ir::{
    AggregateOp, AggregationScope, AxisKey, AxisMatchMode, BinaryOp, BonusDirection,
    CORE_IR_SCHEMA_VERSION, CellValue, ClauseVerifiability, DecidabilityProfile, Expr,
    InterpolationMode, IrValidationError, LiteralValue, MAX_ALTERNATIVE_BRANCHES,
    MAX_CROSS_REF_DEPTH, MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_EVAL_STEPS, MAX_EXPR_DEPTH,
    MAX_EXPR_NODES, MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS,
    MAX_MODIFIER_RATIONAL_BITS, MAX_MODIFIERS_PER_TABLE, MAX_RULES_PER_PKG, MAX_SCOPE_ITEMS,
    MAX_SELECTOR_PREDICATES, MAX_SOURCE_BYTES, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES,
    MAX_TABLE_ENTRIES, MAX_TABLES_PER_PKG, MAX_TEXT_FIELD_LEN, MandatoryLevel, ModifierOp,
    ModifierPolicy, ProjectContextField, RuleHeader, SimplicialDiagonal, SiteContextField,
    SmartTable, SpatialLocality, SpatialPredicateKind, TableAxis, TableDomain, TableEntry,
    TableEvalOutcome, TableModifier, UnaryOp,
};
pub use tables::{evaluate_table, evaluate_table_with_budget};
