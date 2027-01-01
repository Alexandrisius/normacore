//! Иерархическое наследование областей применимости (`Scope Inheritance`),
//! извлечение предикатов `RuleSelector` и стратификация `DerivedProperties`.

pub mod inherit;
pub mod stratify;

pub use inherit::{ScopeError, extract_selector_predicates, merge_scopes};
pub use stratify::stratify_derived;
