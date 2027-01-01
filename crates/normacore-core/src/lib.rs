//! Ядро базовых доменных типов, точной рациональной арифметики, единиц СИ,
//! федерации мега-BIM и контекста проекта/площадки `NormaCore`.

pub mod context;
pub mod date;
pub mod ids;
pub mod math;
pub mod status;
pub mod units;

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
pub use status::{
    ComplianceStatus, ComplianceVerdict, DeonticModality, GeometryQuality, SubstantiationKind,
    SubstantiationRef,
};
pub use units::{AffineConversion, PhysicalQuantity, UnitError, UnitOfMeasure, convert_exact};
