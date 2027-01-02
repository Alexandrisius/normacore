//! Типизированный `Core IR`, `Scope Inheritance`, статический тайпчекер, `SmartTables v3` и оценщик `NormaCore`.

pub mod eval;
pub mod ir;
pub mod schema;
pub mod scope;
pub mod syntax;
pub mod tables;
pub mod typecheck;

pub use eval::{
    EntityRecord, EvalBudget, EvalContext, EvalError, EvalVal, MapEvalContext, RuntimeValue,
    eval_and, eval_implies, eval_not, eval_or, evaluate_expr, evaluate_expr_with_budget,
    evaluate_expr_with_vars, evaluate_rule, evaluate_rule_with_budget,
};
pub use ir::{
    AggregateOp, AggregationScope, AlternativeCompliance, AxisKey, AxisMatchMode, BinaryOp,
    BonusDirection, CORE_IR_SCHEMA_VERSION, CellValue, ChapterScope, ClauseScope,
    ClauseVerifiability, DecidabilityProfile, DerivedPropertyDef, DocumentMeta, DocumentScope,
    Expr, InterpolationMode, IrValidationError, LiteralValue, MAX_ALTERNATIVE_BRANCHES,
    MAX_CROSS_REF_DEPTH, MAX_DERIVED_LAYERS, MAX_DERIVED_PER_PKG, MAX_EVAL_STEPS, MAX_EXPR_DEPTH,
    MAX_EXPR_NODES, MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS,
    MAX_MODIFIER_RATIONAL_BITS, MAX_MODIFIERS_PER_TABLE, MAX_RULES_PER_PKG, MAX_SCOPE_ITEMS,
    MAX_SELECTOR_PREDICATES, MAX_SOURCE_BYTES, MAX_SPATIAL_PARAMS, MAX_TABLE_AXES,
    MAX_TABLE_ENTRIES, MAX_TABLES_PER_PKG, MAX_TEXT_FIELD_LEN, MandatoryLevel, MergedScope,
    ModifierOp, ModifierPolicy, PartialRegulatoryScope, ProjectContextField, RegulatoryScope,
    RuleBody, RuleHeader, RuleIr, RulePackageIr, RuleScopeOverride, RuleSelector, SelectorCmpOp,
    SelectorPredicate, SimplicialDiagonal, SiteContextField, SmartTable, SpatialLocality,
    SpatialPredicateKind, TableAxis, TableCmpOp, TableDomain, TableEntry, TableEvalOutcome,
    TableModifier, UnaryOp,
};
pub use schema::{core_ir_json_schema, core_ir_json_schema_pretty};
pub use scope::{ScopeError, extract_selector_predicates, merge_scopes, stratify_derived};
pub use syntax::{
    DslAlternatives, DslAxis, DslAxisKey, DslCell, DslChapter, DslClause, DslDerived, DslDocument,
    DslDocumentScope, DslDomain, DslEntry, DslExpr, DslLit, DslModifier, DslModifierOp,
    DslOntologyScope, DslOutputType, DslPackage, DslPartialScope, DslRule, DslRuleBody, DslTable,
    SyntaxError, compile_dsl, expr_to_cnl_ru, format_dsl, lower_package, parse_dsl, rule_to_cnl_ru,
    to_cnl_ru,
};
pub use tables::{evaluate_table, evaluate_table_with_budget};
pub use typecheck::{
    ExprType, PackageTypeReport, TypeError, infer_rule_profile, typecheck_package,
};
