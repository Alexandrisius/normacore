//! Значения рантайма `RuntimeValue`, алгебра `K_3 + Err`, `EvalContext`, оценщик `Expr`/`RuleIr` и `MapEvalContext`.

mod agg;
mod cmp;
pub mod context;
pub mod evaluator;
pub mod map_context;
mod ops;
pub mod rule_eval;
pub mod value;

pub use context::EvalContext;
pub use evaluator::{evaluate_expr, evaluate_expr_with_budget, evaluate_expr_with_vars};
pub use map_context::{EntityRecord, MapEvalContext};
pub use rule_eval::{evaluate_rule, evaluate_rule_with_budget};
pub use value::{
    EvalBudget, EvalError, EvalVal, RuntimeValue, eval_and, eval_implies, eval_not, eval_or,
};
