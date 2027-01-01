//! Движок вычисления нормативных таблиц `SmartTables v3` (интерполяция и сноски-модификаторы).

pub mod eval;
pub mod interp;
mod modifiers;

pub use eval::evaluate_table;
