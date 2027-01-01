//! Ядро базовых доменных типов, точной рациональной арифметики, единиц СИ,
//! федерации мега-BIM, Upper Ontology T-Box, аксиом `C_hard`/`C_plausible`
//! и Closed-World валидатора `NormaCore`.

pub mod axioms;
pub mod context;
pub mod date;
pub mod ids;
pub mod math;
pub mod ontology;
pub mod status;
pub mod units;

pub use axioms::{
    AxiomCmpOp, AxiomEvalStatus, AxiomExpr, AxiomLayer, AxiomLibrary, InstanceSnapshot,
    OntologyAxiom, RationalBound,
};
pub use context::{
    ClimateParameterClass, Jurisdiction, LifecycleScope, NeighborBuildingInfo, ProjectContextData,
    SiteContextData,
};
pub use date::{DateError, NormDate};
pub use ids::{
    ClassId, EntityId, FederationDiscipline, FederationError, GlobalEntityKey, IfcSchemaVersion,
    ModelFederation, ModelShard, PropId, RelationId, RoleId, ShardId, ShardRegistration, StringId,
};
pub use math::{ColumnScale, ExactRational, MathError, RoundMode, ScaledColumnValue, ScaledI64};
pub use ontology::{
    Cardinality, ClassDefinition, ClassLifecycle, ClassMutability, ClassPropertyBinding,
    DisjointExplanation, ExportError, FireResistanceRating, InheritedProperty, JurisdictionProfile,
    MaterialLayer, MeasurementMethod, OntologyClosure, OntologyError, OntologyGraph, OntologyScope,
    ParentEdge, PropertyDefinition, PropertyType, PropertyValue, RelationDefinition,
    RoleDefinition, RoleDisjointExplanation, RootCategory, StandardProps, StructFieldDef,
    TBoxIssue, TBoxIssueKind, TBoxSeverity, TBoxValidationReport, TBoxValidator, UpperRoleKind,
    UpperRootKind, ValidationStats, export_owl_jsonld, export_owl_turtle, export_skos_turtle,
    import_owl_jsonld,
};
pub use status::{
    ComplianceStatus, ComplianceVerdict, DeonticModality, GeometryQuality, SubstantiationKind,
    SubstantiationRef,
};
pub use units::{AffineConversion, PhysicalQuantity, UnitError, UnitOfMeasure, convert_exact};
