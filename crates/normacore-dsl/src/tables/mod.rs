//! Движок вычисления нормативных таблиц `SmartTables v3` (интерполяция, `EvalBudget` и модификаторы).

pub(crate) mod axis_ops;
mod cell_eval;
pub mod eval;
pub mod interp;
mod modifiers;

pub use eval::{evaluate_table, evaluate_table_with_budget};
