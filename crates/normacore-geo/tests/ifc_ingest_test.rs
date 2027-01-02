//! Комплексные интеграционные тесты пошардового `IFC`-инжеста, аналитического извлечения
//! Tier A (`ifc_analytic`), реляционного сканера (`ifc_relations`), генераторов фикстур
//! (`synthetic`), `ModelFederation`, `TlasTable`, `PortTopology` и `MacroTopologyGraph`.

use std::collections::HashSet;
use std::f64::consts::FRAC_PI_2;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

use glam::DVec3;
use ifc_lite_core::EntityDecoder;
use ifc_lite_geometry::kernel::budget;
use normacore_core::{
    EntityId, FederationDiscipline, FederationError, GeometryQuality, GlobalEntityKey,
    IfcSchemaVersion, ModelFederation, ShardId,
};
use normacore_geo::{
    Aabb3, AnalyticRefineSource, BlasStore, COMPLEX_CURVE_CHORD_ERROR_M, GeoElementKind, GeoError,
    GwnClass, IngestConfig, MAX_AGGREGATE_DEPTH, MAX_STOREYS, MacroEdge, MacroTopologyGraph,
    MemoryBudget, PortTopology, ShardCoordMode, ShardIngestOutput, ShardMeta, SpatialIndex,
    StoreyId, StoreyTable, TileCoord, TlasEntry, TlasPartKind, TlasTable, classify_geo_kind,
    classify_gwn, extract_minimal_step_subgraph, generate_clean_office_floor_ifc,
    generate_dirty_revit_aggregates_ifc, generate_mega_bim_federation, ingest_ifc_shard,
    is_ingestible_product, refine_analytic_source, scan_ifc_relations, winding_number_eval,
    winding_number_point,
};
use petgraph::visit::IntoEdgeReferences;
use roaring::RoaringBitmap;

/// Тип результата интеграционных тестов без `unwrap`/`expect`/`panic!`.
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Блокировка синхронизации для детерминированной проверки глобальных лимитов `kernel::budget`.
///
/// Обычные тесты берут разделяемый `read`-замок и выполняются параллельно;
/// тест восстановления глобальных лимитов `CsgBudgetGuard` берёт эксклюзивный `write`-замок.
static TEST_INGEST_LOCK: RwLock<()> = RwLock::new(());

/// Базовый блок единиц СИ (`METRE` + `RADIAN`) для синтетических мини-файлов `IFC4`.
const DEFAULT_METRE_UNITS: &str = "#1=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
#2=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);\n\
#3=IFCUNITASSIGNMENT((#1,#2));\n";

/// Полный результат инжеста одного шарда для удобных проверок без громоздких кортежей.
struct SingleShardBundle {
    /// Зарегистрированная федерация моделей.
    federation: ModelFederation,
    /// Хранилище шаблонов `BLAS` после инжеста.
    blas_store: BlasStore,
    /// Исходный результат пошардового инжеста.
    output: ShardIngestOutput,
    /// Собранная таблица `TlasTable` по данному шарду.
    tlas: TlasTable,
}

/// `RAII`-страж восстановления исходных глобальных лимитов `ifc-lite-geometry::kernel::budget`.
struct GlobalBudgetGuard {
    /// Прежний глобальный лимит операций на один булев проход.
    saved_op_cap: Option<u64>,
    /// Прежний глобальный лимит операций на один элемент.
    saved_elem_cap: Option<u64>,
}

impl GlobalBudgetGuard {
    /// Сохраняет текущие глобальные лимиты `kernel::budget` до модификации в тесте.
    fn capture() -> Self {
        Self {
            saved_op_cap: budget::cap(),
            saved_elem_cap: budget::element_cap(),
        }
    }
}

impl Drop for GlobalBudgetGuard {
    fn drop(&mut self) {
        budget::set_cap(self.saved_op_cap);
        budget::set_element_cap(self.saved_elem_cap);
    }
}

/// Создаёт ошибку теста из текстового сообщения без использования `panic!`.
fn fail(msg: impl Into<String>) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other(msg.into()))
}

/// Возвращает путь к фикстуре в `golden-datasets/fixtures/<name>` относительно манифеста крейта.
fn fixture_path(file_name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../golden-datasets/fixtures")
        .join(file_name)
}

/// Создаёт метаданные шарда `IFC4` с заданными именем, дисциплиной, режимом и сдвигом.
fn make_shard_meta(
    name: &str,
    discipline: FederationDiscipline,
    coord_mode: ShardCoordMode,
    local_origin_offset: DVec3,
) -> ShardMeta {
    ShardMeta {
        name: name.to_owned(),
        discipline,
        source_schema: IfcSchemaVersion::Ifc4,
        local_origin_offset,
        coord_mode,
    }
}

/// Выполняет `ingest_ifc_shard` под разделяемым `read`-замком `TEST_INGEST_LOCK`.
fn run_ingest_shared(
    content: &[u8],
    meta: &ShardMeta,
    federation: &mut ModelFederation,
    blas_store: &mut BlasStore,
    config: &IngestConfig,
) -> Result<ShardIngestOutput, GeoError> {
    let _guard = TEST_INGEST_LOCK
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    ingest_ifc_shard(content, meta, federation, blas_store, config)
}

/// Инжестирует один `IFC`-шард и собирает `SingleShardBundle` с `TlasTable::from_shards`.
fn ingest_single_bundle(
    content: &[u8],
    fed_origin: DVec3,
    meta: &ShardMeta,
    config: &IngestConfig,
) -> TestResult<SingleShardBundle> {
    let mut federation = ModelFederation::new("test-federation", fed_origin)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let output = run_ingest_shared(content, meta, &mut federation, &mut blas_store, config)?;
    let tlas = TlasTable::from_shards(vec![output.clone()])?;
    Ok(SingleShardBundle {
        federation,
        blas_store,
        output,
        tlas,
    })
}

/// Находит единственную запись `TlasEntry` по исходному `STEP` `#id`.
fn find_entry_by_step(tlas: &TlasTable, step_id: u32) -> TestResult<&TlasEntry> {
    tlas.entries()
        .iter()
        .find(|entry| entry.step_id == step_id)
        .ok_or_else(|| fail(format!("не найдена запись TLAS для STEP #{step_id}")))
}

/// Проверяет близость двух `f64` в пределах допуска `eps` без `clippy::float_cmp`.
fn assert_near(actual: f64, expected: f64, eps: f64, label: &str) {
    let delta = (actual - expected).abs();
    assert!(
        delta <= eps,
        "{label}: ожидалось {expected} ± {eps}, получено {actual} (разница {delta})"
    );
}

/// Проверяет покоординатную близость двух `DVec3` в пределах допуска `eps`.
fn assert_vec3_near(actual: DVec3, expected: DVec3, eps: f64, label: &str) {
    let delta = (actual - expected).abs().max_element();
    assert!(
        delta <= eps,
        "{label}: ожидалось {expected:?} ± {eps}, получено {actual:?} (макс. разница {delta})"
    );
}

/// Проверяет близость границ `min` и `max` двух `Aabb3` в пределах допуска `eps`.
fn assert_aabb_near(
    actual: &Aabb3,
    expected_min: DVec3,
    expected_max: DVec3,
    eps: f64,
    label: &str,
) {
    assert_vec3_near(actual.min(), expected_min, eps, &format!("{label}.min"));
    assert_vec3_near(actual.max(), expected_max, eps, &format!("{label}.max"));
}

/// Собирает валидный минимальный `IFC4`-файл со скелетом `#1..#23` и пользовательским телом `body`.
fn build_minimal_ifc(unit_section: &str, body_lines: &str) -> String {
    format!(
        "ISO-10303-21;\n\
         HEADER;\n\
         FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');\n\
         FILE_NAME('synthetic-case.ifc','2026-01-01T00:00:00',('NormaCore'),('NormaCore'),\
         'normacore-geo::tests','NormaCore','');\n\
         FILE_SCHEMA(('IFC4'));\n\
         ENDSEC;\n\
         DATA;\n\
         {unit_section}\
         #4=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #5=IFCAXIS2PLACEMENT3D(#4,$,$);\n\
         #6=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#5,$);\n\
         #7=IFCDIRECTION((0.,0.,1.));\n\
         #8=IFCPROJECT('0NormaCoreCase0000008',$,'Тестовый проект',$,$,$,$,(#6),#3);\n\
         #9=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #10=IFCAXIS2PLACEMENT3D(#9,$,$);\n\
         #11=IFCLOCALPLACEMENT($,#10);\n\
         #12=IFCSITE('0NormaCoreCase0000012',$,'Участок',$,$,#11,$,$,.ELEMENT.,$,$,$,$,$);\n\
         #13=IFCLOCALPLACEMENT(#11,#5);\n\
         #14=IFCBUILDING('0NormaCoreCase0000014',$,'Корпус',$,$,#13,$,$,.ELEMENT.,$,$,$);\n\
         #15=IFCLOCALPLACEMENT(#13,#5);\n\
         #16=IFCBUILDINGSTOREY('0NormaCoreCase0000016',$,'Этаж 1',$,$,#15,$,$,.ELEMENT.,0.);\n\
         #21=IFCRELAGGREGATES('0NormaCoreCase0000021',$,$,$,#8,(#12));\n\
         #22=IFCRELAGGREGATES('0NormaCoreCase0000022',$,$,$,#12,(#14));\n\
         #23=IFCRELAGGREGATES('0NormaCoreCase0000023',$,$,$,#14,(#16));\n\
         {body_lines}\
         ENDSEC;\n\
         END-ISO-10303-21;\n"
    )
}

/// Вычисляет `GWN` для мировой точки `world_pt` относительно первой меш-части элемента `entry`.
fn gwn_of_single_mesh_entry(
    tlas: &TlasTable,
    blas_store: &BlasStore,
    entry: &TlasEntry,
    world_pt: DVec3,
) -> TestResult<(f64, GwnClass)> {
    let parts = tlas.parts_of(entry);
    assert_eq!(parts.len(), 1, "ожидалась ровно одна меш-часть Tier B");
    let TlasPartKind::Mesh { blas_id, .. } = parts[0].kind else {
        return Err(fail(
            "ожидалась часть TlasPartKind::Mesh, получена Analytic",
        ));
    };
    let mesh = blas_store.get(blas_id)?;
    let local_pt = parts[0].world_pose.inverse_transform_point(world_pt);
    let gwn_val = winding_number_point(local_pt, mesh.vertices(), mesh.indices());
    let eval = winding_number_eval(local_pt, mesh.vertices(), mesh.indices());
    Ok((gwn_val, classify_gwn(eval)))
}

/// Вычисляет ожидаемый `EntityId` элемента генератора `generate_mega_bim_federation`.
fn mega_bim_entity_id(
    section: u32,
    storey: u32,
    local: u32,
    storeys_total: u32,
    per_cell: u32,
) -> EntityId {
    EntityId((section * storeys_total + storey) * per_cell + local + 1)
}

// ============================================================================
// Группа 1: Синтетическая фикстура `clean-office-floor.ifc` (9 тестов)
// ============================================================================

/// Проверяет побайтное совпадение файла `clean-office-floor.ifc` с `generate_clean_office_floor_ifc`.
#[test]
fn clean_fixture_matches_generator_byte_for_byte() -> TestResult {
    let disk_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let generated = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    assert!(
        !disk_bytes.contains(&b'\r'),
        "фикстура clean-office-floor.ifc обязана иметь окончания строк LF"
    );
    assert_eq!(disk_bytes, generated.as_bytes());
    Ok(())
}

/// Проверяет сквозной инжест `clean-office-floor.ifc`, диагностики и сборку `TlasTable`.
#[test]
fn clean_fixture_end_to_end_ingest_counts_and_diagnostics() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "AR_Clean",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;
    let diag = &bundle.output.diagnostics;

    assert_eq!(diag.failed_count, 0);
    assert_eq!(diag.csg_failure_events, 0);
    assert_eq!(diag.budget_refusal_events, 0);
    assert_eq!(diag.failed_opening_events, 0);
    assert!(diag.tier_a_count >= 4, "ожидалось tier_a_count >= 4");
    assert!(diag.tier_b_count >= 2, "ожидалось tier_b_count >= 2");
    assert_eq!(bundle.tlas.len(), 11);
    assert_eq!(bundle.federation.total_entities(), 11);
    assert_eq!(bundle.output.shard_id, ShardId(0));

    let unique_ids: HashSet<EntityId> = bundle.tlas.entries().iter().map(|e| e.entity_id).collect();
    assert_eq!(unique_ids.len(), bundle.tlas.len());
    Ok(())
}

/// Проверяет, что круглая колонна `#73` идёт строго в Tier A `Cylinder` с точным `world_aabb`.
#[test]
fn clean_fixture_round_column_is_tier_a_cylinder() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "AR_Col",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;
    let col_entry = find_entry_by_step(&bundle.tlas, 73)?;

    assert_eq!(col_entry.kind, GeoElementKind::Column);
    assert_eq!(col_entry.quality, GeometryQuality::Exact);
    let parts = bundle.tlas.parts_of(col_entry);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Analytic(prim) = parts[0].kind else {
        return Err(fail(
            "колонна #73 обязана быть аналитическим примитивом Tier A",
        ));
    };
    let Some((half_height, radius)) = prim.as_cylinder() else {
        return Err(fail("колонна #73 обязана быть AnalyticPrimitive::Cylinder"));
    };
    assert_near(half_height, 1.65, 1e-6, "half_height колонны");
    assert_near(radius, 0.25, 1e-6, "radius колонны");
    assert_aabb_near(
        &parts[0].world_aabb,
        DVec3::new(1.75, 1.75, 0.0),
        DVec3::new(2.25, 2.25, 3.3),
        1e-6,
        "world_aabb колонны",
    );
    Ok(())
}

/// Проверяет, что глухая стена `#65` и балка `#81` идут строго в Tier A `Cuboid`.
#[test]
fn clean_fixture_solid_wall_and_beam_are_tier_a_cuboids() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "AR_Solid",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let wall_entry = find_entry_by_step(&bundle.tlas, 65)?;
    assert_eq!(wall_entry.kind, GeoElementKind::Wall);
    assert_eq!(wall_entry.quality, GeometryQuality::Exact);
    let wall_parts = bundle.tlas.parts_of(wall_entry);
    assert_eq!(wall_parts.len(), 1);
    let TlasPartKind::Analytic(wall_prim) = wall_parts[0].kind else {
        return Err(fail("глухая стена #65 обязана быть Tier A"));
    };
    let Some(wall_half) = wall_prim.as_cuboid() else {
        return Err(fail("глухая стена #65 обязана быть Cuboid"));
    };
    assert_vec3_near(
        wall_half,
        DVec3::new(5.0, 0.15, 1.65),
        1e-6,
        "half_extents стены #65",
    );
    assert_aabb_near(
        &wall_entry.aabb,
        DVec3::new(0.0, -0.15, 0.0),
        DVec3::new(10.0, 0.15, 3.3),
        1e-6,
        "aabb стены #65",
    );

    let beam_entry = find_entry_by_step(&bundle.tlas, 81)?;
    assert_eq!(beam_entry.kind, GeoElementKind::Beam);
    assert_eq!(beam_entry.quality, GeometryQuality::Exact);
    let beam_parts = bundle.tlas.parts_of(beam_entry);
    assert_eq!(beam_parts.len(), 1);
    let TlasPartKind::Analytic(beam_prim) = beam_parts[0].kind else {
        return Err(fail("балка #81 обязана быть Tier A"));
    };
    let Some(beam_half) = beam_prim.as_cuboid() else {
        return Err(fail("балка #81 обязана быть Cuboid"));
    };
    assert_vec3_near(
        beam_half,
        DVec3::new(3.0, 0.15, 0.2),
        1e-6,
        "half_extents балки #81",
    );
    assert_aabb_near(
        &beam_entry.aabb,
        DVec3::new(2.0, 1.85, 2.9),
        DVec3::new(8.0, 2.15, 3.3),
        1e-6,
        "aabb балки #81",
    );
    Ok(())
}

/// Проверяет, что стена `#39` с проёмом идёт в Tier B и проём реально вырезан по `GWN`.
#[test]
fn clean_fixture_wall_with_opening_is_tier_b_and_void_cut_verified_by_gwn() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "AR_Void",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;
    let wall_entry = find_entry_by_step(&bundle.tlas, 39)?;

    assert_eq!(wall_entry.kind, GeoElementKind::Wall);
    assert_eq!(wall_entry.quality, GeometryQuality::Exact);
    let parts = bundle.tlas.parts_of(wall_entry);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Mesh { chord_error_m, .. } = parts[0].kind else {
        return Err(fail(
            "стена #39 с проёмом обязана быть Tier B (Mesh), а не Tier A",
        ));
    };
    assert_near(chord_error_m, 0.0, 1e-12, "chord_error_m стены #39");

    let (opening_gwn, opening_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall_entry,
        DVec3::new(5.0, 4.0, 1.05),
    )?;
    assert_near(opening_gwn.abs(), 0.0, 0.05, "GWN в центре проёма");
    assert_eq!(opening_class, GwnClass::Outside);

    let (solid_gwn, solid_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall_entry,
        DVec3::new(1.5, 4.0, 1.65),
    )?;
    assert_near(solid_gwn.abs(), 1.0, 0.05, "GWN в глухой части стены");
    assert_eq!(solid_class, GwnClass::Inside);

    let (lintel_gwn, lintel_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall_entry,
        DVec3::new(5.0, 4.0, 2.7),
    )?;
    assert_near(lintel_gwn.abs(), 1.0, 0.05, "GWN в перемычке над проёмом");
    assert_eq!(lintel_class, GwnClass::Inside);
    Ok(())
}

/// Проверяет прямую трубу `#110` (Tier A `Cylinder`) и отвод `#121` (Tier B + `SweptArc` Tier C).
#[test]
fn clean_fixture_straight_pipe_tier_a_and_elbow_tier_b_swept_arc_refine() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "MEP_Clean",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let straight_entry = find_entry_by_step(&bundle.tlas, 110)?;
    assert_eq!(straight_entry.kind, GeoElementKind::Pipe);
    assert_eq!(straight_entry.quality, GeometryQuality::Exact);
    let straight_parts = bundle.tlas.parts_of(straight_entry);
    assert_eq!(straight_parts.len(), 1);
    let TlasPartKind::Analytic(pipe_prim) = straight_parts[0].kind else {
        return Err(fail("прямая труба #110 обязана быть Tier A"));
    };
    let Some((half_len, pipe_radius)) = pipe_prim.as_cylinder() else {
        return Err(fail("прямая труба #110 обязана быть Cylinder"));
    };
    assert_near(half_len, 2.0, 1e-6, "половина длины прямой трубы");
    assert_near(pipe_radius, 0.05, 1e-6, "радиус прямой трубы");

    let elbow_entry = find_entry_by_step(&bundle.tlas, 121)?;
    assert_eq!(elbow_entry.kind, GeoElementKind::Pipe);
    assert_eq!(elbow_entry.quality, GeometryQuality::Approximate);
    let elbow_parts = bundle.tlas.parts_of(elbow_entry);
    assert_eq!(elbow_parts.len(), 1);
    let TlasPartKind::Mesh { chord_error_m, .. } = elbow_parts[0].kind else {
        return Err(fail("дуговой отвод #121 обязан быть Tier B (Mesh)"));
    };
    assert!(
        chord_error_m > 0.0,
        "у отвода #121 должна быть chord_error_m > 0"
    );

    let refine_src = bundle
        .tlas
        .refine_source_of_part(elbow_entry, 0)
        .ok_or_else(|| fail("у отвода #121 отсутствует AnalyticRefineSource"))?;
    let AnalyticRefineSource::SweptArc {
        directrix_radius_m,
        tube_radius_m,
        sweep_angle,
        ..
    } = refine_src.as_ref()
    else {
        return Err(fail("источник уточнения отвода #121 обязан быть SweptArc"));
    };
    assert_near(*directrix_radius_m, 0.5, 1e-6, "радиус оси отвода");
    assert_near(*tube_radius_m, 0.05, 1e-6, "радиус сечения отвода");
    assert_near(
        sweep_angle.abs(),
        FRAC_PI_2,
        1e-6,
        "угол отвода 90 градусов",
    );

    let refined = refine_analytic_source(refine_src.as_ref(), 0.0001, None)?;
    assert!(
        refined.mesh.chord_error_m() <= 0.0001,
        "ошибка хорды после Tier C обязана быть <= 0.0001, получено {}",
        refined.mesh.chord_error_m()
    );
    assert_ne!(refined.mesh.indices().len(), 0);
    Ok(())
}

/// Проверяет этажи `0.0 м` и `3.3 м`, `space_boundaries` и `door_fillings` в `clean-office-floor.ifc`.
#[test]
fn clean_fixture_storeys_boundaries_and_door_fillings() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "AR_Meta",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let storeys = bundle.tlas.storeys().storeys();
    assert_eq!(storeys.len(), 2);
    assert_near(storeys[0].elevation_m, 0.0, 1e-6, "отметка Этажа 1");
    assert_near(storeys[1].elevation_m, 3.3, 1e-6, "отметка Этажа 2");

    let partition_wall_id = find_entry_by_step(&bundle.tlas, 39)?.entity_id;
    let facade_wall_id = find_entry_by_step(&bundle.tlas, 65)?.entity_id;
    let door_id = find_entry_by_step(&bundle.tlas, 56)?.entity_id;
    let opening_id = find_entry_by_step(&bundle.tlas, 47)?.entity_id;

    let internal_count = bundle
        .output
        .space_boundaries
        .iter()
        .filter(|link| !link.is_external && link.element_id == partition_wall_id)
        .count();
    let external_count = bundle
        .output
        .space_boundaries
        .iter()
        .filter(|link| link.is_external && link.element_id == facade_wall_id)
        .count();
    assert_eq!(internal_count, 2);
    assert_eq!(external_count, 1);

    assert_eq!(bundle.output.door_fillings.len(), 1);
    let filling = bundle.output.door_fillings[0];
    assert_eq!(filling.filling_id, door_id);
    assert_eq!(filling.opening_id, opening_id);
    assert_eq!(filling.host_id, partition_wall_id);
    Ok(())
}

/// Проверяет явные `port_edges` между трубой `#110` и отводом `#121` в `PortTopology`.
#[test]
fn clean_fixture_explicit_port_topology_connects_pipes() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "MEP_Ports",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let first_pipe = find_entry_by_step(&bundle.tlas, 110)?.entity_id;
    let elbow_pipe = find_entry_by_step(&bundle.tlas, 121)?.entity_id;
    let slab_id = find_entry_by_step(&bundle.tlas, 31)?.entity_id;
    assert_eq!(bundle.output.port_edges.len(), 1);

    let mut topo = PortTopology::default();
    topo.ingest_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints,
    )?;
    assert!(topo.are_connected(first_pipe, elbow_pipe));
    assert!(topo.are_connected(elbow_pipe, first_pipe));
    assert!(!topo.are_connected(first_pipe, slab_id));
    assert_eq!(topo.neighbors(first_pipe), &[elbow_pipe]);
    assert_eq!(topo.neighbors(elbow_pipe), &[first_pipe]);
    Ok(())
}

/// Проверяет, что `MacroTopologyGraph::populate_from_boundaries` создаёт `AdjacentSpace` и `DoorPortal`.
#[test]
fn clean_fixture_macro_topology_creates_adjacent_space_and_door_portal() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "AR_Macro",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let wall_sep_id = find_entry_by_step(&bundle.tlas, 39)?.entity_id;
    let door_id = find_entry_by_step(&bundle.tlas, 56)?.entity_id;
    let office_id = find_entry_by_step(&bundle.tlas, 89)?.entity_id;
    let corridor_id = find_entry_by_step(&bundle.tlas, 97)?.entity_id;

    let mut graph = MacroTopologyGraph::new();
    graph.populate_from_boundaries(
        &bundle.tlas,
        &bundle.output.space_boundaries,
        &bundle.output.door_fillings,
    );

    assert_eq!(
        graph.adjacent_spaces(office_id),
        vec![(corridor_id, wall_sep_id)]
    );
    assert_eq!(
        graph.adjacent_spaces(corridor_id),
        vec![(office_id, wall_sep_id)]
    );

    let mut saw_adjacent = false;
    let mut saw_portal = false;
    for edge_ref in graph.inner().edge_references() {
        match *edge_ref.weight() {
            MacroEdge::AdjacentSpace { boundary_entity } => {
                assert_eq!(boundary_entity, wall_sep_id);
                saw_adjacent = true;
            }
            MacroEdge::DoorPortal {
                door_entity,
                clear_width_m,
            } => {
                assert_eq!(door_entity, door_id);
                assert_near(clear_width_m, 0.9, 1e-4, "ширина двери в свету");
                saw_portal = true;
            }
            MacroEdge::StairConnection { .. } | MacroEdge::VerticalOverlap { .. } => {}
        }
    }
    assert!(saw_adjacent, "граф обязан содержать ребро AdjacentSpace");
    assert!(saw_portal, "граф обязан содержать ребро DoorPortal");
    Ok(())
}

// ============================================================================
// Группа 2: Точность на госкоординатах `(500_000.0, 6_000_000.0, 150.0)` (3 теста)
// ============================================================================

/// Сравнивает все элементы, части и этажи двух шардов в пределах допуска `tol_m`.
fn assert_bundles_match_within(
    zero_bundle: &SingleShardBundle,
    georef_bundle: &SingleShardBundle,
    tol_m: f64,
) {
    assert_eq!(
        zero_bundle.output.diagnostics,
        georef_bundle.output.diagnostics
    );
    assert_eq!(zero_bundle.tlas.len(), georef_bundle.tlas.len());

    for (zero_entry, world_entry) in zero_bundle
        .tlas
        .entries()
        .iter()
        .zip(georef_bundle.tlas.entries())
    {
        assert_eq!(zero_entry.step_id, world_entry.step_id);
        assert_eq!(zero_entry.kind, world_entry.kind);
        assert_eq!(zero_entry.quality, world_entry.quality);
        assert_eq!(zero_entry.part_count, world_entry.part_count);
        let tag = format!("элемент STEP #{}", zero_entry.step_id);
        assert_vec3_near(
            world_entry.aabb.min(),
            zero_entry.aabb.min(),
            tol_m,
            &format!("{tag}.min"),
        );
        assert_vec3_near(
            world_entry.aabb.max(),
            zero_entry.aabb.max(),
            tol_m,
            &format!("{tag}.max"),
        );
        assert_vec3_near(
            world_entry.pose.translation,
            zero_entry.pose.translation,
            tol_m,
            &format!("{tag}.pose"),
        );

        let zero_parts = zero_bundle.tlas.parts_of(zero_entry);
        let world_parts = georef_bundle.tlas.parts_of(world_entry);
        assert_eq!(zero_parts.len(), world_parts.len());
        for (zero_part, world_part) in zero_parts.iter().zip(world_parts) {
            assert_eq!(
                matches!(zero_part.kind, TlasPartKind::Analytic(_)),
                matches!(world_part.kind, TlasPartKind::Analytic(_))
            );
            assert_vec3_near(
                world_part.world_aabb.min(),
                zero_part.world_aabb.min(),
                tol_m,
                &tag,
            );
            assert_vec3_near(
                world_part.world_aabb.max(),
                zero_part.world_aabb.max(),
                tol_m,
                &tag,
            );
        }
    }

    let zero_storeys = zero_bundle.tlas.storeys().storeys();
    let world_storeys = georef_bundle.tlas.storeys().storeys();
    assert_eq!(zero_storeys.len(), world_storeys.len());
    for (zero_storey, world_storey) in zero_storeys.iter().zip(world_storeys) {
        assert_near(
            world_storey.elevation_m,
            zero_storey.elevation_m,
            tol_m,
            "отметка этажа",
        );
    }
}

/// Сравнивает `aabb`, `pose.translation` и `storeys` на госкоординатах с эталоном при `DVec3::ZERO`.
#[test]
fn georeferenced_origin_matches_zero_origin_within_submillimeter() -> TestResult {
    let geo_origin = DVec3::new(500_000.0, 6_000_000.0, 150.0);
    let zero_ifc = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let georef_ifc = generate_clean_office_floor_ifc(geo_origin)?;

    let zero_meta = make_shard_meta(
        "AR_Zero",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let georef_meta = make_shard_meta(
        "AR_Georef",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let cfg = IngestConfig::default();
    let zero_bundle = ingest_single_bundle(zero_ifc.as_bytes(), DVec3::ZERO, &zero_meta, &cfg)?;
    let georef_bundle =
        ingest_single_bundle(georef_ifc.as_bytes(), geo_origin, &georef_meta, &cfg)?;

    assert_bundles_match_within(&zero_bundle, &georef_bundle, 1e-4);
    Ok(())
}

/// Проверяет точный сдвиг координат в `GeoreferencedWorld` при ненулевом `local_origin_offset`.
#[test]
fn georeferenced_origin_with_local_offset_shifts_coordinates_precisely() -> TestResult {
    let geo_origin = DVec3::new(500_000.0, 6_000_000.0, 150.0);
    let offset = DVec3::new(10.0, -20.0, 5.0);
    let georef_ifc = generate_clean_office_floor_ifc(geo_origin)?;
    let cfg = IngestConfig::default();

    let base_meta = make_shard_meta(
        "AR_Base",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let shifted_meta = make_shard_meta(
        "AR_Shifted",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        offset,
    );
    let base_bundle = ingest_single_bundle(georef_ifc.as_bytes(), geo_origin, &base_meta, &cfg)?;
    let shifted_bundle =
        ingest_single_bundle(georef_ifc.as_bytes(), geo_origin, &shifted_meta, &cfg)?;

    for (base_e, shift_e) in base_bundle
        .tlas
        .entries()
        .iter()
        .zip(shifted_bundle.tlas.entries())
    {
        assert_vec3_near(
            shift_e.aabb.min(),
            base_e.aabb.min() + offset,
            1e-4,
            "сдвиг min",
        );
        assert_vec3_near(
            shift_e.aabb.max(),
            base_e.aabb.max() + offset,
            1e-4,
            "сдвиг max",
        );
    }
    for (st_base, st_shift) in base_bundle
        .tlas
        .storeys()
        .storeys()
        .iter()
        .zip(shifted_bundle.tlas.storeys().storeys())
    {
        assert_near(
            st_shift.elevation_m,
            st_base.elevation_m + offset.z,
            1e-4,
            "сдвиг этажа",
        );
    }
    Ok(())
}

/// Проверяет Fail-Closed отказ `generate_clean_office_floor_ifc` на неконечном `origin`.
#[test]
fn generate_clean_office_floor_rejects_non_finite_origin() {
    let nan_res = generate_clean_office_floor_ifc(DVec3::new(f64::NAN, 0.0, 0.0));
    assert!(matches!(nan_res, Err(GeoError::InvalidGeometry(_))));
    let inf_res = generate_clean_office_floor_ifc(DVec3::new(0.0, f64::INFINITY, 0.0));
    assert!(matches!(inf_res, Err(GeoError::InvalidGeometry(_))));
}

// ============================================================================
// Группа 3: Грязная фикстура `dirty-revit-aggregates.ifc` в мм (6 тестов)
// ============================================================================

/// Проверяет побайтное совпадение `dirty-revit-aggregates.ifc` с `generate_dirty_revit_aggregates_ifc`.
#[test]
fn dirty_fixture_matches_generator_byte_for_byte() -> TestResult {
    let disk_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let generated = generate_dirty_revit_aggregates_ifc()?;
    assert!(
        !disk_bytes.contains(&b'\r'),
        "фикстура dirty-revit-aggregates.ifc обязана иметь окончания строк LF"
    );
    assert_eq!(disk_bytes, generated.as_bytes());
    Ok(())
}

/// Проверяет пересчёт миллиметров (`unit_scale = 0.001`) в метры для этажей, стены и труб.
#[test]
fn dirty_fixture_millimeters_scaled_to_meters() -> TestResult {
    let raw_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let meta = make_shard_meta(
        "AR_Dirty_MM",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let storeys = bundle.tlas.storeys().storeys();
    assert_eq!(storeys.len(), 2);
    assert_near(storeys[0].elevation_m, 0.0, 1e-6, "отметка Этажа 1 в м");
    assert_near(storeys[1].elevation_m, 3.0, 1e-6, "отметка Этажа 2 в м");

    let wall_entry = find_entry_by_step(&bundle.tlas, 73)?;
    assert_vec3_near(
        wall_entry.aabb.extents(),
        DVec3::new(4.0, 0.2, 3.0),
        1e-4,
        "габариты стены в метрах",
    );
    assert_aabb_near(
        &wall_entry.aabb,
        DVec3::new(0.0, 4.9, 0.0),
        DVec3::new(4.0, 5.1, 3.0),
        1e-4,
        "aabb стены в метрах",
    );

    let first_pipe = find_entry_by_step(&bundle.tlas, 91)?;
    assert_vec3_near(
        first_pipe.aabb.extents(),
        DVec3::new(2.0, 0.1, 0.1),
        1e-4,
        "габариты трубы в метрах",
    );
    Ok(())
}

/// Проверяет наследование частей `IFCSTAIR` и `IFCCURTAINWALL` и `PortTopology::is_aggregate_pair`.
#[test]
fn dirty_fixture_aggregates_inherit_parts_and_exclude_self_clash() -> TestResult {
    let raw_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let meta = make_shard_meta(
        "AR_Aggs",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert!(bundle.output.diagnostics.aggregates_resolved >= 2);

    let stair = find_entry_by_step(&bundle.tlas, 27)?;
    let first_flight = find_entry_by_step(&bundle.tlas, 35)?;
    let second_flight = find_entry_by_step(&bundle.tlas, 43)?;
    assert_eq!(stair.kind, GeoElementKind::Stair);
    assert_eq!(stair.quality, GeometryQuality::Exact);
    assert_eq!(stair.part_count, 2);
    assert_eq!(bundle.tlas.parts_of(stair).len(), 2);
    assert_aabb_near(
        &stair.aabb,
        DVec3::new(1.0, 1.0, 0.0),
        DVec3::new(3.4, 3.6, 1.7),
        1e-5,
        "объединённый aabb лестницы",
    );

    let curtain = find_entry_by_step(&bundle.tlas, 48)?;
    let first_mullion = find_entry_by_step(&bundle.tlas, 56)?;
    let second_mullion = find_entry_by_step(&bundle.tlas, 64)?;
    assert_eq!(curtain.kind, GeoElementKind::CurtainWall);
    assert_eq!(curtain.quality, GeometryQuality::Exact);
    assert_eq!(curtain.part_count, 2);
    assert_eq!(bundle.tlas.parts_of(curtain).len(), 2);
    assert_aabb_near(
        &curtain.aabb,
        DVec3::new(5.95, -0.075, 0.0),
        DVec3::new(7.55, 0.075, 3.0),
        1e-5,
        "объединённый aabb витража",
    );

    let mut topo = PortTopology::default();
    topo.ingest_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints,
    )?;
    assert!(topo.is_aggregate_pair(stair.entity_id, first_flight.entity_id));
    assert!(topo.is_aggregate_pair(stair.entity_id, second_flight.entity_id));
    assert!(topo.is_aggregate_pair(curtain.entity_id, first_mullion.entity_id));
    assert!(topo.is_aggregate_pair(curtain.entity_id, second_mullion.entity_id));
    assert!(!topo.is_aggregate_pair(stair.entity_id, curtain.entity_id));
    Ok(())
}

/// Проверяет через `GWN`, что проём в миллиметровой стене `#73` реально вырезан.
#[test]
fn dirty_fixture_wall_opening_cut_verified_by_gwn() -> TestResult {
    let raw_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let meta = make_shard_meta(
        "AR_Dirty_Void",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;
    let wall_entry = find_entry_by_step(&bundle.tlas, 73)?;

    let (hole_gwn, hole_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall_entry,
        DVec3::new(2.0, 5.0, 1.05),
    )?;
    assert_near(hole_gwn.abs(), 0.0, 0.05, "GWN в центре проёма мм-стены");
    assert_eq!(hole_class, GwnClass::Outside);

    let (body_gwn, body_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall_entry,
        DVec3::new(0.5, 5.0, 1.5),
    )?;
    assert_near(body_gwn.abs(), 1.0, 0.05, "GWN в глухом теле мм-стены");
    assert_eq!(body_class, GwnClass::Inside);
    Ok(())
}

/// Проверяет автоматическую геометрическую стыковку труб одной системы с зазором `5 мм`.
#[test]
fn dirty_fixture_pipes_without_explicit_ports_connect_via_geometric_fallback() -> TestResult {
    let raw_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let meta = make_shard_meta(
        "MEP_Fallback",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let first_pipe = find_entry_by_step(&bundle.tlas, 91)?.entity_id;
    let second_pipe = find_entry_by_step(&bundle.tlas, 100)?.entity_id;
    assert_eq!(bundle.output.port_edges, Vec::<(EntityId, EntityId)>::new());
    assert_eq!(bundle.output.port_endpoints.len(), 4);

    let mut topo = PortTopology::default();
    topo.ingest_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints,
    )?;
    assert!(topo.are_connected(first_pipe, second_pipe));
    assert!(topo.are_connected(second_pipe, first_pipe));
    Ok(())
}

/// Проверяет, что при допуске `2 мм` (`< 5 мм`) геометрический fallback НЕ соединяет трубы.
#[test]
fn dirty_fixture_pipes_fallback_respects_tight_tolerance() -> TestResult {
    let raw_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let meta = make_shard_meta(
        "MEP_Tight",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;

    let first_pipe = find_entry_by_step(&bundle.tlas, 91)?.entity_id;
    let second_pipe = find_entry_by_step(&bundle.tlas, 100)?.entity_id;
    let mut strict_topo = PortTopology::new(0.002)?;
    strict_topo.ingest_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints,
    )?;
    assert!(!strict_topo.are_connected(first_pipe, second_pipe));
    Ok(())
}

// ============================================================================
// Группа 4: Многошардовая федерация и атомарность `ModelFederation` (4 теста)
// ============================================================================

/// Проверяет смежность, уникальность и биекцию `EntityId <-> GlobalEntityKey` в `TlasTable`.
fn assert_federation_entity_bijection(
    federation: &ModelFederation,
    tlas: &TlasTable,
) -> TestResult {
    let mut seen_ids = HashSet::with_capacity(tlas.len());
    for (idx, entry) in tlas.entries().iter().enumerate() {
        let expected_id = EntityId(u32::try_from(idx)?);
        assert_eq!(entry.entity_id, expected_id);
        assert!(seen_ids.insert(entry.entity_id));
        let key = federation
            .to_global_key(entry.entity_id)
            .ok_or_else(|| fail("отсутствует GlobalEntityKey"))?;
        assert_eq!(federation.to_entity_id(key)?, entry.entity_id);
    }
    Ok(())
}

/// Проверяет сшивку шардов `GeoreferencedWorld` и `LocalRelative` в единый `TlasTable` и `StoreyTable`.
#[test]
fn multishard_federation_merges_georef_and_local_relative_shards() -> TestResult {
    let origin = DVec3::new(500_000.0, 6_000_000.0, 150.0);
    let arch_ifc = generate_clean_office_floor_ifc(origin)?;
    let plumb_ifc = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let plumb_offset = DVec3::new(25.0, 10.0, 0.08);

    let mut federation = ModelFederation::new("jk-multi", origin)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let cfg = IngestConfig::default();

    let arch_meta = make_shard_meta(
        "AR_Sec1",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let plumb_meta = make_shard_meta(
        "MEP_Sec1",
        FederationDiscipline::Plumbing,
        ShardCoordMode::LocalRelative,
        plumb_offset,
    );
    let arch_out = run_ingest_shared(
        arch_ifc.as_bytes(),
        &arch_meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;
    let plumb_out = run_ingest_shared(
        plumb_ifc.as_bytes(),
        &plumb_meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;

    assert_eq!(arch_out.shard_id, ShardId(0));
    assert_eq!(plumb_out.shard_id, ShardId(1));
    let arch_count = u32::try_from(arch_out.entries.len())?;
    let plumb_count = u32::try_from(plumb_out.entries.len())?;
    assert_eq!(federation.total_entities(), arch_count + plumb_count);

    let tlas = TlasTable::from_shards(vec![arch_out, plumb_out])?;
    assert_eq!(tlas.len(), usize::try_from(federation.total_entities())?);
    assert_eq!(
        tlas.storeys().storeys().len(),
        2,
        "этажи с разницей 0.08 м <= 0.15 м обязаны сшиться в 2 этажа"
    );
    assert_federation_entity_bijection(&federation, &tlas)?;

    let first_plumb_id = federation.to_entity_id(GlobalEntityKey {
        shard_id: ShardId(1),
        local_offset: 0,
    })?;
    let arch_slab = tlas
        .entry(EntityId(0))
        .ok_or_else(|| fail("отсутствует плита шарда AR_Sec1"))?;
    let plumb_slab = tlas
        .entry(first_plumb_id)
        .ok_or_else(|| fail("отсутствует плита шарда MEP_Sec1"))?;
    assert_vec3_near(
        plumb_slab.aabb.min(),
        arch_slab.aabb.min() + plumb_offset,
        1e-4,
        "сдвиг MEP min",
    );
    assert_vec3_near(
        plumb_slab.aabb.max(),
        arch_slab.aabb.max() + plumb_offset,
        1e-4,
        "сдвиг MEP max",
    );

    let spatial = SpatialIndex::build(&tlas)?;
    let arch_hits = spatial.query_aabb(&arch_slab.aabb);
    let plumb_hits = spatial.query_aabb(&plumb_slab.aabb);
    assert!(arch_hits.contains(&EntityId(0)));
    assert!(plumb_hits.contains(&first_plumb_id));
    Ok(())
}

/// Проверяет, что этажи за пределами `StoreyTable::MERGE_TOLERANCE_M` (`±0.15 м`) не сливаются.
#[test]
fn multishard_federation_keeps_distinct_storeys_outside_merge_tolerance() -> TestResult {
    let ifc_text = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let mut federation = ModelFederation::new("distinct-storeys", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let cfg = IngestConfig::default();

    let first_meta = make_shard_meta(
        "Sec_A",
        FederationDiscipline::Architecture,
        ShardCoordMode::LocalRelative,
        DVec3::ZERO,
    );
    let second_meta = make_shard_meta(
        "Sec_B",
        FederationDiscipline::Structure,
        ShardCoordMode::LocalRelative,
        DVec3::new(40.0, 0.0, 0.5),
    );
    let out_first = run_ingest_shared(
        ifc_text.as_bytes(),
        &first_meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;
    let out_second = run_ingest_shared(
        ifc_text.as_bytes(),
        &second_meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;

    let tlas = TlasTable::from_shards(vec![out_first, out_second])?;
    let storeys = tlas.storeys().storeys();
    assert_eq!(storeys.len(), 4);
    assert_near(
        StoreyTable::MERGE_TOLERANCE_M,
        0.15,
        1e-12,
        "допуск сшивки этажей",
    );
    for pair in storeys.windows(2) {
        assert!(pair[0].elevation_m < pair[1].elevation_m);
    }
    Ok(())
}

/// Проверяет отказ при повторной регистрации имени шарда без мутации `ModelFederation`.
#[test]
fn duplicate_shard_name_fails_without_mutating_federation() -> TestResult {
    let ifc_text = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let mut federation = ModelFederation::new("dup-check", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let cfg = IngestConfig::default();
    let meta = make_shard_meta(
        "AR_Sec1",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );

    let _first = run_ingest_shared(
        ifc_text.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;
    let snapshot_before = federation.clone();
    let dup_res = run_ingest_shared(
        ifc_text.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    );

    assert!(matches!(
        dup_res,
        Err(GeoError::Federation(FederationError::DuplicateShardName(ref name))) if name == "AR_Sec1"
    ));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

/// Проверяет отказ на неконечном `local_origin_offset` без мутации `ModelFederation`.
#[test]
fn non_finite_shard_offset_fails_without_mutating_federation() -> TestResult {
    let ifc_text = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let mut federation = ModelFederation::new("nan-offset", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snapshot_before = federation.clone();
    let bad_meta = make_shard_meta(
        "Bad_Offset",
        FederationDiscipline::Architecture,
        ShardCoordMode::LocalRelative,
        DVec3::new(0.0, f64::NAN, 0.0),
    );
    let res = run_ingest_shared(
        ifc_text.as_bytes(),
        &bad_meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );
    assert!(matches!(res, Err(GeoError::InvalidGeometry(_))));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

// ============================================================================
// Группа 5: `ifc_relations`, `classify_geo_kind`, `extract_minimal_step_subgraph` (10 тестов)
// ============================================================================

/// Проверяет классификацию всех 19 вариантов `GeoElementKind` без учёта регистра.
#[test]
fn classify_geo_kind_covers_all_nineteen_variants_case_insensitively() {
    let cases = [
        ("IFCWALL", GeoElementKind::Wall),
        ("IfcWallStandardCase", GeoElementKind::Wall),
        ("ifcWallElementedCase", GeoElementKind::Wall),
        ("ifcSlab", GeoElementKind::Slab),
        ("IFCSLABSTANDARDCASE", GeoElementKind::Slab),
        ("IfcColumn", GeoElementKind::Column),
        ("ifccolumnstandardcase", GeoElementKind::Column),
        ("IfcBeam", GeoElementKind::Beam),
        ("IFCBEAMSTANDARDCASE", GeoElementKind::Beam),
        ("ifcDoor", GeoElementKind::Door),
        ("IFCWINDOW", GeoElementKind::Window),
        ("IfcSpace", GeoElementKind::Space),
        ("IFCPIPESEGMENT", GeoElementKind::Pipe),
        ("IfcPipeFitting", GeoElementKind::Pipe),
        ("ifcDuctSegment", GeoElementKind::Duct),
        ("IFCDUCTFITTING", GeoElementKind::Duct),
        ("IfcCableCarrierSegment", GeoElementKind::CableTray),
        ("IFCCABLECARRIERFITTING", GeoElementKind::CableTray),
        ("ifcCableSegment", GeoElementKind::CableTray),
        ("IfcFlowTerminal", GeoElementKind::Terminal),
        ("ifcSpaceHeater", GeoElementKind::Terminal),
        ("IfcAirTerminal", GeoElementKind::Terminal),
        ("IFCSANITARYTERMINAL", GeoElementKind::Terminal),
        ("IfcDistributionControlElement", GeoElementKind::Terminal),
        ("IfcDamper", GeoElementKind::FireSeal),
        ("IFCFIRESUPPRESSIONTERMINAL", GeoElementKind::FireSeal),
        ("ifcStair", GeoElementKind::Stair),
        ("IfcStairFlight", GeoElementKind::StairFlight),
        ("IFCCURTAINWALL", GeoElementKind::CurtainWall),
        ("ifcMember", GeoElementKind::Member),
        ("IfcPlateStandardCase", GeoElementKind::Member),
        ("IfcOpeningElement", GeoElementKind::Opening),
        ("ifcOpeningStandardCase", GeoElementKind::Opening),
        ("IfcSite", GeoElementKind::Site),
        ("IfcProject", GeoElementKind::Other),
        ("IfcBuildingElementProxy", GeoElementKind::Other),
        ("КириллицаНеAscii", GeoElementKind::Other),
    ];

    let mut covered = HashSet::new();
    for (raw_name, expected) in cases {
        assert_eq!(
            classify_geo_kind(raw_name),
            expected,
            "ошибка на {raw_name}"
        );
        covered.insert(expected);
    }
    let long_name = "A".repeat(80);
    assert_eq!(classify_geo_kind(&long_name), GeoElementKind::Other);
    assert_eq!(
        covered.len(),
        19,
        "должны быть покрыты все 19 вариантов GeoElementKind"
    );
}

/// Проверяет включение продуктов и исключение `*Type`, `*Style`, `*Properties` в `is_ingestible_product`.
#[test]
fn is_ingestible_product_accepts_products_and_excludes_types_styles_properties() {
    let accepted = [
        "IFCWALL",
        "IfcWallStandardCase",
        "ifcSlab",
        "IfcPipeFitting",
        "IfcDuctSilencer",
        "IfcCableFitting",
        "IfcBuildingElementProxy",
        "IfcRailing",
        "IfcRoof",
        "IfcFooting",
        "IfcPile",
        "IfcFurnishingElement",
        "IfcDamper",
        "IfcStair",
        "IfcStairFlight",
        "IfcCurtainWall",
        "IfcOpeningElement",
        "IfcSpace",
        "IfcFlowController",
    ];
    for name in accepted {
        assert!(
            is_ingestible_product(name),
            "продукт {name} обязан приниматься"
        );
    }

    let rejected = [
        "IfcWallType",
        "IFCCOLUMNTYPE",
        "IfcPipeSegmentType",
        "IfcDoorStyle",
        "IFCWINDOWSTYLE",
        "IfcDoorLiningProperties",
        "IfcWindowPanelProperties",
        "IfcSite",
        "IfcProject",
        "IfcBuilding",
        "IfcBuildingStorey",
        "IfcDistributionPort",
        "IfcRelAggregates",
        "НеAsciiИмя",
    ];
    for name in rejected {
        assert!(
            !is_ingestible_product(name),
            "тип {name} обязан исключаться"
        );
    }
    assert!(!is_ingestible_product(&"B".repeat(72)));
}

/// Проверяет отказ на битом `STEP` без `;` без мутации `ModelFederation`.
#[test]
fn malformed_step_without_semicolon_rejected_without_mutating_federation() -> TestResult {
    let missing_mid_semi = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.))\n\
         #31=IFCWALL('0NormaCoreMal0000031',$,'Стена',$,$,#15,$,$,.NOTDEFINED.);\n",
    );
    let mut mid_decoder = EntityDecoder::new(missing_mid_semi.as_bytes());
    assert!(matches!(
        scan_ifc_relations(missing_mid_semi.as_bytes(), &mut mid_decoder),
        Err(GeoError::InvalidGeometry(_))
    ));

    let truncated_tail = "ISO-10303-21;\nDATA;\n#1=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
        #2=IFCWALL('0NormaCoreTrc0000002',$,'Обрезанная',$,$,$,$,$,.NOTDEFINED.)";
    let mut tail_decoder = EntityDecoder::new(truncated_tail.as_bytes());
    assert!(matches!(
        scan_ifc_relations(truncated_tail.as_bytes(), &mut tail_decoder),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut federation = ModelFederation::new("malformed-fed", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snapshot_before = federation.clone();
    let meta = make_shard_meta(
        "AR_Broken",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let ingest_res = run_ingest_shared(
        missing_mid_semi.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );
    assert!(matches!(ingest_res, Err(GeoError::InvalidGeometry(_))));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

/// Проверяет отказ на oversized `#id` (`#9999999999999`) без мутации `ModelFederation`.
#[test]
fn oversized_step_id_rejected_without_mutating_federation() -> TestResult {
    let oversized_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#9999999999999=IFCWALL('0NormaCoreBig0000001',$,'ГигантскийId',$,$,#15,$,$,.NOTDEFINED.);\n",
    );
    let mut decoder = EntityDecoder::new(oversized_ifc.as_bytes());
    assert!(matches!(
        scan_ifc_relations(oversized_ifc.as_bytes(), &mut decoder),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut federation = ModelFederation::new("oversized-fed", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snapshot_before = federation.clone();
    let meta = make_shard_meta(
        "AR_BigId",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let res = run_ingest_shared(
        oversized_ifc.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );
    assert!(matches!(res, Err(GeoError::InvalidGeometry(_))));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

/// Проверяет отказ при превышении `IngestConfig::max_ifc_bytes` без мутации `ModelFederation`.
#[test]
fn max_ifc_bytes_budget_exceeded_without_mutating_federation() -> TestResult {
    let ifc_text = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let mut federation = ModelFederation::new("budget-bytes", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snapshot_before = federation.clone();
    let meta = make_shard_meta(
        "AR_TooBig",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let strict_cfg = IngestConfig {
        max_ifc_bytes: ifc_text.len().saturating_sub(1),
        ..IngestConfig::default()
    };
    let res = run_ingest_shared(
        ifc_text.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &strict_cfg,
    );
    assert!(matches!(res, Err(GeoError::BudgetExceeded(_))));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

/// Проверяет отказ на циклах `IfcRelAggregates` (`#30 -> #31 -> #30` и самоцикл `#30 -> #30`).
#[test]
fn aggregate_cycle_rejected_with_invalid_geometry() -> TestResult {
    let two_cycle_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCSTAIR('0NormaCoreCyc0000030',$,'Л1',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCSTAIR('0NormaCoreCyc0000031',$,'Л2',$,$,#15,$,$,.NOTDEFINED.);\n\
         #32=IFCRELAGGREGATES('0NormaCoreCyc0000032',$,$,$,#30,(#31));\n\
         #33=IFCRELAGGREGATES('0NormaCoreCyc0000033',$,$,$,#31,(#30));\n",
    );
    let mut dec_two = EntityDecoder::new(two_cycle_ifc.as_bytes());
    assert!(matches!(
        scan_ifc_relations(two_cycle_ifc.as_bytes(), &mut dec_two),
        Err(GeoError::InvalidGeometry(_))
    ));

    let self_cycle_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCSTAIR('0NormaCoreSlf0000030',$,'Л1',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCRELAGGREGATES('0NormaCoreSlf0000031',$,$,$,#30,(#30));\n",
    );
    let mut dec_self = EntityDecoder::new(self_cycle_ifc.as_bytes());
    assert!(matches!(
        scan_ifc_relations(self_cycle_ifc.as_bytes(), &mut dec_self),
        Err(GeoError::InvalidGeometry(_))
    ));

    let mut federation = ModelFederation::new("cycle-fed", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snapshot_before = federation.clone();
    let meta = make_shard_meta(
        "AR_Cycle",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let ingest_res = run_ingest_shared(
        two_cycle_ifc.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );
    assert!(matches!(ingest_res, Err(GeoError::InvalidGeometry(_))));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

/// Проверяет границу глубины `IfcRelAggregates`: `MAX_AGGREGATE_DEPTH` проходит, `+1` отклоняется.
#[test]
fn aggregate_depth_boundary_allows_max_and_rejects_exceeding_max() -> TestResult {
    let build_chain = |edges: usize| -> TestResult<String> {
        let mut body = String::new();
        for idx in 0..=edges {
            let step = 100u32 + u32::try_from(idx)?;
            let _ = writeln!(
                body,
                "#{step}=IFCSTAIR('0NormaCoreDep{step:07}',$,'Узел-{step}',$,$,#15,$,$,.NOTDEFINED.);"
            );
        }
        for idx in 0..edges {
            let parent = 100u32 + u32::try_from(idx)?;
            let child = parent + 1;
            let rel = 1_000u32 + u32::try_from(idx)?;
            let _ = writeln!(
                body,
                "#{rel}=IFCRELAGGREGATES('0NormaCoreRel{rel:07}',$,$,$,#{parent},(#{child}));"
            );
        }
        Ok(build_minimal_ifc(DEFAULT_METRE_UNITS, &body))
    };

    let at_limit = build_chain(MAX_AGGREGATE_DEPTH)?;
    let mut dec_ok = EntityDecoder::new(at_limit.as_bytes());
    let rels_ok = scan_ifc_relations(at_limit.as_bytes(), &mut dec_ok)?;
    assert!(rels_ok.aggregate_parents_bottom_up.len() >= MAX_AGGREGATE_DEPTH);

    let over_limit = build_chain(MAX_AGGREGATE_DEPTH + 1)?;
    let mut dec_err = EntityDecoder::new(over_limit.as_bytes());
    assert!(matches!(
        scan_ifc_relations(over_limit.as_bytes(), &mut dec_err),
        Err(GeoError::BudgetExceeded(_))
    ));

    let mut federation = ModelFederation::new("depth-fed", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snapshot_before = federation.clone();
    let meta = make_shard_meta(
        "AR_Deep",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let ingest_res = run_ingest_shared(
        over_limit.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );
    assert!(matches!(ingest_res, Err(GeoError::BudgetExceeded(_))));
    assert_eq!(federation, snapshot_before);
    Ok(())
}

/// Проверяет, что `extract_minimal_step_subgraph` включает проект, единицы, контекст и `IfcLocalPlacement`.
#[test]
fn extract_minimal_step_subgraph_includes_context_and_placement_chain() -> TestResult {
    let clean_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let mut decoder = EntityDecoder::new(&clean_bytes);
    let rels = scan_ifc_relations(&clean_bytes, &mut decoder)?;

    // Извлекаем подграф только для круглой колонны #73.
    let sub_bytes = extract_minimal_step_subgraph(
        &clean_bytes,
        73,
        rels.project_id,
        &rels.entity_spans,
        65_536,
    )?;
    let sub_text = std::str::from_utf8(&sub_bytes)?;

    assert!(sub_text.starts_with("ISO-10303-21;\n"));
    assert!(sub_text.ends_with("ENDSEC;\nEND-ISO-10303-21;\n"));
    assert!(sub_text.contains("#8=IFCPROJECT("));
    assert!(sub_text.contains("#3=IFCUNITASSIGNMENT("));
    assert!(sub_text.contains("#6=IFCGEOMETRICREPRESENTATIONCONTEXT("));
    assert!(sub_text.contains("#11=IFCLOCALPLACEMENT("));
    assert!(sub_text.contains("#13=IFCLOCALPLACEMENT("));
    assert!(sub_text.contains("#15=IFCLOCALPLACEMENT("));
    assert!(sub_text.contains("#68=IFCLOCALPLACEMENT("));
    assert!(sub_text.contains("#73=IFCCOLUMN("));
    // Посторонние элементы (например, балка #81 и плита #31) не должны попадать в подграф.
    assert!(!sub_text.contains("#81=IFCBEAM("));
    assert!(!sub_text.contains("#31=IFCSLAB("));

    let mut sub_decoder = EntityDecoder::new(sub_bytes.as_ref());
    let sub_rels = scan_ifc_relations(sub_bytes.as_ref(), &mut sub_decoder)?;
    assert_eq!(sub_rels.project_id, Some(8));
    assert_eq!(sub_rels.product_ids, vec![(73, GeoElementKind::Column)]);
    Ok(())
}

/// Проверяет, что `extract_minimal_step_subgraph` игнорирует `#id` в строках, `''` и `/* ... */`.
#[test]
fn extract_minimal_step_subgraph_ignores_refs_in_strings_escaped_quotes_and_comments() -> TestResult
{
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#39=IFCWALL('0NormaCoreStr0000039',$,'Стена #999 ''цитата #998'' конец',\
         /* скрытая ссылка #888 */$,$,#15,$,$,.NOTDEFINED.);\n\
         #888=IFCCARTESIANPOINT((8.,8.,8.));\n\
         #998=IFCCARTESIANPOINT((9.,8.,8.));\n\
         #999=IFCWALL('0NormaCoreStr0000999',$,'Чужая',$,$,#15,$,$,.NOTDEFINED.);\n",
    );
    let bytes = ifc_text.as_bytes();
    let mut decoder = EntityDecoder::new(bytes);
    let rels = scan_ifc_relations(bytes, &mut decoder)?;

    let sub_bytes =
        extract_minimal_step_subgraph(bytes, 39, rels.project_id, &rels.entity_spans, 65_536)?;
    let sub_text = std::str::from_utf8(&sub_bytes)?;

    assert!(sub_text.contains("#39=IFCWALL("));
    assert!(sub_text.contains("#8=IFCPROJECT("));
    assert!(sub_text.contains("#15=IFCLOCALPLACEMENT("));
    assert!(
        !sub_text.contains("#888="),
        "ссылка внутри /* ... */ не должна подтягиваться"
    );
    assert!(
        !sub_text.contains("#998="),
        "ссылка внутри ''...'' не должна подтягиваться"
    );
    assert!(
        !sub_text.contains("#999="),
        "ссылка внутри строки '...' не должна подтягиваться"
    );
    Ok(())
}

/// Проверяет контроль бюджета `max_bytes` и отсутствующего `root_product_id` в `extract_minimal_step_subgraph`.
#[test]
fn extract_minimal_step_subgraph_enforces_max_bytes_and_missing_root() -> TestResult {
    let clean_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let mut decoder = EntityDecoder::new(&clean_bytes);
    let rels = scan_ifc_relations(&clean_bytes, &mut decoder)?;

    let too_small_hdr =
        extract_minimal_step_subgraph(&clean_bytes, 73, rels.project_id, &rels.entity_spans, 64);
    assert!(matches!(too_small_hdr, Err(GeoError::BudgetExceeded(_))));

    let full = extract_minimal_step_subgraph(
        &clean_bytes,
        73,
        rels.project_id,
        &rels.entity_spans,
        65_536,
    )?;
    let too_small_bfs = extract_minimal_step_subgraph(
        &clean_bytes,
        73,
        rels.project_id,
        &rels.entity_spans,
        full.len().saturating_sub(1),
    );
    assert!(matches!(too_small_bfs, Err(GeoError::BudgetExceeded(_))));

    let missing_root = extract_minimal_step_subgraph(
        &clean_bytes,
        999_999,
        rels.project_id,
        &rels.entity_spans,
        65_536,
    );
    assert!(matches!(missing_root, Err(GeoError::InvalidGeometry(_))));
    Ok(())
}

// ============================================================================
// Группа 6: Откаты предиката Tier A (`ifc_analytic`) и Fail-Closed (12 тестов)
// ============================================================================

/// Проверяет, что полая труба (`IfcSweptDiskSolid` с `InnerRadius = 0.03`) идёт в Tier B с `chord_error_m > 0`.
#[test]
fn hollow_swept_disk_pipe_falls_back_to_tier_b_with_positive_chord_error() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,1.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCARTESIANPOINT((3.,0.,0.));\n\
         #34=IFCPOLYLINE((#4,#33));\n\
         #35=IFCSWEPTDISKSOLID(#34,0.05,0.03,$,$);\n\
         #36=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#35));\n\
         #37=IFCPRODUCTDEFINITIONSHAPE($,$,(#36));\n\
         #38=IFCPIPESEGMENT('0NormaCoreHlw0000038',$,'Полая-Труба',$,$,#32,#37,$,.NOTDEFINED.);\n\
         #39=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreHlw0000039',$,$,$,(#38),#16);\n",
    );
    let meta = make_shard_meta(
        "MEP_Hollow",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let pipe = find_entry_by_step(&bundle.tlas, 38)?;
    assert_eq!(pipe.quality, GeometryQuality::Approximate);
    let parts = bundle.tlas.parts_of(pipe);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Mesh { chord_error_m, .. } = parts[0].kind else {
        return Err(fail("полая труба не должна попадать в Tier A"));
    };
    assert!(
        chord_error_m > 0.0,
        "полая труба обязана иметь chord_error_m > 0"
    );
    Ok(())
}

/// Проверяет, что профиль с дырой (`IfcArbitraryProfileDefWithVoids`) откатывается в Tier B.
#[test]
fn profile_with_voids_falls_back_to_tier_b_and_preserves_hole() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCARTESIANPOINT((0.,0.));\n\
         #34=IFCCARTESIANPOINT((2.,0.));\n\
         #35=IFCCARTESIANPOINT((2.,2.));\n\
         #36=IFCCARTESIANPOINT((0.,2.));\n\
         #37=IFCPOLYLINE((#33,#34,#35,#36,#33));\n\
         #38=IFCCARTESIANPOINT((0.5,0.5));\n\
         #39=IFCCARTESIANPOINT((0.5,1.5));\n\
         #40=IFCCARTESIANPOINT((1.5,1.5));\n\
         #41=IFCCARTESIANPOINT((1.5,0.5));\n\
         #42=IFCPOLYLINE((#38,#39,#40,#41,#38));\n\
         #43=IFCARBITRARYPROFILEDEFWITHVOIDS(.AREA.,$,#37,(#42));\n\
         #44=IFCEXTRUDEDAREASOLID(#43,$,#7,3.);\n\
         #45=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#44));\n\
         #46=IFCPRODUCTDEFINITIONSHAPE($,$,(#45));\n\
         #47=IFCSLAB('0NormaCoreVdp0000047',$,'Плита-С-Дырой',$,$,#32,#46,$,.NOTDEFINED.);\n\
         #48=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreVdp0000048',$,$,$,(#47),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_HoleProfile",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let slab = find_entry_by_step(&bundle.tlas, 47)?;
    let (center_gwn, center_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        slab,
        DVec3::new(1.0, 1.0, 1.5),
    )?;
    assert_near(center_gwn.abs(), 0.0, 0.05, "GWN в отверстии профиля");
    assert_eq!(center_class, GwnClass::Outside);

    let (rim_gwn, rim_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        slab,
        DVec3::new(0.25, 0.25, 1.5),
    )?;
    assert_near(rim_gwn.abs(), 1.0, 0.05, "GWN в теле профиля с дырой");
    assert_eq!(rim_class, GwnClass::Inside);
    Ok(())
}

/// Проверяет, что наклонная экструзия (`ExtrudedDirection = (0.3, 0., 0.95)`) откатывается в Tier B.
#[test]
fn slanted_extrusion_falls_back_to_tier_b() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.4);\n\
         #34=IFCDIRECTION((0.3,0.,0.95));\n\
         #35=IFCEXTRUDEDAREASOLID(#33,$,#34,3.);\n\
         #36=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#35));\n\
         #37=IFCPRODUCTDEFINITIONSHAPE($,$,(#36));\n\
         #38=IFCCOLUMN('0NormaCoreSlt0000038',$,'Наклонная-Колонна',$,$,#32,#37,$,.NOTDEFINED.);\n\
         #39=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreSlt0000039',$,$,$,(#38),#16);\n",
    );
    let meta = make_shard_meta(
        "KR_Slanted",
        FederationDiscipline::Structure,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let col = find_entry_by_step(&bundle.tlas, 38)?;
    let parts = bundle.tlas.parts_of(col);
    assert_eq!(parts.len(), 1);
    assert!(matches!(parts[0].kind, TlasPartKind::Mesh { .. }));
    assert!(
        col.aabb.extents().x > 1.5,
        "наклонная экструзия обязана расширять X-охват"
    );
    Ok(())
}

/// Проверяет, что `IfcBooleanClippingResult` не допускается в Tier A и уходит в Tier B.
#[test]
fn boolean_clipping_result_falls_back_to_tier_b() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.,0.3);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCCARTESIANPOINT((0.,0.,1.5));\n\
         #36=IFCAXIS2PLACEMENT3D(#35,#7,$);\n\
         #37=IFCPLANE(#36);\n\
         #38=IFCHALFSPACESOLID(#37,.T.);\n\
         #39=IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,#34,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','Clipping',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCWALL('0NormaCoreClp0000042',$,'Стена-Подрезка',$,$,#32,#41,$,.NOTDEFINED.);\n\
         #43=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreClp0000043',$,$,$,(#42),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_Clip",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let wall = find_entry_by_step(&bundle.tlas, 42)?;
    let parts = bundle.tlas.parts_of(wall);
    assert_eq!(parts.len(), 1);
    assert!(matches!(parts[0].kind, TlasPartKind::Mesh { .. }));
    assert_near(wall.aabb.extents().z, 1.5, 0.05, "высота подрезанной стены");
    Ok(())
}

/// Проверяет Fail-Closed отказ на нулевой и отрицательной `IFCCONVERSIONBASEDUNIT`.
#[test]
fn zero_and_negative_conversion_length_unit_fail_closed() -> TestResult {
    let body = "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
        #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
        #32=IFCLOCALPLACEMENT(#15,#31);\n\
        #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.,0.2);\n\
        #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
        #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
        #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
        #37=IFCWALL('0NormaCoreUnt0000037',$,'Стена',$,$,#32,#36,$,.NOTDEFINED.);\n";

    for (factor_literal, label) in [("0.", "CUSTOM_ZERO_UNIT"), ("-1.", "CUSTOM_NEG_UNIT")] {
        let units = format!(
            "#100=IFCDIMENSIONALEXPONENTS(1,0,0,0,0,0,0);\n\
             #101=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
             #102=IFCMEASUREWITHUNIT(IFCLENGTHMEASURE({factor_literal}),#101);\n\
             #1=IFCCONVERSIONBASEDUNIT(#100,.LENGTHUNIT.,'{label}',#102);\n\
             #2=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);\n\
             #3=IFCUNITASSIGNMENT((#1,#2));\n"
        );
        let ifc_text = build_minimal_ifc(&units, body);
        let mut federation = ModelFederation::new(label, DVec3::ZERO)?;
        let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
        let snapshot_before = federation.clone();
        let meta = make_shard_meta(
            label,
            FederationDiscipline::Architecture,
            ShardCoordMode::GeoreferencedWorld,
            DVec3::ZERO,
        );
        let res = run_ingest_shared(
            ifc_text.as_bytes(),
            &meta,
            &mut federation,
            &mut blas_store,
            &IngestConfig::default(),
        );
        assert!(
            matches!(res, Err(GeoError::InvalidGeometry(_))),
            "единица {label} ({factor_literal}) обязана отклоняться с InvalidGeometry"
        );
        assert_eq!(federation, snapshot_before);
    }
    Ok(())
}

/// Проверяет, что жёсткий `IfcMappedItem` (`Scale = 1.`) остаётся в Tier A с точной позицией.
#[test]
fn mapped_item_rigid_stays_tier_a_and_positions_accurately() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((1.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.5);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,2.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCREPRESENTATIONMAP(#5,#35);\n\
         #37=IFCCARTESIANPOINT((3.,4.,0.));\n\
         #38=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#37,1.,$);\n\
         #39=IFCMAPPEDITEM(#36,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCCOLUMN('0NormaCoreMap0000042',$,'Колонна-Mapped-Rigid',$,$,#32,#41,$,.NOTDEFINED.);\n\
         #43=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreMap0000043',$,$,$,(#42),#16);\n",
    );
    let meta = make_shard_meta(
        "KR_Mapped_Rigid",
        FederationDiscipline::Structure,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 1);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 0);

    let col = find_entry_by_step(&bundle.tlas, 42)?;
    let parts = bundle.tlas.parts_of(col);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Analytic(prim) = parts[0].kind else {
        return Err(fail("жёсткий IfcMappedItem обязан оставаться в Tier A"));
    };
    let Some(half_ext) = prim.as_cuboid() else {
        return Err(fail("жёсткий IfcMappedItem обязан быть Cuboid"));
    };
    assert_vec3_near(
        half_ext,
        DVec3::new(0.5, 0.25, 1.0),
        1e-6,
        "half_extents MappedItem",
    );
    assert_vec3_near(
        parts[0].world_pose.translation,
        DVec3::new(4.0, 6.0, 1.0),
        1e-6,
        "позиция жёсткого MappedItem",
    );
    assert_aabb_near(
        &col.aabb,
        DVec3::new(3.5, 5.75, 0.0),
        DVec3::new(4.5, 6.25, 2.0),
        1e-6,
        "world_aabb жёсткого MappedItem",
    );
    Ok(())
}

/// Проверяет, что `IfcMappedItem` с нетривиальным масштабом (`Scale = 2.0`) откатывается в Tier B.
#[test]
fn mapped_item_with_non_unit_scale_falls_back_to_tier_b() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((1.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.5);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,2.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCREPRESENTATIONMAP(#5,#35);\n\
         #37=IFCCARTESIANPOINT((3.,4.,0.));\n\
         #38=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#37,2.,$);\n\
         #39=IFCMAPPEDITEM(#36,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCCOLUMN('0NormaCoreScl0000042',$,'Колонна-Mapped-Scaled',$,$,#32,#41,$,.NOTDEFINED.);\n\
         #43=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreScl0000043',$,$,$,(#42),#16);\n",
    );
    let meta = make_shard_meta(
        "KR_Mapped_Scaled",
        FederationDiscipline::Structure,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let col = find_entry_by_step(&bundle.tlas, 42)?;
    let parts = bundle.tlas.parts_of(col);
    assert_eq!(parts.len(), 1);
    assert!(matches!(parts[0].kind, TlasPartKind::Mesh { .. }));
    assert_vec3_near(
        col.aabb.extents(),
        DVec3::new(2.0, 1.0, 4.0),
        1e-3,
        "удвоенные габариты масштабированного MappedItem",
    );
    Ok(())
}

/// Проверяет, что `IfcAdvancedBrep` даёт `chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M` и `RawBrepStep`.
#[test]
fn advanced_brep_captures_raw_step_and_complex_chord_error() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #41=IFCCARTESIANPOINT((0.,0.,1.));\n\
         #42=IFCCARTESIANPOINT((4.,0.,1.));\n\
         #43=IFCCARTESIANPOINT((4.,4.,1.));\n\
         #44=IFCCARTESIANPOINT((0.,4.,1.));\n\
         #45=IFCCARTESIANPOINT((1.,1.,1.));\n\
         #46=IFCCARTESIANPOINT((1.,3.,1.));\n\
         #47=IFCCARTESIANPOINT((3.,3.,1.));\n\
         #48=IFCCARTESIANPOINT((3.,1.,1.));\n\
         #49=IFCAXIS2PLACEMENT3D(#41,$,$);\n\
         #50=IFCPLANE(#49);\n\
         #51=IFCPOLYLOOP((#41,#42,#43,#44));\n\
         #52=IFCPOLYLOOP((#45,#46,#47,#48));\n\
         #53=IFCFACEOUTERBOUND(#51,.T.);\n\
         #54=IFCFACEBOUND(#52,.T.);\n\
         #55=IFCADVANCEDFACE((#53,#54),#50,.F.);\n\
         #61=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #62=IFCCARTESIANPOINT((4.,0.,0.));\n\
         #63=IFCCARTESIANPOINT((4.,4.,0.));\n\
         #64=IFCCARTESIANPOINT((0.,4.,0.));\n\
         #65=IFCAXIS2PLACEMENT3D(#61,$,$);\n\
         #66=IFCPLANE(#65);\n\
         #67=IFCPOLYLOOP((#61,#62,#63,#64));\n\
         #68=IFCFACEOUTERBOUND(#67,.T.);\n\
         #69=IFCADVANCEDFACE((#68),#66,.T.);\n\
         #56=IFCCLOSEDSHELL((#55,#69));\n\
         #57=IFCADVANCEDBREP(#56);\n\
         #58=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedBrep',(#57));\n\
         #59=IFCPRODUCTDEFINITIONSHAPE($,$,(#58));\n\
         #60=IFCSLAB('0NormaCoreBrp0000060',$,'Плита-AdvancedBrep',$,$,#32,#59,$,.NOTDEFINED.);\n\
         #70=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreBrp0000070',$,$,$,(#60),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_Brep",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let cfg = IngestConfig {
        capture_brep_subgraphs: true,
        ..IngestConfig::default()
    };
    let bundle = ingest_single_bundle(ifc_text.as_bytes(), DVec3::ZERO, &meta, &cfg)?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let slab = find_entry_by_step(&bundle.tlas, 60)?;
    assert_eq!(slab.quality, GeometryQuality::Approximate);
    let parts = bundle.tlas.parts_of(slab);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Mesh { chord_error_m, .. } = parts[0].kind else {
        return Err(fail("IfcAdvancedBrep обязан идти в Tier B"));
    };
    assert!(chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M);

    let refine = bundle
        .tlas
        .refine_source_of_part(slab, 0)
        .ok_or_else(|| fail("IfcAdvancedBrep обязан сохранить RawBrepStep"))?;
    let AnalyticRefineSource::RawBrepStep {
        step_id,
        minimal_ifc_bytes,
        ..
    } = refine.as_ref()
    else {
        return Err(fail("ожидался AnalyticRefineSource::RawBrepStep"));
    };
    assert_eq!(*step_id, 60);
    let sub_text = std::str::from_utf8(minimal_ifc_bytes)?;
    assert!(sub_text.contains("IFCADVANCEDBREP("));
    assert!(sub_text.contains("IFCPROJECT("));
    Ok(())
}

/// Формирует минимальный `IFC4`-файл с телом вращения `IfcRevolvedAreaSolid` (`STEP #44`).
fn build_revolved_solid_ifc() -> String {
    build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCARTESIANPOINT((2.,-1.));\n\
         #34=IFCCARTESIANPOINT((4.,-1.));\n\
         #35=IFCCARTESIANPOINT((4.,1.));\n\
         #36=IFCCARTESIANPOINT((2.,1.));\n\
         #37=IFCPOLYLINE((#33,#34,#35,#36,#33));\n\
         #38=IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,$,#37);\n\
         #39=IFCDIRECTION((0.,1.,0.));\n\
         #40=IFCAXIS1PLACEMENT(#4,#39);\n\
         #41=IFCREVOLVEDAREASOLID(#38,$,#40,6.283185307179586);\n\
         #42=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#41));\n\
         #43=IFCPRODUCTDEFINITIONSHAPE($,$,(#42));\n\
         #44=IFCCOLUMN('0NormaCoreRev0000044',$,'Тело-Вращения',$,$,#32,#43,$,.NOTDEFINED.);\n\
         #45=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreRev0000045',$,$,$,(#44),#16);\n",
    )
}

/// Проверяет, что `IfcRevolvedAreaSolid` при `capture_brep_subgraphs = true` сохраняет `RawBrepStep`.
#[test]
fn revolved_area_solid_captures_raw_step_when_enabled() -> TestResult {
    let ifc_text = build_revolved_solid_ifc();
    let meta = make_shard_meta(
        "AR_Rev_Capture",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let cfg = IngestConfig {
        capture_brep_subgraphs: true,
        ..IngestConfig::default()
    };
    let bundle = ingest_single_bundle(ifc_text.as_bytes(), DVec3::ZERO, &meta, &cfg)?;
    assert_eq!(bundle.output.diagnostics.failed_count, 0);

    let revolved = find_entry_by_step(&bundle.tlas, 44)?;
    assert_eq!(revolved.quality, GeometryQuality::Approximate);
    let TlasPartKind::Mesh { chord_error_m, .. } = bundle.tlas.parts_of(revolved)[0].kind else {
        return Err(fail("IfcRevolvedAreaSolid обязан идти в Tier B"));
    };
    assert!(chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M);

    let refine = bundle
        .tlas
        .refine_source_of_part(revolved, 0)
        .ok_or_else(|| fail("ожидался RawBrepStep при capture_brep_subgraphs = true"))?;
    let AnalyticRefineSource::RawBrepStep {
        step_id,
        minimal_ifc_bytes,
        ..
    } = refine.as_ref()
    else {
        return Err(fail("ожидался вариант RawBrepStep"));
    };
    assert_eq!(*step_id, 44);
    assert!(std::str::from_utf8(minimal_ifc_bytes.as_ref())?.contains("IFCREVOLVEDAREASOLID("));
    Ok(())
}

/// Проверяет, что при `capture_brep_subgraphs = false` `IfcRevolvedAreaSolid` не сохраняет `RawBrepStep`.
#[test]
fn revolved_area_solid_skips_raw_step_when_capture_disabled() -> TestResult {
    let ifc_text = build_revolved_solid_ifc();
    let meta = make_shard_meta(
        "AR_Rev_NoCapture",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let cfg = IngestConfig {
        capture_brep_subgraphs: false,
        ..IngestConfig::default()
    };
    let bundle = ingest_single_bundle(ifc_text.as_bytes(), DVec3::ZERO, &meta, &cfg)?;
    let revolved = find_entry_by_step(&bundle.tlas, 44)?;

    assert!(bundle.tlas.refine_source_of_part(revolved, 0).is_none());
    let TlasPartKind::Mesh { chord_error_m, .. } = bundle.tlas.parts_of(revolved)[0].kind else {
        return Err(fail("ожидалась часть Mesh"));
    };
    assert!(chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M);
    Ok(())
}

/// Проверяет наследование `GeometryQuality::Failed` снизу вверх по цепочке `IfcRelAggregates`.
#[test]
fn aggregate_propagates_failed_quality_upward_from_broken_child() -> TestResult {
    // Корневой `IFCSTAIR` (#30) -> промежуточный `IFCSTAIR` (#31) -> валидный марш (#40) и битый марш (#50) с `Depth = -1.`.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCSTAIR('0NormaCoreFag0000030',$,'Лестница-Корень',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCSTAIR('0NormaCoreFag0000031',$,'Лестница-Подблок',$,$,#15,$,$,.NOTDEFINED.);\n\
         #35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.4,1.2);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,0.2);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #40=IFCSTAIRFLIGHT('0NormaCoreFag0000040',$,'Марш-Валидный',$,$,#15,#38,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #45=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.4,1.2);\n\
         #46=IFCEXTRUDEDAREASOLID(#45,$,#7,-1.);\n\
         #47=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#46));\n\
         #48=IFCPRODUCTDEFINITIONSHAPE($,$,(#47));\n\
         #50=IFCSTAIRFLIGHT('0NormaCoreFag0000050',$,'Марш-Битый',$,$,#15,#48,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #60=IFCRELAGGREGATES('0NormaCoreFag0000060',$,$,$,#31,(#40,#50));\n\
         #61=IFCRELAGGREGATES('0NormaCoreFag0000061',$,$,$,#30,(#31));\n",
    );
    let meta = make_shard_meta(
        "AR_FailedAgg",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    let good_flight = find_entry_by_step(&bundle.tlas, 40)?;
    let broken_flight = find_entry_by_step(&bundle.tlas, 50)?;
    let sub_stair = find_entry_by_step(&bundle.tlas, 31)?;
    let root_stair = find_entry_by_step(&bundle.tlas, 30)?;

    assert_eq!(good_flight.quality, GeometryQuality::Exact);
    assert_eq!(broken_flight.quality, GeometryQuality::Failed);
    assert_eq!(broken_flight.part_count, 0);
    assert_eq!(sub_stair.quality, GeometryQuality::Failed);
    assert_eq!(root_stair.quality, GeometryQuality::Failed);
    assert!(bundle.output.diagnostics.failed_count >= 1);
    assert!(bundle.output.diagnostics.aggregates_resolved >= 2);
    Ok(())
}

/// Строит валидный `IFC4`-файл с числом этажей сверх `MAX_STOREYS` для проверки `Drop` у `CsgBudgetGuard`.
fn build_excess_storeys_ifc() -> TestResult<String> {
    let mut extra_storeys = String::new();
    for idx in 0..=MAX_STOREYS {
        let step_id = 100u32 + u32::try_from(idx)?;
        let elev_m = u32::try_from(idx)? * 3;
        let _ = writeln!(
            extra_storeys,
            "#{step_id}=IFCBUILDINGSTOREY('0NormaCoreSt{step_id:08}',$,'Э-{step_id}',$,$,#15,$,$,.ELEMENT.,{elev_m}.);"
        );
    }
    Ok(build_minimal_ifc(DEFAULT_METRE_UNITS, &extra_storeys))
}

/// Проверяет восстановление глобальных лимитов `kernel::budget::cap()` / `element_cap()` через `CsgBudgetGuard`.
#[test]
fn csg_budget_guard_restores_global_limits_on_success_and_error() -> TestResult {
    let _exclusive = TEST_INGEST_LOCK
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let _restore_guard = GlobalBudgetGuard::capture();

    let clean_ifc = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let custom_cfg = IngestConfig {
        budget_op_cap: 11_111,
        budget_element_cap: 22_222,
        ..IngestConfig::default()
    };
    let meta = make_shard_meta(
        "AR_Budget",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );

    // 1. Восстановление произвольных `Some(...)` и `None` лимитов после успешного инжеста.
    for (op_limit, elem_limit) in [(Some(777_111), Some(888_222)), (None, None)] {
        budget::set_cap(op_limit);
        budget::set_element_cap(elem_limit);
        let mut fed = ModelFederation::new("budget-ok", DVec3::ZERO)?;
        let mut store = BlasStore::in_memory(MemoryBudget::default_workstation());
        let _out = ingest_ifc_shard(
            clean_ifc.as_bytes(),
            &meta,
            &mut fed,
            &mut store,
            &custom_cfg,
        )?;
        assert_eq!(budget::cap(), op_limit);
        assert_eq!(budget::element_cap(), elem_limit);
    }

    // 2. Восстановление лимитов при ошибке ПОСЛЕ входа в `CsgBudgetGuard` (`> MAX_STOREYS` этажей).
    let too_many_storeys_ifc = build_excess_storeys_ifc()?;
    budget::set_cap(Some(333_444));
    budget::set_element_cap(Some(555_666));
    let mut err_fed = ModelFederation::new("budget-err", DVec3::ZERO)?;
    let mut err_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let err_res = ingest_ifc_shard(
        too_many_storeys_ifc.as_bytes(),
        &meta,
        &mut err_fed,
        &mut err_store,
        &custom_cfg,
    );
    assert!(matches!(err_res, Err(GeoError::BudgetExceeded(_))));
    assert_eq!(err_fed.total_entities(), 0);
    assert_eq!(budget::cap(), Some(333_444));
    assert_eq!(budget::element_cap(), Some(555_666));
    Ok(())
}

// ============================================================================
// Группа 7: Генератор мега-BIM `generate_mega_bim_federation` (3 теста)
// ============================================================================

/// Проверяет мега-BIM малого масштаба (`2 × 5 × 20 = 200`): `TlasEntry`, 12 `BLAS`, `SpatialIndex` и стояки.
#[test]
fn mega_bim_small_scale_200_elements_counts_dedup_and_risers() -> TestResult {
    let (sections, storeys, per_cell) = (2u32, 5u32, 20u32);
    let (tlas, blas_store, topology) = generate_mega_bim_federation(
        sections,
        storeys,
        per_cell,
        MemoryBudget::default_workstation(),
    )?;

    assert_eq!(tlas.len(), 200);
    assert_eq!(tlas.storeys().storeys().len(), 5);
    assert_eq!(
        blas_store.len(),
        12,
        "в мега-BIM обязано быть ровно 12 шаблонов BLAS"
    );

    let spatial = SpatialIndex::build(&tlas)?;
    assert!(spatial.segment_count() >= 200);

    for sec in 0..sections {
        for riser in 0..4u32 {
            for st in 0..(storeys - 1) {
                let lower = mega_bim_entity_id(sec, st, riser, storeys, per_cell);
                let upper = mega_bim_entity_id(sec, st + 1, riser, storeys, per_cell);
                assert!(
                    topology.are_connected(lower, upper),
                    "стояк {riser} секции {sec} обязан соединять этажи {st} и {}",
                    st + 1
                );
            }
        }
    }

    let alpha_bottom = mega_bim_entity_id(0, 0, 0, storeys, per_cell);
    let beta_bottom = mega_bim_entity_id(0, 0, 1, storeys, per_cell);
    let other_section_bottom = mega_bim_entity_id(1, 0, 0, storeys, per_cell);
    let alpha_top = mega_bim_entity_id(0, storeys - 1, 0, storeys, per_cell);
    assert!(!topology.are_connected(alpha_bottom, beta_bottom));
    assert!(!topology.are_connected(alpha_bottom, other_section_bottom));

    let mut top_target = RoaringBitmap::new();
    top_target.insert(alpha_top.0);
    assert!(topology.is_connected_to_any(alpha_bottom, &top_target, 4));
    assert!(!topology.is_connected_to_any(alpha_bottom, &top_target, 3));
    Ok(())
}

/// Проверяет мега-BIM среднего масштаба (`4 × 10 × 50 = 2_000`): 12 `BLAS`, `SpatialIndex`, тайлы и стояки.
#[test]
fn mega_bim_medium_scale_2000_elements_counts_dedup_and_spatial_query() -> TestResult {
    let (sections, storeys, per_cell) = (4u32, 10u32, 50u32);
    let (tlas, blas_store, topology) = generate_mega_bim_federation(
        sections,
        storeys,
        per_cell,
        MemoryBudget::default_workstation(),
    )?;

    assert_eq!(tlas.len(), 2_000);
    assert_eq!(tlas.storeys().storeys().len(), 10);
    assert_eq!(blas_store.len(), 12);

    let spatial = SpatialIndex::build(&tlas)?;
    assert!(spatial.segment_count() >= 2_000);

    let tile_hits = spatial.query_tile_with_halo(
        TileCoord {
            storey: StoreyId(0),
            tx: 0,
            ty: 0,
        },
        30.0,
        0.5,
        tlas.storeys(),
    )?;
    assert_ne!(tile_hits, Vec::<EntityId>::new());
    for eid in &tile_hits {
        assert!(tlas.entry(*eid).is_some());
    }

    for sec in 0..sections {
        for riser in 0..4u32 {
            let bot = mega_bim_entity_id(sec, 0, riser, storeys, per_cell);
            let next = mega_bim_entity_id(sec, 1, riser, storeys, per_cell);
            assert!(topology.are_connected(bot, next));
        }
    }
    Ok(())
}

/// Проверяет отказ `generate_mega_bim_federation` на нулевых параметрах и переполнении `u32`.
#[test]
fn mega_bim_rejects_zero_dimensions_and_overflow() {
    let budget = MemoryBudget::default_workstation();
    assert!(matches!(
        generate_mega_bim_federation(0, 5, 20, budget),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        generate_mega_bim_federation(2, 0, 20, budget),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        generate_mega_bim_federation(2, 5, 0, budget),
        Err(GeoError::InvalidGeometry(_))
    ));
    assert!(matches!(
        generate_mega_bim_federation(u32::MAX, 2, 2, budget),
        Err(GeoError::BudgetExceeded(_))
    ));
}
