//! Ядро T-Box онтологии `NormaCore`: замороженная Upper Ontology, типы, граф `OntologyGraph`,
//! предвычисленное замыкание `OntologyClosure` на `RoaringBitmap`, Closed-World валидатор
//! и детерминированный экспорт/импорт `OWL 2` / `SKOS`.

pub mod closure;
mod diamond_checks;
mod disjoint_checks;
mod error;
pub mod export_jsonld;
pub mod export_turtle;
pub mod graph;
mod inheritance;
mod jsonld_schema;
mod local_checks;
pub mod pitfalls;
mod relation;
pub mod roots;
mod seed;
mod tarjan;
pub mod types;
pub mod validator;
mod value_checks;

pub use closure::OntologyClosure;
pub use export_jsonld::{ExportError, export_owl_jsonld, import_owl_jsonld};
pub use export_turtle::{export_owl_turtle, export_skos_turtle};
pub use graph::{OntologyError, OntologyGraph};
pub(crate) use inheritance::compute_effective_properties;
pub use pitfalls::{
    DisjointExplanation, RoleDisjointExplanation, TBoxIssue, TBoxIssueKind, TBoxSeverity,
    TBoxValidationReport, ValidationStats,
};
pub use roots::{RootCategory, StandardProps, UpperRoleKind, UpperRootKind};
pub use types::{
    Cardinality, ClassDefinition, ClassLifecycle, ClassMutability, ClassPropertyBinding,
    FireResistanceRating, InheritedProperty, JurisdictionProfile, MaterialLayer, MeasurementMethod,
    OntologyScope, ParentEdge, PropertyDefinition, PropertyType, PropertyValue, RelationDefinition,
    RoleDefinition, StructFieldDef,
};
pub use validator::TBoxValidator;
