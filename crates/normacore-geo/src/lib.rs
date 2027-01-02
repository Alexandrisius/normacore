//! Геометрическое и пространственное ядро `NormaCore` (`f64` + единый `federation_origin`).
//!
//! Отвечает за пошардовый `IFC`-ingest, 100% safe `BlasStore`/`TLAS` (`ADR-0002`),
//! робастный `GWN` полого `TriMesh`, `rstar`, `ClashMatrix`, `MacroTopologyGraph` и Solibri-ядра.

pub mod blas_codec;
pub mod blas_store;
pub mod clash_matrix;
pub mod footprint;
pub mod gwn;
pub mod ingest_types;
pub mod model;
pub mod primitives;
pub mod tlas;
pub mod topology;
pub mod types;

pub use blas_codec::{
    BLAS_FORMAT_VERSION, BLAS_MAGIC, EncodedBlas, INDEX_FORMAT_VERSION, INDEX_MAGIC,
    PackIndexEntry, decode_blas, decode_index, encode_blas, encode_index,
};
pub use blas_store::{BlasCacheStats, BlasStore};
pub use clash_matrix::{ClashMatrix, ClashRule, SelectionSet};
pub use footprint::{
    Footprint2D, contour_signed_area, horizontal_footprint_distance, overlay_intersection_area,
    project_trimesh_footprint,
};
pub use gwn::{
    GWN_INSIDE_THRESHOLD, GWN_OUTSIDE_THRESHOLD, GwnClass, GwnEval, HollowShape,
    check_hollow_containment, classify_gwn, extract_component_samples,
    volumetric_penetration_lower_bound, winding_number_eval, winding_number_point,
};
pub use ingest_types::{
    DoorFillingLink, IngestConfig, IngestDiagnostics, MacroEdge, MacroNode, PortEndpoint,
    ShardIngestOutput, ShardMeta, SpaceBoundaryLink, StoreyInfo, StoreyTable,
};
pub use model::{
    AnalyticRefineSource, BlasMesh, BrepRefineRequest, ExternalBrepFallback, RefinedPart,
    TlasEntry, TlasPart, TlasPartKind,
};
pub use primitives::{Aabb3, AnalyticPrimitive};
pub use tlas::{SpatialIndex, TlasTable};
pub use topology::{MacroTopologyGraph, PortTopology};
pub use types::{
    BlasId, ElementGeometryMeta, GeoElementKind, GeoError, GeoResult, IndeterminateReason,
    LocalPoint3, MAX_BLAS_COMPRESSED_BYTES, MAX_BLAS_UNCOMPRESSED_BYTES, MAX_COMPONENTS_PER_MESH,
    MAX_FOOTPRINT_VERTICES, MAX_OBJ_BYTES, MAX_PACK_BYTES, MAX_REFINE_SEGMENTS, MAX_SEGMENT_LEN_M,
    MAX_SEGMENTS_PER_ENTITY, MAX_STEP_SUBGRAPH_BYTES, MemoryBudget, ShardCoordMode, StoreyId,
    SystemId, TileCoord, compute_shard_rtc,
};
