//! Ядро T-Box онтологии `NormaCore`: замороженная Upper Ontology, типы, граф `OntologyGraph`,
//! детерминированное наследование свойств и предвычисленное замыкание `OntologyClosure` на `RoaringBitmap`.

pub mod closure;
mod error;
pub mod graph;
mod inheritance;
pub mod roots;
mod seed;
pub mod types;

pub use closure::OntologyClosure;
pub use graph::{OntologyError, OntologyGraph};
pub(crate) use inheritance::compute_effective_properties;
pub use roots::{RootCategory, StandardProps, UpperRoleKind, UpperRootKind};
pub use types::{
    Cardinality, ClassDefinition, ClassLifecycle, ClassMutability, ClassPropertyBinding,
    FireResistanceRating, InheritedProperty, JurisdictionProfile, MaterialLayer, MeasurementMethod,
    OntologyScope, ParentEdge, PropertyDefinition, PropertyType, PropertyValue, RelationDefinition,
    RoleDefinition, StructFieldDef,
};
