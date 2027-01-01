//! Базовые значения рантайма `RuntimeValue`, 3-значный `EvalVal<T>` (`K_3 + Err`) и трейт `EvalContext`.

pub mod context;
pub mod value;

pub use context::EvalContext;
pub use value::{
    EvalBudget, EvalError, EvalVal, RuntimeValue, eval_and, eval_implies, eval_not, eval_or,
};
