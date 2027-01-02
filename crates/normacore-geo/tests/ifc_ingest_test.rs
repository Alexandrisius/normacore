//! Комплексные интеграционные тесты пошардового `IFC`-инжеста, аналитического извлечения
//! Tier A (`ifc_analytic`), реляционного сканера (`ifc_relations`), генераторов фикстур
//! (`synthetic`), `ModelFederation`, `TlasTable`, `PortTopology` и `MacroTopologyGraph`.

use std::collections::HashSet;
use std::f64::consts::FRAC_PI_2;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use glam::DVec3;
use ifc_lite_core::step_encoding::step_string_literal_end;
use ifc_lite_core::{EntityDecoder, EntityIndex, EntityScanner};
use ifc_lite_geometry::{GeometryRouter, RouterConfig, kernel::budget};
use normacore_core::{
    EntityId, FederationDiscipline, FederationError, GeometryQuality, GlobalEntityKey,
    IfcSchemaVersion, ModelFederation, ShardId,
};
use normacore_geo::{
    Aabb3, AnalyticExtractContext, AnalyticExtractResult, AnalyticRefineSource, BlasStore,
    COMPLEX_CURVE_CHORD_ERROR_M, ClashMatrix, ClashRule, GeoElementKind, GeoError, GwnClass,
    IngestConfig, MAX_AGGREGATE_DEPTH, MAX_REPS_PER_PRODUCT, MAX_STOREYS, MacroEdge,
    MacroTopologyGraph, MemoryBudget, PortTopology, SelectionSet, ShardCoordMode,
    ShardIngestOutput, ShardMeta, SpatialIndex, StoreyId, StoreyTable, SystemId, TileCoord,
    TlasEntry, TlasPartKind, TlasTable, circle_chord_error, classify_geo_kind, classify_gwn,
    extract_minimal_step_subgraph, generate_clean_office_floor_ifc,
    generate_dirty_revit_aggregates_ifc, generate_mega_bim_federation, ingest_ifc_shard,
    is_ingestible_product, refine_analytic_source, scan_ifc_relations, try_extract_tier_a_and_meta,
    winding_number_eval, winding_number_point,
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

/// Проверяет, что файл состоит строго из 7-bit ASCII и не содержит висячих `#id`-ссылок в `DATA;`.
fn assert_ascii_and_no_dangling_step_refs(content: &[u8], label: &str) -> TestResult {
    assert!(
        content.iter().all(|&b| b < 0x80),
        "{label}: файл обязан содержать строго 7-bit ASCII без байтов >= 0x80"
    );

    let mut defined_ids: HashSet<u32> = HashSet::new();
    let mut scanner = EntityScanner::new(content);
    while let Some((id, _, _, _)) = scanner.next_entity() {
        assert!(
            defined_ids.insert(id),
            "{label}: обнаружен дублирующийся STEP #{id}"
        );
    }
    assert!(
        !defined_ids.is_empty(),
        "{label}: секция DATA; не содержит ни одной STEP-сущности"
    );

    let text = std::str::from_utf8(content)?;
    let data_pos = text
        .find("DATA;")
        .ok_or_else(|| fail(format!("{label}: отсутствует секция DATA;")))?;
    let after_data = &content[data_pos + "DATA;".len()..];
    let endsec_rel = std::str::from_utf8(after_data)?
        .find("ENDSEC;")
        .ok_or_else(|| fail(format!("{label}: отсутствует ENDSEC; после DATA;")))?;
    let data_section = &after_data[..endsec_rel];

    let mut pos = 0usize;
    let len = data_section.len();
    while pos < len {
        match data_section[pos] {
            b'\'' => {
                pos = step_string_literal_end(data_section, pos).unwrap_or(len);
            }
            b'/' if data_section.get(pos + 1) == Some(&b'*') => {
                pos += 2;
                while pos + 1 < len && !(data_section[pos] == b'*' && data_section[pos + 1] == b'/')
                {
                    pos += 1;
                }
                pos = (pos + 2).min(len);
            }
            b'#' => {
                let start = pos + 1;
                pos = start;
                while pos < len && data_section[pos].is_ascii_digit() {
                    pos += 1;
                }
                let digits = std::str::from_utf8(&data_section[start..pos])?;
                let ref_id = digits.parse::<u32>().map_err(|err| {
                    fail(format!("{label}: некорректная ссылка #{digits}: {err}"))
                })?;
                assert!(
                    defined_ids.contains(&ref_id),
                    "{label}: обнаружена висячая ссылка #{ref_id} без определения #{ref_id}="
                );
            }
            _ => pos += 1,
        }
    }
    Ok(())
}

/// Собирает валидный минимальный `IFC`-файл с заданной строкой схемы `FILE_SCHEMA`, скелетом `#1..#23` и телом `body_lines`.
fn build_minimal_ifc_with_schema(
    schema_literal: &str,
    unit_section: &str,
    body_lines: &str,
) -> String {
    format!(
        "ISO-10303-21;\n\
         HEADER;\n\
         FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');\n\
         FILE_NAME('synthetic-case.ifc','2026-01-01T00:00:00',('NormaCore'),('NormaCore'),\
         'normacore-geo::tests','NormaCore','');\n\
         FILE_SCHEMA(('{schema_literal}'));\n\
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

/// Собирает валидный минимальный `IFC4`-файл со скелетом `#1..#23` и пользовательским телом `body`.
fn build_minimal_ifc(unit_section: &str, body_lines: &str) -> String {
    build_minimal_ifc_with_schema("IFC4", unit_section, body_lines)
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

/// Проверяет побайтное совпадение файла `clean-office-floor.ifc` с `generate_clean_office_floor_ifc`,
/// строго 7-bit ASCII, декодирование имени этажа `"Этаж 1"` и отсутствие висячих `#id`-ссылок.
#[test]
fn clean_fixture_matches_generator_byte_for_byte() -> TestResult {
    let disk_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let generated = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    assert!(
        !disk_bytes.contains(&b'\r'),
        "фикстура clean-office-floor.ifc обязана иметь окончания строк LF"
    );
    assert_eq!(disk_bytes, generated.as_bytes());
    assert_ascii_and_no_dangling_step_refs(&disk_bytes, "clean-office-floor.ifc")?;

    let mut decoder = EntityDecoder::new(&disk_bytes);
    let storey = decoder
        .decode_by_id(16)
        .map_err(|err| fail(format!("ошибка декодирования этажа #16: {err}")))?;
    assert_eq!(
        storey.get_string(2),
        Some("Этаж 1"),
        "декодированное имя этажа #16 обязано равняться \"Этаж 1\""
    );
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

/// Проверяет, что круглая колонна `#73` идёт строго в Tier A `Cylinder` с высотой `2.9 м`
/// и стыкуется с балкой `#81` строго на `z = 2.9` без объёмного пересечения.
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
    let beam_entry = find_entry_by_step(&bundle.tlas, 81)?;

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
    assert_near(half_height, 1.45, 1e-6, "half_height колонны");
    assert_near(radius, 0.25, 1e-6, "radius колонны");
    assert_aabb_near(
        &parts[0].world_aabb,
        DVec3::new(1.75, 1.75, 0.0),
        DVec3::new(2.25, 2.25, 2.9),
        1e-6,
        "world_aabb колонны",
    );
    assert_near(
        col_entry.aabb.max().z,
        2.9,
        1e-6,
        "верхняя отметка колонны #73",
    );
    assert!(
        beam_entry.aabb.min().z >= 2.9 - 1e-6,
        "нижняя грань балки #81 обязана быть не ниже z = 2.9, получено {}",
        beam_entry.aabb.min().z
    );
    assert!(
        beam_entry.aabb.min().z >= col_entry.aabb.max().z - 1e-6,
        "колонна #73 (max.z={}) и балка #81 (min.z={}) не должны пересекаться по объёму",
        col_entry.aabb.max().z,
        beam_entry.aabb.min().z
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
    let refined_aabb = refined.mesh.world_aabb(&refined.world_pose)?;
    assert_aabb_near(
        &refined_aabb,
        elbow_entry.aabb.min(),
        elbow_entry.aabb.max(),
        0.02,
        "согласованность AABB отвода #121 после уточнения Tier C",
    );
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

/// Проверяет побайтное совпадение `dirty-revit-aggregates.ifc` с `generate_dirty_revit_aggregates_ifc`,
/// строго 7-bit ASCII и отсутствие висячих `#id`-ссылок в секции `DATA;`.
#[test]
fn dirty_fixture_matches_generator_byte_for_byte() -> TestResult {
    let disk_bytes = fs::read(fixture_path("dirty-revit-aggregates.ifc"))?;
    let generated = generate_dirty_revit_aggregates_ifc()?;
    assert!(
        !disk_bytes.contains(&b'\r'),
        "фикстура dirty-revit-aggregates.ifc обязана иметь окончания строк LF"
    );
    assert_eq!(disk_bytes, generated.as_bytes());
    assert_ascii_and_no_dangling_step_refs(&disk_bytes, "dirty-revit-aggregates.ifc")?;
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

/// Проверяет сшивку шардов `GeoreferencedWorld` и `LocalRelative` в единый `TlasTable` и `StoreyTable`,
/// включая точный однократный сдвиг `plumb_offset` для стены с проёмом `Стена-1` и двери `Дверь-Д1`.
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

    // Поиск записи `TlasEntry` по паре `(ShardId, STEP #id)` в многошардовом `TlasTable`.
    let find_in_shard = |shard: ShardId, step_id: u32| -> TestResult<&TlasEntry> {
        tlas.entries()
            .iter()
            .find(|entry| {
                entry.step_id == step_id
                    && federation
                        .to_global_key(entry.entity_id)
                        .is_some_and(|key| key.shard_id == shard)
            })
            .ok_or_else(|| {
                fail(format!(
                    "не найдена запись STEP #{step_id} в шарде {shard:?}"
                ))
            })
    };

    // Явная проверка сдвига ровно на один `plumb_offset` (без удвоения) для `Стена-1` (с проёмом) и `Дверь-Д1`.
    let arch_wall = find_in_shard(ShardId(0), 39)?;
    let arch_door = find_in_shard(ShardId(0), 56)?;
    let plumb_wall = find_in_shard(ShardId(1), 39)?;
    let plumb_door = find_in_shard(ShardId(1), 56)?;
    assert_aabb_near(
        &plumb_wall.aabb,
        arch_wall.aabb.min() + plumb_offset,
        arch_wall.aabb.max() + plumb_offset,
        1e-4,
        "Стена-1 с проёмом в LocalRelative (ровно один plumb_offset)",
    );
    assert_aabb_near(
        &plumb_wall.aabb,
        DVec3::new(25.0, 13.9, 0.08),
        DVec3::new(35.0, 14.1, 3.38),
        1e-4,
        "абсолютные границы Стена-1 в LocalRelative",
    );
    assert_aabb_near(
        &plumb_door.aabb,
        arch_door.aabb.min() + plumb_offset,
        arch_door.aabb.max() + plumb_offset,
        1e-4,
        "Дверь-Д1 в LocalRelative (ровно один plumb_offset)",
    );
    assert_aabb_near(
        &plumb_door.aabb,
        DVec3::new(29.55, 13.97, 0.08),
        DVec3::new(30.45, 14.03, 2.18),
        1e-4,
        "абсолютные границы Дверь-Д1 в LocalRelative",
    );

    let eps = 1e-4;
    assert!(
        plumb_door.aabb.min().x > plumb_wall.aabb.min().x + eps
            && plumb_door.aabb.max().x < plumb_wall.aabb.max().x - eps
            && plumb_door.aabb.min().y > plumb_wall.aabb.min().y + eps
            && plumb_door.aabb.max().y < plumb_wall.aabb.max().y - eps
            && plumb_door.aabb.min().z >= plumb_wall.aabb.min().z - eps
            && plumb_door.aabb.max().z <= plumb_wall.aabb.max().z - eps,
        "Дверь-Д1 ({:?}) обязана лежать строго внутри габарита Стена-1 ({:?})",
        plumb_door.aabb,
        plumb_wall.aabb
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
    assert!(matches!(
        scan_ifc_relations(missing_mid_semi.as_bytes()),
        Err(GeoError::InvalidGeometry(_))
    ));

    let truncated_tail = "ISO-10303-21;\nDATA;\n#1=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
        #2=IFCWALL('0NormaCoreTrc0000002',$,'Обрезанная',$,$,$,$,$,.NOTDEFINED.)";
    assert!(matches!(
        scan_ifc_relations(truncated_tail.as_bytes()),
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
    assert!(matches!(
        scan_ifc_relations(oversized_ifc.as_bytes()),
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
    assert!(matches!(
        scan_ifc_relations(two_cycle_ifc.as_bytes()),
        Err(GeoError::InvalidGeometry(_))
    ));

    let self_cycle_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCSTAIR('0NormaCoreSlf0000030',$,'Л1',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCRELAGGREGATES('0NormaCoreSlf0000031',$,$,$,#30,(#30));\n",
    );
    assert!(matches!(
        scan_ifc_relations(self_cycle_ifc.as_bytes()),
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
    let rels_ok = scan_ifc_relations(at_limit.as_bytes())?;
    assert!(rels_ok.aggregate_parents_bottom_up.len() >= MAX_AGGREGATE_DEPTH);

    let over_limit = build_chain(MAX_AGGREGATE_DEPTH + 1)?;
    assert!(matches!(
        scan_ifc_relations(over_limit.as_bytes()),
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
    let rels = scan_ifc_relations(&clean_bytes)?;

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

    let sub_rels = scan_ifc_relations(sub_bytes.as_ref())?;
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
    let rels = scan_ifc_relations(bytes)?;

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
    let rels = scan_ifc_relations(&clean_bytes)?;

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
    assert_eq!(sub_stair.part_count, 0);
    assert_eq!(bundle.tlas.parts_of(sub_stair), []);
    assert_eq!(root_stair.quality, GeometryQuality::Failed);
    assert_eq!(root_stair.part_count, 0);
    assert_eq!(bundle.tlas.parts_of(root_stair), []);
    assert!(
        sub_stair.aabb.extents().min_element() > 0.0,
        "aabb промежуточного агрегата sub_stair обязан оставаться невырожденным: {:?}",
        sub_stair.aabb
    );
    assert_aabb_near(
        &sub_stair.aabb,
        good_flight.aabb.min(),
        good_flight.aabb.max(),
        1e-6,
        "охватывающий aabb промежуточного агрегата sub_stair",
    );
    assert!(
        root_stair.aabb.extents().min_element() > 0.0,
        "aabb корневого агрегата root_stair обязан оставаться невырожденным: {:?}",
        root_stair.aabb
    );
    assert_aabb_near(
        &root_stair.aabb,
        good_flight.aabb.min(),
        good_flight.aabb.max(),
        1e-6,
        "охватывающий aabb корневого агрегата root_stair",
    );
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

// ============================================================================
// Группа 8: Регрессионные тесты по замечаниям Волны 1 (8 тестов)
// ============================================================================

/// Запускает `try_extract_tier_a_and_meta` напрямую на продукте `step_id` из `IFC`-байтов.
fn run_analytic_extract_for_step(
    ifc_bytes: &[u8],
    step_id: u32,
    has_voids: bool,
    capture_brep: bool,
    max_brep_bytes_remaining: usize,
) -> TestResult<AnalyticExtractResult> {
    let mut decoder = EntityDecoder::new(ifc_bytes);
    let relations = scan_ifc_relations(ifc_bytes)?;
    let router = GeometryRouter::from_config(RouterConfig {
        unit_scale: 1.0,
        rtc_offset: (0.0, 0.0, 0.0),
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    let &(start, end) = relations
        .entity_spans
        .get(&step_id)
        .ok_or_else(|| fail(format!("отсутствует STEP #{step_id} в entity_spans")))?;
    let product = decoder
        .decode_at_uncached(start, end)
        .map_err(|err| fail(format!("ошибка декодирования продукта #{step_id}: {err}")))?;
    let ctx = AnalyticExtractContext {
        has_voids,
        rtc: DVec3::ZERO,
        chord_segments: 36,
        capture_brep,
        max_brep_bytes_remaining,
        content: ifc_bytes,
        project_id: relations.project_id,
        spans: &relations.entity_spans,
    };
    Ok(try_extract_tier_a_and_meta(
        &product,
        &mut decoder,
        &router,
        &ctx,
    )?)
}

/// Дописывает в буфер `out` плиту `IfcSlab` с `IfcAdvancedBrep` на базе `#base..#(base+31)`.
///
/// Возвращает пару `(slab_step_id, placement_step_id)`.
fn append_advanced_brep_slab(out: &mut String, base: u32, x_shift: f64) -> (u32, u32) {
    let p_loc = base;
    let ax_loc = base + 1;
    let pl_id = base + 2;
    let p_top0 = base + 3;
    let p_top1 = base + 4;
    let p_top2 = base + 5;
    let p_top3 = base + 6;
    let p_in0 = base + 7;
    let p_in1 = base + 8;
    let p_in2 = base + 9;
    let p_in3 = base + 10;
    let ax_top = base + 11;
    let pln_top = base + 12;
    let lp_out = base + 13;
    let lp_in = base + 14;
    let fb_out = base + 15;
    let fb_in = base + 16;
    let face_top = base + 17;
    let p_bot0 = base + 18;
    let p_bot1 = base + 19;
    let p_bot2 = base + 20;
    let p_bot3 = base + 21;
    let ax_bot = base + 22;
    let pln_bot = base + 23;
    let lp_bot = base + 24;
    let fb_bot = base + 25;
    let face_bot = base + 26;
    let shell_id = base + 27;
    let brep_id = base + 28;
    let rep_id = base + 29;
    let shape_id = base + 30;
    let slab_id = base + 31;

    let _ = write!(
        out,
        "#{p_loc}=IFCCARTESIANPOINT(({x_shift:.1},0.,0.));\n\
         #{ax_loc}=IFCAXIS2PLACEMENT3D(#{p_loc},$,$);\n\
         #{pl_id}=IFCLOCALPLACEMENT(#15,#{ax_loc});\n\
         #{p_top0}=IFCCARTESIANPOINT((0.,0.,1.));\n\
         #{p_top1}=IFCCARTESIANPOINT((4.,0.,1.));\n\
         #{p_top2}=IFCCARTESIANPOINT((4.,4.,1.));\n\
         #{p_top3}=IFCCARTESIANPOINT((0.,4.,1.));\n\
         #{p_in0}=IFCCARTESIANPOINT((1.,1.,1.));\n\
         #{p_in1}=IFCCARTESIANPOINT((1.,3.,1.));\n\
         #{p_in2}=IFCCARTESIANPOINT((3.,3.,1.));\n\
         #{p_in3}=IFCCARTESIANPOINT((3.,1.,1.));\n\
         #{ax_top}=IFCAXIS2PLACEMENT3D(#{p_top0},$,$);\n\
         #{pln_top}=IFCPLANE(#{ax_top});\n\
         #{lp_out}=IFCPOLYLOOP((#{p_top0},#{p_top1},#{p_top2},#{p_top3}));\n\
         #{lp_in}=IFCPOLYLOOP((#{p_in0},#{p_in1},#{p_in2},#{p_in3}));\n\
         #{fb_out}=IFCFACEOUTERBOUND(#{lp_out},.T.);\n\
         #{fb_in}=IFCFACEBOUND(#{lp_in},.T.);\n\
         #{face_top}=IFCADVANCEDFACE((#{fb_out},#{fb_in}),#{pln_top},.F.);\n\
         #{p_bot0}=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #{p_bot1}=IFCCARTESIANPOINT((4.,0.,0.));\n\
         #{p_bot2}=IFCCARTESIANPOINT((4.,4.,0.));\n\
         #{p_bot3}=IFCCARTESIANPOINT((0.,4.,0.));\n\
         #{ax_bot}=IFCAXIS2PLACEMENT3D(#{p_bot0},$,$);\n\
         #{pln_bot}=IFCPLANE(#{ax_bot});\n\
         #{lp_bot}=IFCPOLYLOOP((#{p_bot0},#{p_bot1},#{p_bot2},#{p_bot3}));\n\
         #{fb_bot}=IFCFACEOUTERBOUND(#{lp_bot},.T.);\n\
         #{face_bot}=IFCADVANCEDFACE((#{fb_bot}),#{pln_bot},.T.);\n\
         #{shell_id}=IFCCLOSEDSHELL((#{face_top},#{face_bot}));\n\
         #{brep_id}=IFCADVANCEDBREP(#{shell_id});\n\
         #{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedBrep',(#{brep_id}));\n\
         #{shape_id}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep_id}));\n\
         #{slab_id}=IFCSLAB('0NormaCoreBrp{slab_id:07}',$,'Плита-Brep-{base}',$,$,#{pl_id},#{shape_id},$,.NOTDEFINED.);\n"
    );
    (slab_id, pl_id)
}

/// Проверяет многоэтажность (`Elevation = 6.0` без `ObjectPlacement`), наследование этажа и `IfcSystem`
/// через `IfcSpace`, `IfcRelAggregates`, `IfcRelVoidsElement` и Z-fallback `storey_for_z_slice`.
#[test]
fn multistorey_inheritance_space_aggregates_opening_and_z_fallback() -> TestResult {
    // Все явно привязанные к Этажу 2 (`Elevation = 6.0`, `ObjectPlacement = $`) элементы
    // размещены геометрически на `z = 1.0` (в зоне Этажа 1), чтобы доказать наследование
    // по связям, а непривязанная колонна `#87` на `z = 6.2` попадает на Этаж 2 строго по Z-fallback.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCoreMst0000025',$,'Этаж 2',$,$,$,$,$,.ELEMENT.,6.);\n\
         #26=IFCRELAGGREGATES('0NormaCoreMst0000026',$,$,$,#14,(#25));\n\
         #30=IFCCARTESIANPOINT((5.,5.,1.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,4.);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,2.5);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCSPACE('0NormaCoreMst0000037',$,'Помещение-2Э',$,$,#32,#36,$,.ELEMENT.,.INTERNAL.,0.);\n\
         #38=IFCRELAGGREGATES('0NormaCoreMst0000038',$,$,$,#25,(#37));\n\
         #40=IFCSTAIR('0NormaCoreMst0000040',$,'Лестница-2Э',$,$,#32,$,$,.NOTDEFINED.);\n\
         #41=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.4,1.2);\n\
         #42=IFCEXTRUDEDAREASOLID(#41,$,#7,0.2);\n\
         #43=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#42));\n\
         #44=IFCPRODUCTDEFINITIONSHAPE($,$,(#43));\n\
         #45=IFCSTAIRFLIGHT('0NormaCoreMst0000045',$,'Марш-2Э',$,$,#32,#44,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #46=IFCRELAGGREGATES('0NormaCoreMst0000046',$,$,$,#40,(#45));\n\
         #50=IFCCARTESIANPOINT((4.,4.,1.));\n\
         #51=IFCAXIS2PLACEMENT3D(#50,$,$);\n\
         #52=IFCLOCALPLACEMENT(#15,#51);\n\
         #53=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.5,0.5);\n\
         #54=IFCEXTRUDEDAREASOLID(#53,$,#7,0.5);\n\
         #55=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#54));\n\
         #56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));\n\
         #57=IFCFLOWTERMINAL('0NormaCoreMst0000057',$,'Терминал-2Э',$,$,#52,#56,$);\n\
         #58=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreMst0000058',$,$,$,(#57),#37);\n\
         #60=IFCCARTESIANPOINT((2.,0.,1.));\n\
         #61=IFCAXIS2PLACEMENT3D(#60,$,$);\n\
         #62=IFCLOCALPLACEMENT(#15,#61);\n\
         #63=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #64=IFCEXTRUDEDAREASOLID(#63,$,#7,2.5);\n\
         #65=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#64));\n\
         #66=IFCPRODUCTDEFINITIONSHAPE($,$,(#65));\n\
         #67=IFCWALL('0NormaCoreMst0000067',$,'Стена-2Э',$,$,#62,#66,$,.NOTDEFINED.);\n\
         #68=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #69=IFCAXIS2PLACEMENT3D(#68,$,$);\n\
         #70=IFCLOCALPLACEMENT(#62,#69);\n\
         #71=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.9,0.4);\n\
         #72=IFCEXTRUDEDAREASOLID(#71,$,#7,2.0);\n\
         #73=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#72));\n\
         #74=IFCPRODUCTDEFINITIONSHAPE($,$,(#73));\n\
         #75=IFCOPENINGELEMENT('0NormaCoreMst0000075',$,'Проём-2Э',$,$,#70,#74,$,.NOTDEFINED.);\n\
         #76=IFCRELVOIDSELEMENT('0NormaCoreMst0000076',$,$,$,#67,#75);\n\
         #80=IFCCARTESIANPOINT((8.,8.,6.2));\n\
         #81=IFCAXIS2PLACEMENT3D(#80,$,$);\n\
         #82=IFCLOCALPLACEMENT(#15,#81);\n\
         #83=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.2);\n\
         #84=IFCEXTRUDEDAREASOLID(#83,$,#7,2.8);\n\
         #85=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#84));\n\
         #86=IFCPRODUCTDEFINITIONSHAPE($,$,(#85));\n\
         #87=IFCCOLUMN('0NormaCoreMst0000087',$,'Колонна-Z-Fallback',$,$,#82,#86,$,.NOTDEFINED.);\n\
         #90=IFCSYSTEM('0NormaCoreMst0000090',$,'Система-Лестница',$,$);\n\
         #91=IFCRELASSIGNSTOGROUP('0NormaCoreMst0000091',$,$,$,(#40),$,#90);\n\
         #92=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreMst0000092',$,$,$,(#40,#67),#25);\n",
    );

    let meta = make_shard_meta(
        "AR_MultiStorey",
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

    let storeys = bundle.tlas.storeys().storeys();
    assert_eq!(storeys.len(), 2);
    assert_near(storeys[0].elevation_m, 0.0, 1e-6, "отметка Этажа 1");
    assert_near(
        storeys[1].elevation_m,
        6.0,
        1e-6,
        "отметка Этажа 2 без ObjectPlacement",
    );
    let upper_storey = storeys[1].id;

    let space = find_entry_by_step(&bundle.tlas, 37)?;
    let stair = find_entry_by_step(&bundle.tlas, 40)?;
    let flight = find_entry_by_step(&bundle.tlas, 45)?;
    let terminal = find_entry_by_step(&bundle.tlas, 57)?;
    let wall = find_entry_by_step(&bundle.tlas, 67)?;
    let opening = find_entry_by_step(&bundle.tlas, 75)?;
    let fallback_col = find_entry_by_step(&bundle.tlas, 87)?;

    assert_eq!(
        space.storey, upper_storey,
        "IfcSpace обязан быть на Этаже 2"
    );
    assert_eq!(
        stair.storey, upper_storey,
        "IfcStair обязан быть на Этаже 2"
    );
    assert_eq!(
        stair.system_id,
        Some(SystemId(1)),
        "первая система #90 в шарде 0 обязана получить федеративный SystemId(1)"
    );
    assert_eq!(
        flight.storey, upper_storey,
        "дочерний IfcStairFlight обязан унаследовать Этаж 2 от IfcStair"
    );
    assert_eq!(
        flight.system_id,
        Some(SystemId(1)),
        "дочерний IfcStairFlight обязан унаследовать федеративный SystemId(1) родителя IfcStair"
    );
    assert_eq!(
        flight.system_id, stair.system_id,
        "system_id дочернего марша обязан совпадать с system_id родителя IfcStair"
    );
    assert_eq!(
        terminal.storey, upper_storey,
        "IfcFlowTerminal внутри IfcSpace обязан унаследовать Этаж 2"
    );
    assert_eq!(wall.storey, upper_storey, "IfcWall обязан быть на Этаже 2");
    assert_eq!(
        opening.storey, upper_storey,
        "IfcOpeningElement обязан унаследовать Этаж 2 от стены-хозяина"
    );
    assert_eq!(
        fallback_col.storey, upper_storey,
        "непривязанный IfcColumn на z = 6.2 обязан попасть на Этаж 2 через Z-fallback"
    );
    Ok(())
}

/// Проверяет Fail-Closed статус родителя-агрегата без собственной геометрии при пустых,
/// безгеометрийных или неиндексируемых дочерних элементах в `IfcRelAggregates`.
#[test]
fn empty_or_unindexed_aggregate_parent_is_fail_closed() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCSTAIR('0NormaCoreEmp0000030',$,'Лестница-ПустойРебёнок',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCSTAIRFLIGHT('0NormaCoreEmp0000031',$,'Марш-БезГеометрии',$,$,#15,$,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #32=IFCRELAGGREGATES('0NormaCoreEmp0000032',$,$,$,#30,(#31));\n\
         #40=IFCSTAIR('0NormaCoreEmp0000040',$,'Лестница-Неиндексируемый',$,$,#15,$,$,.NOTDEFINED.);\n\
         #41=IFCDISTRIBUTIONPORT('0NormaCoreEmp0000041',$,'Порт-НеПродукт',$,$,#15,$,.SOURCE.,.PIPE.,.NOTDEFINED.);\n\
         #42=IFCRELAGGREGATES('0NormaCoreEmp0000042',$,$,$,#40,(#41));\n\
         #50=IFCSTAIR('0NormaCoreEmp0000050',$,'Лестница-ПустойСписок',$,$,#15,$,$,.NOTDEFINED.);\n\
         #51=IFCRELAGGREGATES('0NormaCoreEmp0000051',$,$,$,#50,());\n",
    );

    let meta = make_shard_meta(
        "AR_EmptyAgg",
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

    for step_id in [30u32, 40, 50] {
        let entry = find_entry_by_step(&bundle.tlas, step_id)?;
        assert_eq!(
            entry.quality,
            GeometryQuality::Failed,
            "агрегат #{step_id} без геометрии детей обязан быть Failed"
        );
        assert_eq!(entry.part_count, 0);
        assert!(
            bundle.tlas.parts_of(entry).is_empty(),
            "агрегат #{step_id} обязан иметь пустой диапазон частей"
        );
    }
    assert!(
        bundle.output.diagnostics.failed_count >= 3,
        "ожидалось failed_count >= 3, получено {}",
        bundle.output.diagnostics.failed_count
    );
    Ok(())
}

/// Проверяет анти-DoS защиту `IfcMappedItem` (цикл и 16-уровневый DAG), запрет мульти-родительства
/// в `IfcRelAggregates` и отклонение дублирующегося `STEP #id` без мутации `ModelFederation`.
#[test]
fn anti_dos_mapped_cycle_dag_multi_parent_and_duplicate_step_id() -> TestResult {
    // 1. Цикл `IfcMappedItem` (A `#50` -> B `#53` -> A `#50`).
    let mapped_cycle_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#49=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n\
         #50=IFCMAPPEDITEM(#51,#49);\n\
         #51=IFCREPRESENTATIONMAP(#5,#52);\n\
         #52=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#53));\n\
         #53=IFCMAPPEDITEM(#54,#49);\n\
         #54=IFCREPRESENTATIONMAP(#5,#55);\n\
         #55=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#50));\n\
         #56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));\n\
         #60=IFCCOLUMN('0NormaCoreCmc0000060',$,'Цикл-Mapped',$,$,#15,#56,$,.NOTDEFINED.);\n",
    );
    let cycle_res =
        run_analytic_extract_for_step(mapped_cycle_ifc.as_bytes(), 60, false, true, 65_536)?;
    assert!(
        cycle_res.tier_a_parts.is_empty(),
        "цикл IfcMappedItem не должен давать Tier A"
    );
    assert!(cycle_res.refine_source.is_none());
    assert!(
        cycle_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "цикл IfcMappedItem обязан ставить консервативную chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}"
    );

    // 2. 16-уровневый ветвящийся DAG `IfcMappedItem` (`2^16 = 65_536` путей без лимита узлов).
    let mut dag_body = String::from(
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,1.);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,1.);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n\
         #33=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n",
    );
    let mut prev_rep = 32u32;
    for level in 0u32..16 {
        let base = 100 + level * 10;
        let map_id = base;
        let item_a = base + 1;
        let item_b = base + 2;
        let rep_id = base + 3;
        let _ = write!(
            dag_body,
            "#{map_id}=IFCREPRESENTATIONMAP(#5,#{prev_rep});\n\
             #{item_a}=IFCMAPPEDITEM(#{map_id},#33);\n\
             #{item_b}=IFCMAPPEDITEM(#{map_id},#33);\n\
             #{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#{item_a},#{item_b}));\n"
        );
        prev_rep = rep_id;
    }
    let _ = write!(
        dag_body,
        "#900=IFCPRODUCTDEFINITIONSHAPE($,$,(#{prev_rep}));\n\
         #901=IFCCOLUMN('0NormaCoreDag0000901',$,'DAG-16-Уровней',$,$,#15,#900,$,.NOTDEFINED.);\n"
    );
    let dag_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &dag_body);
    let dag_res = run_analytic_extract_for_step(dag_ifc.as_bytes(), 901, false, true, 65_536)?;
    assert!(
        dag_res.tier_a_parts.is_empty(),
        "16-уровневый ветвящийся DAG IfcMappedItem не должен давать Tier A"
    );
    assert!(dag_res.refine_source.is_none());
    assert!(
        dag_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "16-уровневый DAG обязан срабатывать Fail-Closed с chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}"
    );

    // 3. Мульти-родительство в `IfcRelAggregates`: два родителя ссылаются на одного ребёнка `#32`.
    let multi_parent_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCSTAIR('0NormaCoreMpr0000030',$,'Родитель-1',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCSTAIR('0NormaCoreMpr0000031',$,'Родитель-2',$,$,#15,$,$,.NOTDEFINED.);\n\
         #32=IFCSTAIRFLIGHT('0NormaCoreMpr0000032',$,'Общий-Ребёнок',$,$,#15,$,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #33=IFCRELAGGREGATES('0NormaCoreMpr0000033',$,$,$,#30,(#32));\n\
         #34=IFCRELAGGREGATES('0NormaCoreMpr0000034',$,$,$,#31,(#32));\n",
    );
    let mut fed_mp = ModelFederation::new("multi-parent-fed", DVec3::ZERO)?;
    let mut store_mp = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snap_mp = fed_mp.clone();
    let meta_mp = make_shard_meta(
        "AR_MultiParent",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let mp_res = run_ingest_shared(
        multi_parent_ifc.as_bytes(),
        &meta_mp,
        &mut fed_mp,
        &mut store_mp,
        &IngestConfig::default(),
    );
    assert!(matches!(mp_res, Err(GeoError::InvalidGeometry(_))));
    assert_eq!(fed_mp, snap_mp);

    // 4. Дублирующийся `STEP #id` (`#30` объявлен дважды).
    let dup_id_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((1.,0.,0.));\n\
         #30=IFCCARTESIANPOINT((2.,0.,0.));\n",
    );
    let mut fed_dup = ModelFederation::new("dup-step-id-fed", DVec3::ZERO)?;
    let mut store_dup = BlasStore::in_memory(MemoryBudget::default_workstation());
    let snap_dup = fed_dup.clone();
    let meta_dup = make_shard_meta(
        "AR_DupStepId",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let dup_res = run_ingest_shared(
        dup_id_ifc.as_bytes(),
        &meta_dup,
        &mut fed_dup,
        &mut store_dup,
        &IngestConfig::default(),
    );
    assert!(matches!(dup_res, Err(GeoError::InvalidGeometry(_))));
    assert_eq!(fed_dup, snap_dup);
    Ok(())
}

/// Проверяет чистоту захвата `AnalyticRefineSource` (вырезы, булевы операции, составной `Body`,
/// `IfcAdvancedBrep` с проёмом) и соблюдение бюджета `IngestConfig::max_shard_brep_bytes`.
#[test]
fn refine_source_purity_and_brep_byte_budget() -> TestResult {
    // 1. Круглая колонна `#37` с `IfcRelVoidsElement` (`has_voids`) -> не Tier A и `refine_source.is_none()`.
    let voided_col_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((2.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.3);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCCOLUMN('0NormaCoreVcl0000037',$,'Колонна-С-Проёмом',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #40=IFCCARTESIANPOINT((0.,0.,1.));\n\
         #41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
         #42=IFCLOCALPLACEMENT(#32,#41);\n\
         #43=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.2,0.8);\n\
         #44=IFCEXTRUDEDAREASOLID(#43,$,#7,0.4);\n\
         #45=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#44));\n\
         #46=IFCPRODUCTDEFINITIONSHAPE($,$,(#45));\n\
         #47=IFCOPENINGELEMENT('0NormaCoreVcl0000047',$,'Проём-Колонны',$,$,#42,#46,$,.NOTDEFINED.);\n\
         #48=IFCRELVOIDSELEMENT('0NormaCoreVcl0000048',$,$,$,#37,#47);\n",
    );
    let col_extract =
        run_analytic_extract_for_step(voided_col_ifc.as_bytes(), 37, true, true, 65_536)?;
    assert_eq!(
        col_extract.tier_a_parts.len(),
        0,
        "колонна с проёмом не должна давать Tier A"
    );
    assert!(col_extract.refine_source.is_none());

    let col_meta = make_shard_meta(
        "KR_VoidCol",
        FederationDiscipline::Structure,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let col_bundle = ingest_single_bundle(
        voided_col_ifc.as_bytes(),
        DVec3::ZERO,
        &col_meta,
        &IngestConfig::default(),
    )?;
    let col_entry = find_entry_by_step(&col_bundle.tlas, 37)?;
    assert!(
        col_bundle
            .tlas
            .parts_of(col_entry)
            .iter()
            .all(|part| !matches!(part.kind, TlasPartKind::Analytic(_))),
        "колонна с проёмом не должна попадать в Tier A"
    );
    assert!(
        col_bundle
            .tlas
            .refine_source_of_part(col_entry, 0)
            .is_none()
    );

    // 2. `IfcBooleanResult(.DIFFERENCE., #wall, #cyl_hole)` (без внешних `IfcRelVoidsElement`) ->
    // честно захватывает `RawBrepStep` для точной перетесселяции всего булева графа `#42` в Tier C,
    // но не `CircularExtrusion`/`SweptArc`; при `capture_brep = false` возвращает `None`.
    let bool_diff_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.,2.);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,1.);\n\
         #35=IFCCARTESIANPOINT((0.,0.,-0.2));\n\
         #36=IFCAXIS2PLACEMENT3D(#35,$,$);\n\
         #37=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.3);\n\
         #38=IFCEXTRUDEDAREASOLID(#37,#36,#7,1.4);\n\
         #39=IFCBOOLEANRESULT(.DIFFERENCE.,#34,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','CSG',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCWALL('0NormaCoreBdf0000042',$,'Стена-БулеваРазность',$,$,#32,#41,$,.NOTDEFINED.);\n",
    );
    let bool_extract =
        run_analytic_extract_for_step(bool_diff_ifc.as_bytes(), 42, false, true, 65_536)?;
    assert_eq!(
        bool_extract.tier_a_parts.len(),
        0,
        "IfcBooleanResult не должен давать Tier A"
    );
    assert!(
        matches!(
            bool_extract.refine_source,
            Some(AnalyticRefineSource::RawBrepStep { step_id: 42, .. })
        ),
        "IfcBooleanResult(.DIFFERENCE., #wall, #cyl_hole) обязан захватывать RawBrepStep (но не CircularExtrusion/SweptArc)"
    );
    assert!(bool_extract.chord_error_m > 0.0);

    let bool_extract_no_brep =
        run_analytic_extract_for_step(bool_diff_ifc.as_bytes(), 42, false, false, 65_536)?;
    assert!(
        bool_extract_no_brep.refine_source.is_none(),
        "IfcBooleanResult при capture_brep = false обязан возвращать refine_source = None"
    );

    let bool_meta = make_shard_meta(
        "AR_BoolDiff",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bool_bundle = ingest_single_bundle(
        bool_diff_ifc.as_bytes(),
        DVec3::ZERO,
        &bool_meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(bool_bundle.output.diagnostics.failed_count, 0);
    let bool_entry = find_entry_by_step(&bool_bundle.tlas, 42)?;
    assert!(
        matches!(
            bool_bundle
                .tlas
                .refine_source_of_part(bool_entry, 0)
                .map(Arc::as_ref),
            Some(AnalyticRefineSource::RawBrepStep { step_id: 42, .. })
        ),
        "IfcBooleanResult(.DIFFERENCE., #wall, #cyl_hole) обязан сохранять RawBrepStep в TLAS при capture_brep_subgraphs = true"
    );
    let bool_bundle_no_brep = ingest_single_bundle(
        bool_diff_ifc.as_bytes(),
        DVec3::ZERO,
        &bool_meta,
        &IngestConfig {
            capture_brep_subgraphs: false,
            ..IngestConfig::default()
        },
    )?;
    assert_eq!(bool_bundle_no_brep.output.diagnostics.failed_count, 0);
    let bool_entry_no_brep = find_entry_by_step(&bool_bundle_no_brep.tlas, 42)?;
    assert!(
        bool_bundle_no_brep
            .tlas
            .refine_source_of_part(bool_entry_no_brep, 0)
            .is_none(),
        "IfcBooleanResult при capture_brep_subgraphs = false обязан возвращать None в TLAS"
    );

    // 3. Составной `Body` из 2 `IfcRepresentationItem` (цилиндр + прямоугольный блок, оба порядка) -> `refine_source.is_none()`.
    for (order_label, items_list) in [("цилиндр+блок", "#31,#33"), ("блок+цилиндр", "#33,#31")]
    {
        let composite_body_ifc = build_minimal_ifc(
            DEFAULT_METRE_UNITS,
            &format!(
                "#30=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.25);\n\
                 #31=IFCEXTRUDEDAREASOLID(#30,$,#7,2.);\n\
                 #32=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.5);\n\
                 #33=IFCEXTRUDEDAREASOLID(#32,$,#7,2.);\n\
                 #34=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',({items_list}));\n\
                 #35=IFCPRODUCTDEFINITIONSHAPE($,$,(#34));\n\
                 #36=IFCCOLUMN('0NormaCoreCmp0000036',$,'Составная-Колонна',$,$,#15,#35,$,.NOTDEFINED.);\n"
            ),
        );
        let comp_extract =
            run_analytic_extract_for_step(composite_body_ifc.as_bytes(), 36, false, true, 65_536)?;
        assert!(
            comp_extract.refine_source.is_none(),
            "составной Body ({order_label}) из 2 элементов не должен захватывать CircularExtrusion"
        );
    }

    // 4. `IfcAdvancedBrep` с `IfcRelVoidsElement` (`has_voids`) -> `refine_source.is_none()`.
    let mut voided_brep_body = String::new();
    let (brep_slab_id, brep_pl_id) = append_advanced_brep_slab(&mut voided_brep_body, 100, 0.0);
    let _ = write!(
        voided_brep_body,
        "#150=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.5,0.5);\n\
         #151=IFCEXTRUDEDAREASOLID(#150,$,#7,2.);\n\
         #152=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#151));\n\
         #153=IFCPRODUCTDEFINITIONSHAPE($,$,(#152));\n\
         #154=IFCOPENINGELEMENT('0NormaCoreBvo0000154',$,'Проём-Brep',$,$,#{brep_pl_id},#153,$,.NOTDEFINED.);\n\
         #155=IFCRELVOIDSELEMENT('0NormaCoreBvo0000155',$,$,$,#{brep_slab_id},#154);\n"
    );
    let voided_brep_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &voided_brep_body);
    let brep_void_extract = run_analytic_extract_for_step(
        voided_brep_ifc.as_bytes(),
        brep_slab_id,
        true,
        true,
        65_536,
    )?;
    assert!(brep_void_extract.refine_source.is_none());
    assert_eq!(brep_void_extract.brep_bytes_used, 0);

    // 5. Два элемента `IfcAdvancedBrep` с бюджетом `max_shard_brep_bytes` ровно на 1 подграф.
    let mut two_breps_body = String::new();
    let (first_slab_id, _) = append_advanced_brep_slab(&mut two_breps_body, 100, 0.0);
    let (second_slab_id, _) = append_advanced_brep_slab(&mut two_breps_body, 200, 10.0);
    let _ = writeln!(
        two_breps_body,
        "#300=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCore2br0000300',$,$,$,(#{first_slab_id},#{second_slab_id}),#16);"
    );
    let two_breps_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &two_breps_body);
    let raw_two = two_breps_ifc.as_bytes();
    let rels_two = scan_ifc_relations(raw_two)?;
    let first_sub = extract_minimal_step_subgraph(
        raw_two,
        first_slab_id,
        rels_two.project_id,
        &rels_two.entity_spans,
        65_536,
    )?;
    let second_sub = extract_minimal_step_subgraph(
        raw_two,
        second_slab_id,
        rels_two.project_id,
        &rels_two.entity_spans,
        65_536,
    )?;
    let tight_budget = first_sub.len() + 16;
    assert!(
        tight_budget < first_sub.len() + second_sub.len(),
        "бюджет обязан хватать ровно на 1 подграф, но не на 2"
    );

    let brep_meta = make_shard_meta(
        "AR_BrepBudget",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let brep_cfg = IngestConfig {
        capture_brep_subgraphs: true,
        max_shard_brep_bytes: tight_budget,
        ..IngestConfig::default()
    };
    let brep_bundle = ingest_single_bundle(raw_two, DVec3::ZERO, &brep_meta, &brep_cfg)?;
    assert_eq!(brep_bundle.output.diagnostics.failed_count, 0);
    assert_eq!(brep_bundle.output.diagnostics.tier_b_count, 2);

    let first_entry = find_entry_by_step(&brep_bundle.tlas, first_slab_id)?;
    let second_entry = find_entry_by_step(&brep_bundle.tlas, second_slab_id)?;
    let first_src = brep_bundle
        .tlas
        .refine_source_of_part(first_entry, 0)
        .ok_or_else(|| fail("первый IfcAdvancedBrep обязан получить RawBrepStep"))?;
    let AnalyticRefineSource::RawBrepStep {
        step_id,
        minimal_ifc_bytes,
        ..
    } = first_src.as_ref()
    else {
        return Err(fail("ожидался AnalyticRefineSource::RawBrepStep"));
    };
    assert_eq!(*step_id, first_slab_id);
    assert!(minimal_ifc_bytes.len() <= tight_budget);
    assert!(
        brep_bundle
            .tlas
            .refine_source_of_part(second_entry, 0)
            .is_none(),
        "второй IfcAdvancedBrep обязан получить None из-за исчерпания max_shard_brep_bytes"
    );
    Ok(())
}

/// Проверяет, что `IfcSweptDiskSolid` по 2-сегментной ломаной (90°) не попадает в Tier A `Cylinder`,
/// а уходит в Tier B (`Mesh`) с положительной `chord_error_m` и захватывает `RawBrepStep` для Tier C.
#[test]
fn two_segment_polyline_swept_disk_is_tier_b_not_tier_a() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,2.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCARTESIANPOINT((2.,0.,0.));\n\
         #34=IFCCARTESIANPOINT((2.,2.,0.));\n\
         #35=IFCPOLYLINE((#4,#33,#34));\n\
         #36=IFCSWEPTDISKSOLID(#35,0.05,$,$,$);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #39=IFCPIPESEGMENT('0NormaCorePl20000039',$,'Труба-Ломаная-90',$,$,#32,#38,$,.NOTDEFINED.);\n\
         #40=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCorePl20000040',$,$,$,(#39),#16);\n",
    );
    let meta = make_shard_meta(
        "MEP_Polyline2",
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

    let pipe = find_entry_by_step(&bundle.tlas, 39)?;
    assert_eq!(pipe.quality, GeometryQuality::Approximate);
    let parts = bundle.tlas.parts_of(pipe);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Mesh { chord_error_m, .. } = parts[0].kind else {
        return Err(fail(
            "2-сегментная ломаная IfcSweptDiskSolid не должна классифицироваться как Tier A",
        ));
    };
    assert!(
        chord_error_m > 0.0,
        "2-сегментная ломаная труба обязана иметь chord_error_m > 0"
    );
    assert!(
        matches!(
            bundle.tlas.refine_source_of_part(pipe, 0).map(Arc::as_ref),
            Some(AnalyticRefineSource::RawBrepStep { .. })
        ),
        "2-сегментная ломаная IfcSweptDiskSolid при capture_brep_subgraphs = true обязана захватывать AnalyticRefineSource::RawBrepStep"
    );
    Ok(())
}

/// Проверяет реальные Fail-Closed диагностики `run_product_mesh_scope` в `ifc-lite-geometry 41.1`:
/// - (а) `IfcWall` с `IfcOpeningElement`, чей `IfcExtrudedAreaSolid` ссылается на отсутствующий
///   профиль `#999`, триггерит `take_host_opening_report().no_ops > 0` -> `failed_opening_events > 0`,
///   стена получает `GeometryQuality::Failed` и `part_count == 0`;
/// - (б) `IfcBooleanResult(.DIFFERENCE., #box, #cyl)` при стандартном бюджете тесселируется чисто
///   (`failed_count == 0`), а при `budget_op_cap = 1, budget_element_cap = 1` прерывается по бюджету
///   CSG (триггерит `finish_product_failures()` -> `csg_failure_events > 0`, элемент `Failed`),
///   после чего `CsgBudgetGuard` восстанавливает глобальные лимиты `kernel::budget`.
#[test]
fn fail_closed_broken_opening_and_micro_csg_budget() -> TestResult {
    // (а) Стена `#37` с проёмом `#47`, у которого `IfcExtrudedAreaSolid` ссылается на несуществующий
    // профиль `#999`: в `ifc-lite-geometry 41.1` проём не даёт меша, `take_host_opening_report()`
    // возвращает `no_ops > 0`, что инкрементирует `failed_opening_events` и переводит стену в `Failed`.
    let broken_opening_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((5.,4.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,6.,0.2);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCWALL('0NormaCoreBop0000037',$,'Стена-БитыйПроём',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #40=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
         #42=IFCLOCALPLACEMENT(#32,#41);\n\
         #44=IFCEXTRUDEDAREASOLID(#999,$,#7,2.1);\n\
         #45=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#44));\n\
         #46=IFCPRODUCTDEFINITIONSHAPE($,$,(#45));\n\
         #47=IFCOPENINGELEMENT('0NormaCoreBop0000047',$,'Проём-БитыйПрофиль',$,$,#42,#46,$,.NOTDEFINED.);\n\
         #48=IFCRELVOIDSELEMENT('0NormaCoreBop0000048',$,$,$,#37,#47);\n",
    );
    let open_meta = make_shard_meta(
        "AR_BrokenOpening",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let open_bundle = ingest_single_bundle(
        broken_opening_ifc.as_bytes(),
        DVec3::ZERO,
        &open_meta,
        &IngestConfig::default(),
    )?;
    let broken_wall = find_entry_by_step(&open_bundle.tlas, 37)?;
    assert_eq!(
        broken_wall.quality,
        GeometryQuality::Failed,
        "стена с битым проёмом обязана получить GeometryQuality::Failed"
    );
    assert_eq!(broken_wall.part_count, 0);
    assert!(open_bundle.output.diagnostics.failed_count >= 1);
    assert!(
        open_bundle.output.diagnostics.failed_opening_events > 0,
        "ожидался failed_opening_events > 0, получено: {:?}",
        open_bundle.output.diagnostics
    );

    // (б) Микро-бюджет CSG (`budget_op_cap = 1, budget_element_cap = 1`) на булевой разности
    // `IfcBooleanResult(.DIFFERENCE., #box, #cyl)` под эксклюзивной блокировкой `TEST_INGEST_LOCK`.
    let csg_diff_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.,2.);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,1.);\n\
         #35=IFCCARTESIANPOINT((0.,0.,-0.2));\n\
         #36=IFCAXIS2PLACEMENT3D(#35,$,$);\n\
         #37=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.3);\n\
         #38=IFCEXTRUDEDAREASOLID(#37,#36,#7,1.4);\n\
         #39=IFCBOOLEANRESULT(.DIFFERENCE.,#34,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','CSG',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCWALL('0NormaCoreBdg0000042',$,'Стена-МикроБюджетCSG',$,$,#32,#41,$,.NOTDEFINED.);\n",
    );
    let csg_meta = make_shard_meta(
        "AR_MicroCsg",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    // Контрольный прогон со стандартным бюджетом: та же булева разность тесселируется без сбоев.
    let ok_bundle = ingest_single_bundle(
        csg_diff_ifc.as_bytes(),
        DVec3::ZERO,
        &csg_meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(
        ok_bundle.output.diagnostics.failed_count, 0,
        "при стандартном бюджете IfcBooleanResult обязан тесселироваться без сбоев: {:?}",
        ok_bundle.output.diagnostics
    );

    let _exclusive = TEST_INGEST_LOCK
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let _restore_guard = GlobalBudgetGuard::capture();
    budget::set_cap(Some(444_111));
    budget::set_element_cap(Some(555_222));

    let mut csg_fed = ModelFederation::new("micro-csg-budget", DVec3::ZERO)?;
    let mut csg_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let micro_cfg = IngestConfig {
        budget_op_cap: 1,
        budget_element_cap: 1,
        ..IngestConfig::default()
    };
    let csg_out = ingest_ifc_shard(
        csg_diff_ifc.as_bytes(),
        &csg_meta,
        &mut csg_fed,
        &mut csg_store,
        &micro_cfg,
    )?;
    let csg_tlas = TlasTable::from_shards(vec![csg_out.clone()])?;
    let csg_wall = find_entry_by_step(&csg_tlas, 42)?;
    assert_eq!(
        csg_wall.quality,
        GeometryQuality::Failed,
        "булева разность при микро-бюджете CSG обязана стать Failed"
    );
    assert_eq!(csg_wall.part_count, 0);
    assert!(
        csg_out.diagnostics.budget_refusal_events > 0 || csg_out.diagnostics.csg_failure_events > 0,
        "микро-бюджет CSG обязан зафиксировать budget_refusal_events или csg_failure_events: {:?}",
        csg_out.diagnostics
    );
    assert!(
        csg_out.diagnostics.csg_failure_events > 0,
        "в ifc-lite-geometry 41.1 микро-бюджет на IfcBooleanResult триггерит finish_product_failures -> csg_failure_events > 0"
    );
    assert_eq!(
        budget::cap(),
        Some(444_111),
        "глобальный budget::cap() обязан восстановиться после ingest_ifc_shard"
    );
    assert_eq!(
        budget::element_cap(),
        Some(555_222),
        "глобальный budget::element_cap() обязан восстановиться после ingest_ifc_shard"
    );
    Ok(())
}

/// Проверяет сохранение допустимых схем (`IFC2X3`, `IFC4X3_ADD2`) и безопасный откат к `IFC4`
/// на неизвестной или инъекционной строке `FILE_SCHEMA` в `extract_minimal_step_subgraph`.
#[test]
fn extract_minimal_step_subgraph_preserves_ifc2x3_and_falls_back_unknown() -> TestResult {
    let wall_body =
        "#30=IFCWALL('0NormaCoreSch0000030',$,'Стена-Схема',$,$,#15,$,$,.NOTDEFINED.);\n";
    let cases = [
        ("IFC2X3", "FILE_SCHEMA(('IFC2X3'));\n"),
        ("IFC4X3_ADD2", "FILE_SCHEMA(('IFC4X3_ADD2'));\n"),
        ("IFC99_UNKNOWN", "FILE_SCHEMA(('IFC4'));\n"),
        ("IFC4'');\n#999=EVIL();", "FILE_SCHEMA(('IFC4'));\n"),
        ("BAD_SCHEMA');\n#999=EVIL();", "FILE_SCHEMA(('IFC4'));\n"),
    ];

    for (raw_schema, expected_line) in cases {
        let ifc_text = build_minimal_ifc_with_schema(raw_schema, DEFAULT_METRE_UNITS, wall_body);
        let bytes = ifc_text.as_bytes();
        let rels = scan_ifc_relations(bytes)?;
        let sub =
            extract_minimal_step_subgraph(bytes, 30, rels.project_id, &rels.entity_spans, 65_536)?;
        let sub_text = std::str::from_utf8(sub.as_ref())?;
        assert!(
            sub_text.contains(expected_line),
            "для входной схемы {raw_schema:?} ожидалась строка {expected_line:?}, получено:\n{sub_text}"
        );
        assert!(
            !sub_text.contains("EVIL"),
            "инъекционная строка не должна попадать в заголовок STEP-подграфа"
        );
    }
    Ok(())
}

/// Проверяет, что валидация `IngestConfig` отклоняет нулевые лимиты и `chord_segments_default < 3`
/// с `GeoError::InvalidGeometry` без мутации `ModelFederation`.
#[test]
fn ingest_config_validation_rejects_zero_or_invalid_limits() -> TestResult {
    let clean_ifc = generate_clean_office_floor_ifc(DVec3::ZERO)?;
    let meta = make_shard_meta(
        "AR_InvalidCfg",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let invalid_configs = [
        (
            "max_ifc_bytes = 0",
            IngestConfig {
                max_ifc_bytes: 0,
                ..IngestConfig::default()
            },
        ),
        (
            "budget_op_cap = 0",
            IngestConfig {
                budget_op_cap: 0,
                ..IngestConfig::default()
            },
        ),
        (
            "budget_element_cap = 0",
            IngestConfig {
                budget_element_cap: 0,
                ..IngestConfig::default()
            },
        ),
        (
            "max_shard_parts = 0",
            IngestConfig {
                max_shard_parts: 0,
                ..IngestConfig::default()
            },
        ),
        (
            "chord_segments_default = 2",
            IngestConfig {
                chord_segments_default: 2,
                ..IngestConfig::default()
            },
        ),
    ];

    for (label, cfg) in invalid_configs {
        let mut federation = ModelFederation::new(label, DVec3::ZERO)?;
        let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
        let snapshot_before = federation.clone();
        let res = run_ingest_shared(
            clean_ifc.as_bytes(),
            &meta,
            &mut federation,
            &mut blas_store,
            &cfg,
        );
        assert!(
            matches!(res, Err(GeoError::InvalidGeometry(_))),
            "конфиг {label} обязан отклоняться с Err(GeoError::InvalidGeometry(_))"
        );
        assert_eq!(
            federation, snapshot_before,
            "при отказе валидации {label} федерация не должна мутировать"
        );
    }
    Ok(())
}

// ============================================================================
// Группа 9: Регрессионные тесты по замечаниям Волны 2 (10 тестов)
// ============================================================================

/// Проверяет, что общий `IfcRepresentationMap` с 1 валидным блоком и 1 дефектным/неподдерживаемым
/// подэлементом (`IfcExtrudedAreaSolid` с висячим профилем `#999` и `IfcPolyline` в `Body`)
/// даёт Fail-Closed (`Failed`, `part_count == 0`) для ОБОИХ экземпляров `IfcWall` без ложного `Exact` из кэша.
#[test]
fn shared_mapped_item_with_defective_subitem_fails_closed_for_all_instances() -> TestResult {
    for (case_label, bad_item_decl) in [
        (
            "висячий профиль IfcExtrudedAreaSolid(#999)",
            "#36=IFCEXTRUDEDAREASOLID(#999,$,#7,3.);\n",
        ),
        (
            "неподдерживаемый IfcPolyline в Body",
            "#32=IFCCARTESIANPOINT((1.,0.,0.));\n#36=IFCPOLYLINE((#4,#32));\n",
        ),
    ] {
        let ifc_text = build_minimal_ifc(
            DEFAULT_METRE_UNITS,
            &format!(
                "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.,0.3);\n\
                 #31=IFCEXTRUDEDAREASOLID(#30,$,#7,3.);\n\
                 {bad_item_decl}\
                 #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31,#36));\n\
                 #38=IFCREPRESENTATIONMAP(#5,#37);\n\
                 #39=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n\
                 #40=IFCMAPPEDITEM(#38,#39);\n\
                 #41=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#40));\n\
                 #42=IFCPRODUCTDEFINITIONSHAPE($,$,(#41));\n\
                 #43=IFCCARTESIANPOINT((0.,0.,0.));\n\
                 #44=IFCAXIS2PLACEMENT3D(#43,$,$);\n\
                 #45=IFCLOCALPLACEMENT(#15,#44);\n\
                 #46=IFCWALL('0NormaCoreShm0000046',$,'Стена-Mapped-1',$,$,#45,#42,$,.NOTDEFINED.);\n\
                 #50=IFCMAPPEDITEM(#38,#39);\n\
                 #51=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#50));\n\
                 #52=IFCPRODUCTDEFINITIONSHAPE($,$,(#51));\n\
                 #53=IFCCARTESIANPOINT((5.,0.,0.));\n\
                 #54=IFCAXIS2PLACEMENT3D(#53,$,$);\n\
                 #55=IFCLOCALPLACEMENT(#15,#54);\n\
                 #56=IFCWALL('0NormaCoreShm0000056',$,'Стена-Mapped-2',$,$,#55,#52,$,.NOTDEFINED.);\n\
                 #60=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreShm0000060',$,$,$,(#46,#56),#16);\n"
            ),
        );
        let meta = make_shard_meta(
            "AR_SharedDefectiveMap",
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

        let first_wall = find_entry_by_step(&bundle.tlas, 46)?;
        let second_wall = find_entry_by_step(&bundle.tlas, 56)?;
        assert_eq!(
            first_wall.quality,
            GeometryQuality::Failed,
            "[{case_label}] 1-й экземпляр с дефектным подэлементом в IfcRepresentationMap обязан стать Failed"
        );
        assert_eq!(first_wall.part_count, 0);
        assert_eq!(
            second_wall.quality,
            GeometryQuality::Failed,
            "[{case_label}] 2-й экземпляр того же IfcRepresentationMap обязан стать Failed, а не получить тихий Exact из кэша"
        );
        assert_eq!(second_wall.part_count, 0);
        assert_eq!(bundle.output.diagnostics.failed_count, 2);
        assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
        assert_eq!(bundle.output.diagnostics.tier_b_count, 0);
    }
    Ok(())
}

/// Проверяет, что прямоугольная стена `IfcWall` с круглым проёмом `IfcOpeningElement` (`r = 0.25 м`)
/// получает `GeometryQuality::Approximate` и `chord_error_m >= circle_chord_error(0.25, 36) - 1e-12`.
#[test]
fn wall_with_circular_opening_is_approximate_with_positive_chord_error() -> TestResult {
    // Стена `6.0 × 0.2 × 3.0 м` в `(5.0, 4.0, 0.0)`, круглый проём радиусом `0.25 м`
    // пробивает её насквозь вдоль оси Y на высоте `z = 1.5 м`.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((5.,4.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,6.,0.2);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCWALL('0NormaCoreCop0000037',$,'Стена-КруглыйПроём',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #40=IFCCARTESIANPOINT((0.,-0.3,1.5));\n\
         #41=IFCDIRECTION((0.,1.,0.));\n\
         #42=IFCDIRECTION((1.,0.,0.));\n\
         #43=IFCAXIS2PLACEMENT3D(#40,#41,#42);\n\
         #44=IFCLOCALPLACEMENT(#32,#43);\n\
         #45=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.25);\n\
         #46=IFCEXTRUDEDAREASOLID(#45,$,#7,0.6);\n\
         #47=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#46));\n\
         #48=IFCPRODUCTDEFINITIONSHAPE($,$,(#47));\n\
         #49=IFCOPENINGELEMENT('0NormaCoreCop0000049',$,'Проём-Круглый',$,$,#44,#48,$,.NOTDEFINED.);\n\
         #50=IFCRELVOIDSELEMENT('0NormaCoreCop0000050',$,$,$,#37,#49);\n\
         #51=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreCop0000051',$,$,$,(#37),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_CircVoid",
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
    assert_eq!(bundle.output.diagnostics.failed_opening_events, 0);

    let wall = find_entry_by_step(&bundle.tlas, 37)?;
    assert_eq!(
        wall.quality,
        GeometryQuality::Approximate,
        "стена с круглым проёмом обязана иметь GeometryQuality::Approximate, а не Exact"
    );
    let parts = bundle.tlas.parts_of(wall);
    assert_eq!(parts.len(), 1);
    let TlasPartKind::Mesh {
        blas_id,
        chord_error_m,
    } = parts[0].kind
    else {
        return Err(fail("стена с круглым проёмом обязана быть Tier B (Mesh)"));
    };
    let expected_min = circle_chord_error(0.25, 36);
    assert!(
        chord_error_m >= expected_min - 1e-12,
        "chord_error_m стены ({chord_error_m}) обязана покрывать круглый проём >= {expected_min}"
    );
    assert!(
        bundle.blas_store.get(blas_id)?.chord_error_m() >= expected_min - 1e-12,
        "chord_error_m в BlasMesh обязан совпадать с оценкой части"
    );

    let (_, hole_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall,
        DVec3::new(5.0, 4.0, 1.5),
    )?;
    assert_eq!(
        hole_class,
        GwnClass::Outside,
        "центр круглого проёма обязан быть вырезан"
    );
    Ok(())
}

/// Вычисляет максимальное отклонение середин рёбер боковой поверхности полой трубы вдоль X
/// (`x ∈ [0, len_m]`, внешний радиус `r_outer`) от точной цилиндрической поверхности.
fn max_cylinder_outer_edge_sagitta(
    tlas: &TlasTable,
    blas_store: &BlasStore,
    entry: &TlasEntry,
    r_outer: f64,
    len_m: f64,
) -> TestResult<(f64, usize)> {
    let parts = tlas.parts_of(entry);
    assert_eq!(parts.len(), 1, "ожидалась одна меш-часть для трубы");
    let TlasPartKind::Mesh { blas_id, .. } = parts[0].kind else {
        return Err(fail("труба обязана быть Tier B (Mesh)"));
    };
    let mesh = blas_store.get(blas_id)?;
    let world_verts: Vec<DVec3> = mesh
        .vertices()
        .iter()
        .map(|&v| parts[0].world_pose.transform_point(v))
        .collect();
    let radial = |p: DVec3| p.y.hypot(p.z);
    let mut max_dev = 0.0_f64;
    let mut checked_edges = 0usize;
    for &[i0, i1, i2] in mesh.indices() {
        let tri = [
            world_verts[usize::try_from(i0)?],
            world_verts[usize::try_from(i1)?],
            world_verts[usize::try_from(i2)?],
        ];
        // Пропускаем плоские торцевые крышки при `x = 0` и `x = len_m`.
        let on_start_cap = tri.iter().all(|p| p.x.abs() <= 1e-3);
        let on_end_cap = tri.iter().all(|p| (p.x - len_m).abs() <= 1e-3);
        if on_start_cap || on_end_cap {
            continue;
        }
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let on_outer =
                (radial(a) - r_outer).abs() <= 1e-3 && (radial(b) - r_outer).abs() <= 1e-3;
            if on_outer {
                let mid = (a + b) * 0.5;
                let dev = (radial(mid) - r_outer).abs();
                max_dev = max_dev.max(dev);
                checked_edges += 1;
            }
        }
    }
    Ok((max_dev, checked_edges))
}

/// Вычисляет максимальное отклонение середин рёбер боковой поверхности 90°-отвода в плоскости XY
/// (радиус оси `r_dir`, радиус сечения `r_tube`) от точной тороидальной поверхности.
fn max_torus_elbow_edge_sagitta(
    tlas: &TlasTable,
    blas_store: &BlasStore,
    entry: &TlasEntry,
    r_dir: f64,
    r_tube: f64,
) -> TestResult<(f64, usize)> {
    let parts = tlas.parts_of(entry);
    assert_eq!(parts.len(), 1, "ожидалась одна меш-часть для отвода");
    let TlasPartKind::Mesh { blas_id, .. } = parts[0].kind else {
        return Err(fail("90-градусный отвод обязан быть Tier B (Mesh)"));
    };
    let mesh = blas_store.get(blas_id)?;
    let world_verts: Vec<DVec3> = mesh
        .vertices()
        .iter()
        .map(|&v| parts[0].world_pose.transform_point(v))
        .collect();
    let dist_to_ring = |p: DVec3| (p.x.hypot(p.y) - r_dir).hypot(p.z);
    let mut max_dev = 0.0_f64;
    let mut checked_edges = 0usize;
    for &[i0, i1, i2] in mesh.indices() {
        let tri = [
            world_verts[usize::try_from(i0)?],
            world_verts[usize::try_from(i1)?],
            world_verts[usize::try_from(i2)?],
        ];
        // Пропускаем плоские торцы дуги `0°..90°` (`y = 0` и `x = 0`).
        let on_start_cap = tri.iter().all(|p| p.y.abs() <= 1e-3);
        let on_end_cap = tri.iter().all(|p| p.x.abs() <= 1e-3);
        if on_start_cap || on_end_cap {
            continue;
        }
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let on_torus = (dist_to_ring(a) - r_tube).abs() <= 1e-3
                && (dist_to_ring(b) - r_tube).abs() <= 1e-3;
            if on_torus {
                let mid = (a + b) * 0.5;
                let dev = (dist_to_ring(mid) - r_tube).abs();
                max_dev = max_dev.max(dev);
                checked_edges += 1;
            }
        }
    }
    Ok((max_dev, checked_edges))
}

/// Верифицирует, что верхняя граница `chord_error_m` реально покрывает фактический прогиб хорд
/// меша `ifc-lite-geometry 41.1` на полой трубе и 90°-отводе, и не занижается при `chord_segments_default: 128`.
#[test]
fn chord_error_upper_bound_covers_actual_ifc_lite_mesh_deviation() -> TestResult {
    // 1. Полая труба `IfcSweptDiskSolid`: `R_outer = 0.20 м`, `R_inner = 0.10 м`, длина `2.0 м`.
    let hollow_pipe_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCARTESIANPOINT((2.,0.,0.));\n\
         #34=IFCPOLYLINE((#4,#33));\n\
         #35=IFCSWEPTDISKSOLID(#34,0.20,0.10,$,$);\n\
         #36=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#35));\n\
         #37=IFCPRODUCTDEFINITIONSHAPE($,$,(#36));\n\
         #38=IFCPIPESEGMENT('0NormaCoreChd0000038',$,'Полая-Труба-Сагитта',$,$,#32,#37,$,.NOTDEFINED.);\n",
    );
    // 2. 90°-отвод `IfcSweptDiskSolid`: `R = 0.50 м`, `r = 0.10 м`.
    let elbow_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCIRCLE(#5,0.50);\n\
         #34=IFCTRIMMEDCURVE(#33,(IFCPARAMETERVALUE(0.)),(IFCPARAMETERVALUE(1.5707963267948966)),.T.,.PARAMETER.);\n\
         #35=IFCSWEPTDISKSOLID(#34,0.10,$,$,$);\n\
         #36=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#35));\n\
         #37=IFCPRODUCTDEFINITIONSHAPE($,$,(#36));\n\
         #38=IFCPIPEFITTING('0NormaCoreElb0000038',$,'Отвод-90-Сагитта',$,$,#32,#37,$,.BEND.);\n",
    );

    let default_cfg = IngestConfig::default();
    let overstated_cfg = IngestConfig {
        chord_segments_default: 128,
        ..IngestConfig::default()
    };
    let meta = make_shard_meta(
        "MEP_ChordVerify",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );

    // Проверка полой трубы для стандартного и завышенного `chord_segments_default = 128`.
    let pipe_bundle_def =
        ingest_single_bundle(hollow_pipe_ifc.as_bytes(), DVec3::ZERO, &meta, &default_cfg)?;
    let pipe_bundle_128 = ingest_single_bundle(
        hollow_pipe_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &overstated_cfg,
    )?;
    let pipe_entry_def = find_entry_by_step(&pipe_bundle_def.tlas, 38)?;
    let pipe_entry_128 = find_entry_by_step(&pipe_bundle_128.tlas, 38)?;
    let TlasPartKind::Mesh {
        chord_error_m: pipe_err_def,
        ..
    } = pipe_bundle_def.tlas.parts_of(pipe_entry_def)[0].kind
    else {
        return Err(fail("полая труба обязана быть Tier B (Mesh)"));
    };
    let TlasPartKind::Mesh {
        chord_error_m: pipe_err_128,
        ..
    } = pipe_bundle_128.tlas.parts_of(pipe_entry_128)[0].kind
    else {
        return Err(fail("полая труба (128) обязана быть Tier B (Mesh)"));
    };
    let (pipe_max_dev, pipe_edges) = max_cylinder_outer_edge_sagitta(
        &pipe_bundle_def.tlas,
        &pipe_bundle_def.blas_store,
        pipe_entry_def,
        0.20,
        2.0,
    )?;
    assert!(
        pipe_edges >= 24 && pipe_max_dev > 1e-4,
        "на внешней стенке трубы ожидались поперечные хорды с ненулевым прогибом: edges={pipe_edges}, dev={pipe_max_dev}"
    );
    assert!(pipe_err_def > 0.0);
    assert!(
        pipe_max_dev <= pipe_err_def + 1e-9,
        "фактический прогиб трубы ({pipe_max_dev}) превышает оценку chord_error_m ({pipe_err_def})"
    );
    assert_near(
        pipe_err_128,
        pipe_err_def,
        1e-12,
        "завышенный chord_segments_default=128 не должен занижать оценку ниже капа 24 сегментов",
    );
    assert!(pipe_max_dev <= pipe_err_128 + 1e-9);

    // Проверка 90°-отвода для стандартного и завышенного `chord_segments_default = 128`.
    let elbow_bundle_def =
        ingest_single_bundle(elbow_ifc.as_bytes(), DVec3::ZERO, &meta, &default_cfg)?;
    let elbow_bundle_128 =
        ingest_single_bundle(elbow_ifc.as_bytes(), DVec3::ZERO, &meta, &overstated_cfg)?;
    let elbow_entry_def = find_entry_by_step(&elbow_bundle_def.tlas, 38)?;
    let elbow_entry_128 = find_entry_by_step(&elbow_bundle_128.tlas, 38)?;
    let TlasPartKind::Mesh {
        chord_error_m: elbow_err_def,
        ..
    } = elbow_bundle_def.tlas.parts_of(elbow_entry_def)[0].kind
    else {
        return Err(fail("90°-отвод обязан быть Tier B (Mesh)"));
    };
    let TlasPartKind::Mesh {
        chord_error_m: elbow_err_128,
        ..
    } = elbow_bundle_128.tlas.parts_of(elbow_entry_128)[0].kind
    else {
        return Err(fail("90°-отвод (128) обязан быть Tier B (Mesh)"));
    };
    let (elbow_max_dev, elbow_edges) = max_torus_elbow_edge_sagitta(
        &elbow_bundle_def.tlas,
        &elbow_bundle_def.blas_store,
        elbow_entry_def,
        0.50,
        0.10,
    )?;
    assert!(
        elbow_edges >= 24 && elbow_max_dev > 1e-4,
        "на боковой поверхности отвода ожидались хорды с ненулевым прогибом: edges={elbow_edges}, dev={elbow_max_dev}"
    );
    assert!(elbow_err_def > 0.0);
    assert!(
        elbow_max_dev <= elbow_err_def + 1e-9,
        "фактический прогиб отвода ({elbow_max_dev}) превышает оценку chord_error_m ({elbow_err_def})"
    );
    assert_near(
        elbow_err_128,
        elbow_err_def,
        1e-12,
        "завышенный chord_segments_default=128 не должен занижать оценку отвода ниже капа 24/32 сегментов",
    );
    assert!(elbow_max_dev <= elbow_err_128 + 1e-9);
    Ok(())
}

/// Проверяет консервативную Fail-Closed оценку `chord_error_m` для `IfcIShapeProfileDef` со скруглениями,
/// `IfcFaceBasedSurfaceModel` и представления `Body-FallBack` (без `Body`) на криволинейной экструзии.
#[test]
fn fail_closed_chord_error_for_non_planar_and_non_body_representations() -> TestResult {
    // 1. Балка `#38` с `IfcIShapeProfileDef` со скруглением `FilletRadius = 0.015`.
    // 2. Элемент `#70` с `IfcFaceBasedSurfaceModel` (замкнутая поверхность параллелепипеда).
    // 3. Колонна `#90` с представлением `Body-FallBack` (без `Body`) на наклонной круговой экструзии.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCISHAPEPROFILEDEF(.AREA.,'I400',$,0.2,0.4,0.01,0.02,0.015,$,$);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,4.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #38=IFCBEAM('0NormaCoreNpn0000038',$,'Двутавр-Со-Скруглением',$,$,#32,#36,$,.BEAM.);\n\
         #40=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #41=IFCCARTESIANPOINT((1.,0.,0.));\n\
         #42=IFCCARTESIANPOINT((1.,1.,0.));\n\
         #43=IFCCARTESIANPOINT((0.,1.,0.));\n\
         #44=IFCCARTESIANPOINT((0.,0.,1.));\n\
         #45=IFCCARTESIANPOINT((1.,0.,1.));\n\
         #46=IFCCARTESIANPOINT((1.,1.,1.));\n\
         #47=IFCCARTESIANPOINT((0.,1.,1.));\n\
         #48=IFCPOLYLOOP((#40,#43,#42,#41));\n\
         #49=IFCPOLYLOOP((#44,#45,#46,#47));\n\
         #50=IFCPOLYLOOP((#40,#41,#45,#44));\n\
         #51=IFCPOLYLOOP((#41,#42,#46,#45));\n\
         #52=IFCPOLYLOOP((#42,#43,#47,#46));\n\
         #53=IFCPOLYLOOP((#43,#40,#44,#47));\n\
         #54=IFCFACEOUTERBOUND(#48,.T.);\n\
         #55=IFCFACEOUTERBOUND(#49,.T.);\n\
         #56=IFCFACEOUTERBOUND(#50,.T.);\n\
         #57=IFCFACEOUTERBOUND(#51,.T.);\n\
         #58=IFCFACEOUTERBOUND(#52,.T.);\n\
         #59=IFCFACEOUTERBOUND(#53,.T.);\n\
         #60=IFCFACE((#54));\n\
         #61=IFCFACE((#55));\n\
         #62=IFCFACE((#56));\n\
         #63=IFCFACE((#57));\n\
         #64=IFCFACE((#58));\n\
         #65=IFCFACE((#59));\n\
         #66=IFCCONNECTEDFACESET((#60,#61,#62,#63,#64,#65));\n\
         #67=IFCFACEBASEDSURFACEMODEL((#66));\n\
         #68=IFCSHAPEREPRESENTATION(#6,'Body','SurfaceModel',(#67));\n\
         #69=IFCPRODUCTDEFINITIONSHAPE($,$,(#68));\n\
         #70=IFCBUILDINGELEMENTPROXY('0NormaCoreNpn0000070',$,'Поверхностная-Модель',$,$,#32,#69,$,.ELEMENT.);\n\
         #80=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.25);\n\
         #81=IFCDIRECTION((0.2,0.,0.98));\n\
         #82=IFCEXTRUDEDAREASOLID(#80,$,#81,3.);\n\
         #83=IFCSHAPEREPRESENTATION(#6,'Body-FallBack','SweptSolid',(#82));\n\
         #84=IFCPRODUCTDEFINITIONSHAPE($,$,(#83));\n\
         #90=IFCCOLUMN('0NormaCoreNpn0000090',$,'Колонна-Body-FallBack',$,$,#32,#84,$,.COLUMN.);\n\
         #91=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreNpn0000091',$,$,$,(#38,#70,#90),#16);\n",
    );
    let meta = make_shard_meta(
        "KR_NonPlanarAndFallback",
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

    // Проверка 1: `IfcIShapeProfileDef` со скруглениями.
    let i_beam = find_entry_by_step(&bundle.tlas, 38)?;
    assert_eq!(i_beam.quality, GeometryQuality::Approximate);
    let TlasPartKind::Mesh {
        chord_error_m: i_beam_err,
        ..
    } = bundle.tlas.parts_of(i_beam)[0].kind
    else {
        return Err(fail(
            "двутавр IfcIShapeProfileDef обязан быть Tier B (Mesh)",
        ));
    };
    assert!(
        i_beam_err >= COMPLEX_CURVE_CHORD_ERROR_M,
        "IfcIShapeProfileDef со скруглениями обязан иметь chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {i_beam_err}"
    );

    // Проверка 2: `IfcFaceBasedSurfaceModel`.
    let surface_elem = find_entry_by_step(&bundle.tlas, 70)?;
    assert_eq!(surface_elem.quality, GeometryQuality::Approximate);
    let TlasPartKind::Mesh {
        chord_error_m: surf_err,
        ..
    } = bundle.tlas.parts_of(surface_elem)[0].kind
    else {
        return Err(fail("IfcFaceBasedSurfaceModel обязан быть Tier B (Mesh)"));
    };
    assert!(
        surf_err >= COMPLEX_CURVE_CHORD_ERROR_M,
        "IfcFaceBasedSurfaceModel обязан иметь chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {surf_err}"
    );

    // Проверка 3: представление `Body-FallBack` без `Body` на `IfcCircleProfileDef`.
    let fallback_col = find_entry_by_step(&bundle.tlas, 90)?;
    assert_eq!(fallback_col.quality, GeometryQuality::Approximate);
    let TlasPartKind::Mesh {
        chord_error_m: fb_err,
        ..
    } = bundle.tlas.parts_of(fallback_col)[0].kind
    else {
        return Err(fail(
            "наклонная колонна в Body-FallBack обязана быть Tier B (Mesh)",
        ));
    };
    let expected_circle_err = circle_chord_error(0.25, 36);
    assert!(
        fb_err > 0.0 && fb_err >= expected_circle_err - 1e-12,
        "Body-FallBack на IfcCircleProfileDef обязан иметь chord_error_m >= {expected_circle_err}, получено {fb_err}"
    );
    Ok(())
}

/// Проверяет, что два шарда (`VK` и `OV`) с одинаковым `STEP #122` для `IfcSystem` получают
/// непересекающиеся федеративные `SystemId`, и стыкующиеся в одной точке трубы НЕ соединяются.
#[test]
fn multishard_federation_assigns_disjoint_system_ids_for_same_step_id() -> TestResult {
    let build_pipe_shard = |x0: f64, x1: f64, tag: &str| -> String {
        build_minimal_ifc(
            DEFAULT_METRE_UNITS,
            &format!(
                "#30=IFCCARTESIANPOINT((0.,0.,1.));\n\
                 #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
                 #32=IFCLOCALPLACEMENT(#15,#31);\n\
                 #33=IFCCARTESIANPOINT(({x0:.3},0.,0.));\n\
                 #34=IFCCARTESIANPOINT(({x1:.3},0.,0.));\n\
                 #35=IFCPOLYLINE((#33,#34));\n\
                 #36=IFCSWEPTDISKSOLID(#35,0.05,$,$,$);\n\
                 #37=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#36));\n\
                 #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
                 #39=IFCPIPESEGMENT('0NormaCore{tag}0000039',$,'Труба-{tag}',$,$,#32,#38,$,.NOTDEFINED.);\n\
                 #122=IFCSYSTEM('0NormaCore{tag}0000122',$,'Система-{tag}',$,$);\n\
                 #123=IFCRELASSIGNSTOGROUP('0NormaCore{tag}0000123',$,$,$,(#39),$,#122);\n\
                 #124=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCore{tag}0000124',$,$,$,(#39),#16);\n"
            ),
        )
    };
    let vk_ifc = build_pipe_shard(0.0, 2.0, "VK01");
    let ov_ifc = build_pipe_shard(2.0, 4.0, "OV01");

    let mut federation = ModelFederation::new("vk-ov-disjoint", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let cfg = IngestConfig::default();

    let vk_meta = make_shard_meta(
        "VK",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let ov_meta = make_shard_meta(
        "OV",
        FederationDiscipline::Hvac,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let vk_out = run_ingest_shared(
        vk_ifc.as_bytes(),
        &vk_meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;
    let ov_out = run_ingest_shared(
        ov_ifc.as_bytes(),
        &ov_meta,
        &mut federation,
        &mut blas_store,
        &cfg,
    )?;
    assert_eq!(vk_out.port_endpoints.len(), 2);
    assert_eq!(ov_out.port_endpoints.len(), 2);

    // Проверяем точный мировой контакт торцов в точке `(2.0, 0.0, 1.0)`.
    let contact_pt = DVec3::new(2.0, 0.0, 1.0);
    assert!(
        vk_out
            .port_endpoints
            .iter()
            .any(|ep| (ep.position - contact_pt).length() <= 1e-6),
        "труба VK обязана иметь торец в точке контакта (2, 0, 1)"
    );
    assert!(
        ov_out
            .port_endpoints
            .iter()
            .any(|ep| (ep.position - contact_pt).length() <= 1e-6),
        "труба OV обязана иметь торец в точке контакта (2, 0, 1)"
    );

    let mut port_topo = PortTopology::default();
    port_topo.push_shard_topology(
        &vk_out.port_edges,
        &vk_out.aggregate_pairs,
        vk_out.port_endpoints.clone(),
    )?;
    port_topo.push_shard_topology(
        &ov_out.port_edges,
        &ov_out.aggregate_pairs,
        ov_out.port_endpoints.clone(),
    )?;
    port_topo.finalize_endpoint_index();

    let tlas = TlasTable::from_shards(vec![vk_out, ov_out])?;
    let vk_pipe = tlas
        .entry(EntityId(0))
        .ok_or_else(|| fail("не найдена труба VK"))?;
    let ov_pipe = tlas
        .entry(EntityId(1))
        .ok_or_else(|| fail("не найдена труба OV"))?;

    assert!(vk_pipe.system_id.is_some());
    assert!(ov_pipe.system_id.is_some());
    assert_ne!(
        vk_pipe.system_id, ov_pipe.system_id,
        "системы с одинаковым STEP #122 в разных шардах обязаны иметь разные федеративные SystemId"
    );
    assert_eq!(vk_pipe.system_id, Some(SystemId(1)));
    assert_eq!(ov_pipe.system_id, Some(SystemId((1 << 16) | 1)));

    let mut ov_targets = RoaringBitmap::new();
    ov_targets.insert(ov_pipe.entity_id.0);
    let mut vk_targets = RoaringBitmap::new();
    vk_targets.insert(vk_pipe.entity_id.0);
    assert!(!port_topo.are_connected(vk_pipe.entity_id, ov_pipe.entity_id));
    assert!(
        !port_topo.is_connected_to_any(vk_pipe.entity_id, &ov_targets, 4),
        "трубы из разных систем VK и OV не должны соединяться даже при точном контакте торцов"
    );
    assert!(!port_topo.is_connected_to_any(ov_pipe.entity_id, &vk_targets, 4));
    Ok(())
}

/// Проверяет, что два прямоугольных `IfcDuctSegment` (`0.4 × 0.2 м`, длина `2.0 м`) встык попадают
/// в Tier A `Cuboid`, генерируют по 2 `PortEndpoint` вдоль продольной оси и соединяются в `PortTopology`.
#[test]
fn rectangular_tier_a_duct_generates_port_endpoints_for_geometric_fallback() -> TestResult {
    // Воздуховоды экструдированы вдоль локальной оси Z, повёрнутой в мировую ось +X (`Axis=(1,0,0)`):
    // 1-й сегмент: `x ∈ [0, 2]`, 2-й сегмент: `x ∈ [2, 4]`, `y = 0`, `z = 2.5`.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCDIRECTION((1.,0.,0.));\n\
         #31=IFCDIRECTION((0.,0.,1.));\n\
         #32=IFCCARTESIANPOINT((0.,0.,2.5));\n\
         #33=IFCAXIS2PLACEMENT3D(#32,#30,#31);\n\
         #34=IFCLOCALPLACEMENT(#15,#33);\n\
         #35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.2);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,2.0);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #39=IFCDUCTSEGMENT('0NormaCoreDct0000039',$,'Воздуховод-1',$,$,#34,#38,$,.RIGIDSEGMENT.);\n\
         #42=IFCCARTESIANPOINT((2.,0.,2.5));\n\
         #43=IFCAXIS2PLACEMENT3D(#42,#30,#31);\n\
         #44=IFCLOCALPLACEMENT(#15,#43);\n\
         #45=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.2);\n\
         #46=IFCEXTRUDEDAREASOLID(#45,$,#7,2.0);\n\
         #47=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#46));\n\
         #48=IFCPRODUCTDEFINITIONSHAPE($,$,(#47));\n\
         #49=IFCDUCTSEGMENT('0NormaCoreDct0000049',$,'Воздуховод-2',$,$,#44,#48,$,.RIGIDSEGMENT.);\n\
         #50=IFCSYSTEM('0NormaCoreDct0000050',$,'Приток-П1',$,$);\n\
         #51=IFCRELASSIGNSTOGROUP('0NormaCoreDct0000051',$,$,$,(#39,#49),$,#50);\n\
         #52=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreDct0000052',$,$,$,(#39,#49),#16);\n",
    );
    let meta = make_shard_meta(
        "OV_RectDucts",
        FederationDiscipline::Hvac,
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
    assert_eq!(bundle.output.diagnostics.tier_a_count, 2);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 0);
    assert_eq!(bundle.output.port_edges, Vec::<(EntityId, EntityId)>::new());

    let duct1 = find_entry_by_step(&bundle.tlas, 39)?;
    let duct2 = find_entry_by_step(&bundle.tlas, 49)?;
    for (label, duct) in [("Воздуховод-1", duct1), ("Воздуховод-2", duct2)] {
        assert_eq!(duct.kind, GeoElementKind::Duct);
        assert_eq!(duct.quality, GeometryQuality::Exact);
        let parts = bundle.tlas.parts_of(duct);
        assert_eq!(parts.len(), 1);
        let TlasPartKind::Analytic(prim) = parts[0].kind else {
            return Err(fail(format!("{label} обязан быть Tier A")));
        };
        assert!(
            prim.as_cuboid().is_some(),
            "{label} обязан классифицироваться как AnalyticPrimitive::Cuboid"
        );
        let eps: Vec<_> = bundle
            .output
            .port_endpoints
            .iter()
            .filter(|ep| ep.entity_id == duct.entity_id)
            .collect();
        assert_eq!(
            eps.len(),
            2,
            "{label} обязан сгенерировать ровно 2 PortEndpoint"
        );
        for ep in eps {
            let ax = ep
                .axis
                .ok_or_else(|| fail(format!("у торца {label} отсутствует ось")))?;
            assert!(
                ax.x.abs() > 0.999,
                "ось торца {label} обязана быть направлена вдоль продольной оси X, получено {ax:?}"
            );
        }
    }

    let mut topo = PortTopology::default();
    topo.ingest_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints,
    )?;
    assert!(
        topo.are_connected(duct1.entity_id, duct2.entity_id),
        "прямоугольные воздуховоды Tier A встык обязаны соединиться геометрическим fallback"
    );
    assert!(topo.are_connected(duct2.entity_id, duct1.entity_id));
    Ok(())
}

/// Проверяет таксономию `is_ingestible_product` и `classify_geo_kind` (плюс сквозной инжест)
/// для арматуры/оборудования, сборочных элементов и отсеиваемых типов `IFC`.
#[test]
fn valve_and_building_element_part_ingested_via_ifc_taxonomy() -> TestResult {
    let terminal_types = [
        "IfcValve",
        "IfcElectricDistributionBoard",
        "IfcPump",
        "IfcFan",
    ];
    for name in terminal_types {
        assert!(
            is_ingestible_product(name),
            "{name} обязан приниматься is_ingestible_product"
        );
        assert_eq!(
            classify_geo_kind(name),
            GeoElementKind::Terminal,
            "{name} обязан классифицироваться как GeoElementKind::Terminal"
        );
    }
    for name in ["IfcBuildingElementPart", "IfcElementAssembly"] {
        assert!(
            is_ingestible_product(name),
            "{name} обязан приниматься is_ingestible_product"
        );
        assert_eq!(classify_geo_kind(name), GeoElementKind::Other);
    }
    for rejected in [
        "IfcWallType",
        "IfcDistributionPort",
        "IfcVirtualElement",
        "IfcProjectionElement",
    ] {
        assert!(
            !is_ingestible_product(rejected),
            "{rejected} обязан отклоняться is_ingestible_product"
        );
    }

    // Короткий сквозной инжест со всеми 6 принимаемыми и 2 отсеиваемыми элементами.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,0.4);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n\
         #33=IFCPRODUCTDEFINITIONSHAPE($,$,(#32));\n\
         #40=IFCVALVE('0NormaCoreTax0000040',$,'Клапан',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #41=IFCELECTRICDISTRIBUTIONBOARD('0NormaCoreTax0000041',$,'Электрощит',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #42=IFCPUMP('0NormaCoreTax0000042',$,'Насос',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #43=IFCFAN('0NormaCoreTax0000043',$,'Вентилятор',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #44=IFCBUILDINGELEMENTPART('0NormaCoreTax0000044',$,'Деталь',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #45=IFCELEMENTASSEMBLY('0NormaCoreTax0000045',$,'Сборка',$,$,#15,#33,$,.NOTDEFINED.,.NOTDEFINED.);\n\
         #46=IFCVIRTUALELEMENT('0NormaCoreTax0000046',$,'Виртуальный',$,$,#15,#33,$);\n\
         #47=IFCPROJECTIONELEMENT('0NormaCoreTax0000047',$,'Выступ',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #48=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreTax0000048',$,$,$,(#40,#41,#42,#43,#44,#45,#46,#47),#16);\n",
    );
    let meta = make_shard_meta(
        "MEP_Taxonomy",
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
    assert_eq!(
        bundle.tlas.len(),
        6,
        "в TLAS обязаны попасть ровно 6 принимаемых продуктов, без IfcVirtualElement и IfcProjectionElement"
    );
    for step_id in [40u32, 41, 42, 43] {
        assert_eq!(
            find_entry_by_step(&bundle.tlas, step_id)?.kind,
            GeoElementKind::Terminal
        );
    }
    for step_id in [44u32, 45] {
        assert_eq!(
            find_entry_by_step(&bundle.tlas, step_id)?.kind,
            GeoElementKind::Other
        );
    }
    assert!(find_entry_by_step(&bundle.tlas, 46).is_err());
    assert!(find_entry_by_step(&bundle.tlas, 47).is_err());
    Ok(())
}

/// Проверяет, что превышение `IngestConfig::max_shard_parts` возвращает `GeoError::BudgetExceeded`
/// и оставляет `ModelFederation` полностью неизменной (`shards().is_empty()`).
#[test]
fn max_shard_parts_exceeded_returns_budget_exceeded_without_mutating_federation() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let mut federation = ModelFederation::new("max-parts-budget", DVec3::ZERO)?;
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta = make_shard_meta(
        "AR_PartsLimit",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let cfg = IngestConfig {
        max_shard_parts: 1,
        ..IngestConfig::default()
    };

    let res = run_ingest_shared(&raw_bytes, &meta, &mut federation, &mut blas_store, &cfg);
    assert!(
        matches!(res, Err(GeoError::BudgetExceeded(_))),
        "превышение max_shard_parts обязано вернуть Err(GeoError::BudgetExceeded(_)), получено {res:?}"
    );
    assert!(
        federation.shards().is_empty(),
        "после BudgetExceeded по max_shard_parts федерация не должна регистрировать шард"
    );
    assert_eq!(federation.total_entities(), 0);
    Ok(())
}

/// Проверяет защиту от CPU-DoS в `capture_brep`: на 11-уровневом ветвящемся DAG `IfcMappedItem`
/// на `IfcAdvancedBrep` при `max_brep_bytes_remaining = 64` вызов `try_extract_tier_a_and_meta`
/// завершается мгновенно, возвращает `refine_source: None` и списывает `brep_bytes_used == 64`.
#[test]
fn capture_brep_cpu_dos_budget_depletes_and_attempts_once_per_product() -> TestResult {
    let mut dag_body = String::from(
        "#41=IFCCARTESIANPOINT((0.,0.,1.));\n\
         #42=IFCCARTESIANPOINT((4.,0.,1.));\n\
         #43=IFCCARTESIANPOINT((4.,4.,1.));\n\
         #44=IFCCARTESIANPOINT((0.,4.,1.));\n\
         #45=IFCAXIS2PLACEMENT3D(#41,$,$);\n\
         #46=IFCPLANE(#45);\n\
         #47=IFCPOLYLOOP((#41,#42,#43,#44));\n\
         #48=IFCFACEOUTERBOUND(#47,.T.);\n\
         #49=IFCADVANCEDFACE((#48),#46,.T.);\n\
         #50=IFCCLOSEDSHELL((#49));\n\
         #51=IFCADVANCEDBREP(#50);\n\
         #52=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedBrep',(#51));\n\
         #53=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n",
    );
    let mut prev_rep = 52u32;
    for level in 0u32..11 {
        let base = 100 + level * 10;
        let map_id = base;
        let item_a = base + 1;
        let item_b = base + 2;
        let rep_id = base + 3;
        let _ = write!(
            dag_body,
            "#{map_id}=IFCREPRESENTATIONMAP(#5,#{prev_rep});\n\
             #{item_a}=IFCMAPPEDITEM(#{map_id},#53);\n\
             #{item_b}=IFCMAPPEDITEM(#{map_id},#53);\n\
             #{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#{item_a},#{item_b}));\n"
        );
        prev_rep = rep_id;
    }
    let _ = write!(
        dag_body,
        "#900=IFCPRODUCTDEFINITIONSHAPE($,$,(#{prev_rep}));\n\
         #901=IFCSLAB('0NormaCoreBds0000901',$,'Brep-DAG-11-Уровней',$,$,#15,#900,$,.NOTDEFINED.);\n"
    );
    let dag_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &dag_body);

    let res = run_analytic_extract_for_step(dag_ifc.as_bytes(), 901, false, true, 64)?;
    assert!(
        res.refine_source.is_none(),
        "при бюджете 64 байта RawBrepStep не может быть захвачен"
    );
    assert_eq!(
        res.brep_bytes_used, 64,
        "при BudgetExceeded внутри extract_minimal_step_subgraph обязан списываться весь доступный бюджет 64 байта"
    );
    assert!(res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M);
    Ok(())
}

/// Проверяет, что агрегат-родитель (`IfcStair` без геометрии, без `IfcRelContainedInSpatialStructure`
/// и без `ObjectPlacement`) на двухэтажном здании пересчитывает `storey` на Этаж 2 по Z-центру марша.
#[test]
fn aggregate_parent_z_fallback_updates_storey() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCoreZfb0000025',$,'Этаж 2',$,$,$,$,$,.ELEMENT.,6.);\n\
         #26=IFCRELAGGREGATES('0NormaCoreZfb0000026',$,$,$,#14,(#25));\n\
         #40=IFCSTAIR('0NormaCoreZfb0000040',$,'Лестница-БезРазмещения',$,$,$,$,$,.NOTDEFINED.);\n\
         #41=IFCCARTESIANPOINT((2.,2.,6.5));\n\
         #42=IFCAXIS2PLACEMENT3D(#41,$,$);\n\
         #43=IFCLOCALPLACEMENT(#15,#42);\n\
         #44=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.4,1.2);\n\
         #45=IFCEXTRUDEDAREASOLID(#44,$,#7,0.2);\n\
         #46=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#45));\n\
         #47=IFCPRODUCTDEFINITIONSHAPE($,$,(#46));\n\
         #48=IFCSTAIRFLIGHT('0NormaCoreZfb0000048',$,'Марш-На-6.5м',$,$,#43,#47,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #49=IFCRELAGGREGATES('0NormaCoreZfb0000049',$,$,$,#40,(#48));\n",
    );
    let meta = make_shard_meta(
        "AR_AggZFallback",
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
    let storeys = bundle.tlas.storeys().storeys();
    assert_eq!(storeys.len(), 2);
    let lower_storey = storeys[0].id;
    let upper_storey = storeys[1].id;
    assert_ne!(lower_storey, upper_storey);

    let stair = find_entry_by_step(&bundle.tlas, 40)?;
    let flight = find_entry_by_step(&bundle.tlas, 48)?;
    assert_eq!(stair.quality, GeometryQuality::Exact);
    assert_eq!(stair.part_count, 1);
    assert_eq!(
        flight.storey, upper_storey,
        "марш на z = 6.5 м обязан попасть на Этаж 2"
    );
    assert_eq!(
        stair.storey, upper_storey,
        "после resolve_aggregates_bottom_up родитель IfcStair обязан пересчитать storey на Этаж 2, а не StoreyId(0)"
    );
    assert_ne!(stair.storey, StoreyId(0));
    Ok(())
}

// ============================================================================
// Группа 10: Регрессионные тесты по замечаниям Волны 3 (5 тестов)
// ============================================================================

/// Проверяет, что `IfcWall` с собственным `Representation` и сломанным проёмом (`own_rep_failed`)
/// сохраняет статус `GeometryQuality::Failed` и `part_count == 0`, даже если агрегирует валидный
/// `IfcBuildingElementPart` через `IfcRelAggregates` (не перезаписывается дочерней частью).
#[test]
fn aggregate_parent_with_failed_own_representation_keeps_failed_status() -> TestResult {
    // Стена `#37` с собственным прямоугольным телом `#34` и сломанным проёмом `#47`
    // (висячий профиль `#999` вызывает `failed_opening_events > 0` и `own_rep_failed = true`),
    // при этом `#37` агрегирует валидную дочернюю часть `IfcBuildingElementPart` `#55`.
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((5.,4.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,6.,0.2);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCWALL('0NormaCoreW3a0000037',$,'Стена-СбойСвоегоRep',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #40=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
         #42=IFCLOCALPLACEMENT(#32,#41);\n\
         #44=IFCEXTRUDEDAREASOLID(#999,$,#7,2.1);\n\
         #45=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#44));\n\
         #46=IFCPRODUCTDEFINITIONSHAPE($,$,(#45));\n\
         #47=IFCOPENINGELEMENT('0NormaCoreW3a0000047',$,'Проём-БитыйПрофиль',$,$,#42,#46,$,.NOTDEFINED.);\n\
         #48=IFCRELVOIDSELEMENT('0NormaCoreW3a0000048',$,$,$,#37,#47);\n\
         #51=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,6.,0.1);\n\
         #52=IFCEXTRUDEDAREASOLID(#51,$,#7,3.);\n\
         #53=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#52));\n\
         #54=IFCPRODUCTDEFINITIONSHAPE($,$,(#53));\n\
         #55=IFCBUILDINGELEMENTPART('0NormaCoreW3a0000055',$,'Слой-Валидный',$,$,#32,#54,$,.NOTDEFINED.);\n\
         #56=IFCRELAGGREGATES('0NormaCoreW3a0000056',$,$,$,#37,(#55));\n\
         #57=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreW3a0000057',$,$,$,(#37),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_OwnRepFailedAgg",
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

    let child_part = find_entry_by_step(&bundle.tlas, 55)?;
    assert_eq!(
        child_part.quality,
        GeometryQuality::Exact,
        "валидная дочерняя часть IfcBuildingElementPart обязана быть GeometryQuality::Exact"
    );
    assert!(
        child_part.part_count >= 1,
        "валидная дочерняя часть обязана иметь part_count >= 1, получено {}",
        child_part.part_count
    );

    let parent_wall = find_entry_by_step(&bundle.tlas, 37)?;
    assert_eq!(
        parent_wall.quality,
        GeometryQuality::Failed,
        "родительская IfcWall со сломанным собственным представлением обязана остаться GeometryQuality::Failed"
    );
    assert_eq!(
        parent_wall.part_count, 0,
        "родительская IfcWall со сбоем собственного представления не должна заимствовать части детей"
    );
    assert!(
        bundle.output.diagnostics.failed_count >= 1,
        "ожидался diagnostics.failed_count >= 1, получено: {:?}",
        bundle.output.diagnostics
    );
    assert!(
        bundle.output.diagnostics.failed_opening_events > 0,
        "ожидался diagnostics.failed_opening_events > 0, получено: {:?}",
        bundle.output.diagnostics
    );
    Ok(())
}

/// Проверяет анти-OOM защиту от избыточного числа `IfcShapeRepresentation` (`> MAX_REPS_PER_PRODUCT`):
/// (а) напрямую на `IfcWall` — `try_extract_tier_a_and_meta` возвращает `Err(GeoError::BudgetExceeded(_))`,
///     а `ingest_ifc_shard` помечает стену `Failed` с `part_count == 0`;
/// (б) на проёме `IfcOpeningElement` — проём останавливается ДО `run_product_mesh_scope`,
///     стена получает `Failed` с `part_count == 0` и `diagnostics.failed_count >= 1`.
#[test]
fn anti_oom_quadratic_shape_representations_and_opening_bomb_rejected() -> TestResult {
    let over_limit_count = MAX_REPS_PER_PRODUCT + 5;

    // Генерирует `count` сущностей `IfcShapeRepresentation`, ссылающихся на `item_step_id`,
    // и возвращает `(строки STEP-определений, список ссылок "#id1,#id2,...")`.
    let build_rep_bomb =
        |start_id: u32, count: usize, item_step_id: u32| -> TestResult<(String, String)> {
            let mut defs = String::new();
            let mut refs = String::new();
            for idx in 0..count {
                let rep_id = start_id + u32::try_from(idx)?;
                let _ = writeln!(
                    defs,
                    "#{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#{item_step_id}));"
                );
                if idx > 0 {
                    refs.push(',');
                }
                let _ = write!(refs, "#{rep_id}");
            }
            Ok((defs, refs))
        };

    // (а) OOM-бомба прямо в `IfcProductDefinitionShape.Representations` стены `#37`.
    let (wall_rep_lines, wall_rep_list) = build_rep_bomb(100, over_limit_count, 34)?;
    let wall_bomb_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        &format!(
            "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
             #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
             #32=IFCLOCALPLACEMENT(#15,#31);\n\
             #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
             #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
             {wall_rep_lines}\
             #36=IFCPRODUCTDEFINITIONSHAPE($,$,({wall_rep_list}));\n\
             #37=IFCWALL('0NormaCoreOom0000037',$,'Стена-РепБомба',$,$,#32,#36,$,.NOTDEFINED.);\n\
             #38=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreOom0000038',$,$,$,(#37),#16);\n"
        ),
    );
    let wall_bytes = wall_bomb_ifc.as_bytes();
    let mut decoder = EntityDecoder::new(wall_bytes);
    let rels = scan_ifc_relations(wall_bytes)?;
    let router = GeometryRouter::from_config(RouterConfig {
        unit_scale: 1.0,
        rtc_offset: (0.0, 0.0, 0.0),
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    let &(start, end) = rels
        .entity_spans
        .get(&37)
        .ok_or_else(|| fail("отсутствует стена #37 в entity_spans"))?;
    let wall_entity = decoder
        .decode_at_uncached(start, end)
        .map_err(|err| fail(format!("ошибка декодирования стены #37: {err}")))?;
    let ctx = AnalyticExtractContext {
        has_voids: false,
        rtc: DVec3::ZERO,
        chord_segments: 36,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        content: wall_bytes,
        project_id: rels.project_id,
        spans: &rels.entity_spans,
    };
    let extract_res = try_extract_tier_a_and_meta(&wall_entity, &mut decoder, &router, &ctx);
    assert!(
        matches!(extract_res, Err(GeoError::BudgetExceeded(_))),
        "превышение MAX_REPS_PER_PRODUCT ({over_limit_count}) обязано вернуть Err(GeoError::BudgetExceeded(_)), получено: {extract_res:?}"
    );

    let wall_meta = make_shard_meta(
        "AR_WallRepBomb",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let wall_bundle = ingest_single_bundle(
        wall_bytes,
        DVec3::ZERO,
        &wall_meta,
        &IngestConfig::default(),
    )?;
    let wall_entry = find_entry_by_step(&wall_bundle.tlas, 37)?;
    assert_eq!(
        wall_entry.quality,
        GeometryQuality::Failed,
        "стена с 69 представлениями обязана получить GeometryQuality::Failed"
    );
    assert_eq!(wall_entry.part_count, 0);
    assert!(wall_bundle.output.diagnostics.failed_count >= 1);
    assert_eq!(wall_bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(wall_bundle.output.diagnostics.tier_b_count, 0);

    // (б) Нормальная стена `#37` + проём `#47` с `MAX_REPS_PER_PRODUCT + 5` представлениями.
    let (open_rep_lines, open_rep_list) = build_rep_bomb(200, over_limit_count, 44)?;
    let opening_bomb_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        &format!(
            "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
             #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
             #32=IFCLOCALPLACEMENT(#15,#31);\n\
             #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,6.,0.2);\n\
             #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
             #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
             #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
             #37=IFCWALL('0NormaCoreOpb0000037',$,'Стена-Нормальная',$,$,#32,#36,$,.NOTDEFINED.);\n\
             #40=IFCCARTESIANPOINT((0.,0.,0.));\n\
             #41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
             #42=IFCLOCALPLACEMENT(#32,#41);\n\
             #43=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.4);\n\
             #44=IFCEXTRUDEDAREASOLID(#43,$,#7,2.1);\n\
             {open_rep_lines}\
             #46=IFCPRODUCTDEFINITIONSHAPE($,$,({open_rep_list}));\n\
             #47=IFCOPENINGELEMENT('0NormaCoreOpb0000047',$,'Проём-РепБомба',$,$,#42,#46,$,.NOTDEFINED.);\n\
             #48=IFCRELVOIDSELEMENT('0NormaCoreOpb0000048',$,$,$,#37,#47);\n\
             #49=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreOpb0000049',$,$,$,(#37),#16);\n"
        ),
    );
    let open_meta = make_shard_meta(
        "AR_OpeningRepBomb",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let open_bundle = ingest_single_bundle(
        opening_bomb_ifc.as_bytes(),
        DVec3::ZERO,
        &open_meta,
        &IngestConfig::default(),
    )?;
    let hosted_wall = find_entry_by_step(&open_bundle.tlas, 37)?;
    let bomb_opening = find_entry_by_step(&open_bundle.tlas, 47)?;
    assert_eq!(
        hosted_wall.quality,
        GeometryQuality::Failed,
        "стена с OOM-бомбой в проёме обязана получить GeometryQuality::Failed"
    );
    assert_eq!(hosted_wall.part_count, 0);
    assert_eq!(bomb_opening.quality, GeometryQuality::Failed);
    assert_eq!(bomb_opening.part_count, 0);
    assert!(open_bundle.output.diagnostics.failed_count >= 1);
    assert_eq!(
        open_bundle.output.diagnostics.failed_opening_events, 0,
        "OOM-бомба в проёме обязана останавливаться в max_voids_chord_error ДО run_product_mesh_scope"
    );
    assert_eq!(open_bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(open_bundle.output.diagnostics.tier_b_count, 0);
    Ok(())
}

/// Проверяет, что `IfcCsgSolid(IfcSphere R=2.0 м)` и `IfcRevolvedAreaSolid (R=3.0 м)` масштабируют
/// `chord_error_m` по фактическому размеру меша (кратно выше `COMPLEX_CURVE_CHORD_ERROR_M = 0.002`)
/// и захватывают `AnalyticRefineSource::RawBrepStep` в `refine_sources`.
#[test]
fn unbounded_curvature_scales_chord_error_with_actual_mesh_size() -> TestResult {
    // 1. `#37`: `IfcCsgSolid` со сферой `IfcSphere` радиуса `2.0 м`.
    // 2. `#54`: `IfcRevolvedAreaSolid` с внешним радиусом вращения `3.0 м` (профиль `x ∈ [1, 3]`, `y ∈ [-1, 1]`).
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCSPHERE(#5,2.0);\n\
         #34=IFCCSGSOLID(#33);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','CSG',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCBUILDINGELEMENTPROXY('0NormaCoreSph0000037',$,'Сфера-CSG-2м',$,$,#32,#36,$,.ELEMENT.);\n\
         #40=IFCCARTESIANPOINT((10.,0.,0.));\n\
         #41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
         #42=IFCLOCALPLACEMENT(#15,#41);\n\
         #43=IFCCARTESIANPOINT((1.,-1.));\n\
         #44=IFCCARTESIANPOINT((3.,-1.));\n\
         #45=IFCCARTESIANPOINT((3.,1.));\n\
         #46=IFCCARTESIANPOINT((1.,1.));\n\
         #47=IFCPOLYLINE((#43,#44,#45,#46,#43));\n\
         #48=IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,$,#47);\n\
         #49=IFCDIRECTION((0.,1.,0.));\n\
         #50=IFCAXIS1PLACEMENT(#4,#49);\n\
         #51=IFCREVOLVEDAREASOLID(#48,$,#50,6.283185307179586);\n\
         #52=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#51));\n\
         #53=IFCPRODUCTDEFINITIONSHAPE($,$,(#52));\n\
         #54=IFCCOLUMN('0NormaCoreRev0000054',$,'Тело-Вращения-3м',$,$,#42,#53,$,.NOTDEFINED.);\n\
         #55=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreCrv0000055',$,$,$,(#37,#54),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_UnboundedCurvature",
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
    assert_eq!(bundle.output.diagnostics.tier_b_count, 2);

    let min_expected_err = circle_chord_error(2.0, 24) - 1e-6;
    for (step_id, label, expected_token) in [
        (37u32, "IfcCsgSolid(IfcSphere R=2.0 м)", "IFCCSGSOLID("),
        (
            54u32,
            "IfcRevolvedAreaSolid (R=3.0 м)",
            "IFCREVOLVEDAREASOLID(",
        ),
    ] {
        let entry = find_entry_by_step(&bundle.tlas, step_id)?;
        assert_eq!(
            entry.quality,
            GeometryQuality::Approximate,
            "{label} обязан иметь GeometryQuality::Approximate"
        );
        let parts = bundle.tlas.parts_of(entry);
        assert_eq!(parts.len(), 1, "{label} обязан иметь 1 меш-часть");
        let TlasPartKind::Mesh { chord_error_m, .. } = parts[0].kind else {
            return Err(fail(format!("{label} обязан быть Tier B (Mesh)")));
        };
        assert!(
            chord_error_m >= min_expected_err,
            "{label}: chord_error_m ({chord_error_m}) обязан быть >= circle_chord_error(2.0, 24) ({min_expected_err})"
        );
        assert!(
            chord_error_m > COMPLEX_CURVE_CHORD_ERROR_M * 5.0,
            "{label}: chord_error_m ({chord_error_m}) обязан кратно превышать фиксированные 2 мм ({COMPLEX_CURVE_CHORD_ERROR_M})"
        );

        let refine = bundle.tlas.refine_source_of_part(entry, 0).ok_or_else(|| {
            fail(format!(
                "{label} обязан сохранить RawBrepStep в refine_sources"
            ))
        })?;
        let AnalyticRefineSource::RawBrepStep {
            step_id: captured_id,
            minimal_ifc_bytes,
            ..
        } = refine.as_ref()
        else {
            return Err(fail(format!(
                "{label}: ожидался AnalyticRefineSource::RawBrepStep"
            )));
        };
        assert_eq!(*captured_id, step_id);
        let sub_text = std::str::from_utf8(minimal_ifc_bytes.as_ref())?;
        assert!(
            sub_text.contains(expected_token),
            "{label}: в захваченном STEP-подграфе отсутствует токен {expected_token}"
        );
    }
    Ok(())
}

/// Проверяет распознавание подтипов `IfcSystem`: `IfcDistributionCircuit` назначает единый
/// `SystemId` двум прямоугольным кабельным лоткам `IfcCableCarrierSegment` встык (с генерацией
/// `PortEndpoint` и соединением в `PortTopology`), а `IfcBuiltSystem` распознаётся в `scan_ifc_relations`.
#[test]
fn distribution_circuit_and_built_system_assigned_system_id() -> TestResult {
    // Два прямоугольных кабельных лотка встык (`x ∈ [0, 2]` и `x ∈ [2, 4]`, без явных портов),
    // привязанные к ЭОМ-цепи `IfcDistributionCircuit` `#50` через `IfcRelAssignsToGroup` `#51`.
    let circuit_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCDIRECTION((1.,0.,0.));\n\
         #31=IFCDIRECTION((0.,0.,1.));\n\
         #32=IFCCARTESIANPOINT((0.,0.,2.8));\n\
         #33=IFCAXIS2PLACEMENT3D(#32,#30,#31);\n\
         #34=IFCLOCALPLACEMENT(#15,#33);\n\
         #35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.3,0.1);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,2.0);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #39=IFCCABLECARRIERSEGMENT('0NormaCoreEom0000039',$,'Лоток-1',$,$,#34,#38,$,.CABLETRAYSEGMENT.);\n\
         #42=IFCCARTESIANPOINT((2.,0.,2.8));\n\
         #43=IFCAXIS2PLACEMENT3D(#42,#30,#31);\n\
         #44=IFCLOCALPLACEMENT(#15,#43);\n\
         #45=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.3,0.1);\n\
         #46=IFCEXTRUDEDAREASOLID(#45,$,#7,2.0);\n\
         #47=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#46));\n\
         #48=IFCPRODUCTDEFINITIONSHAPE($,$,(#47));\n\
         #49=IFCCABLECARRIERSEGMENT('0NormaCoreEom0000049',$,'Лоток-2',$,$,#44,#48,$,.CABLETRAYSEGMENT.);\n\
         #50=IFCDISTRIBUTIONCIRCUIT('0NormaCoreEom0000050',$,'Группа-ЩО-1',$,$,'Освещение',.ELECTRICAL.);\n\
         #51=IFCRELASSIGNSTOGROUP('0NormaCoreEom0000051',$,$,$,(#39,#49),$,#50);\n\
         #52=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreEom0000052',$,$,$,(#39,#49),#16);\n",
    );
    let meta = make_shard_meta(
        "EOM_CableTrays",
        FederationDiscipline::Electrical,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        circuit_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 2);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 0);
    assert!(
        bundle.output.port_edges.is_empty(),
        "у лотков нет явных портов — связь обязана строиться через PortEndpoint"
    );

    let tray1 = find_entry_by_step(&bundle.tlas, 39)?;
    let tray2 = find_entry_by_step(&bundle.tlas, 49)?;
    assert_eq!(tray1.kind, GeoElementKind::CableTray);
    assert_eq!(tray2.kind, GeoElementKind::CableTray);
    assert!(
        tray1.system_id.is_some(),
        "лоток #39 из IfcDistributionCircuit обязан получить Some(SystemId(_))"
    );
    assert_eq!(
        tray1.system_id, tray2.system_id,
        "оба лотка из одного IfcDistributionCircuit обязаны получить одинаковый SystemId"
    );

    for (label, tray) in [("Лоток-1", tray1), ("Лоток-2", tray2)] {
        let eps: Vec<_> = bundle
            .output
            .port_endpoints
            .iter()
            .filter(|ep| ep.entity_id == tray.entity_id)
            .collect();
        assert_eq!(
            eps.len(),
            2,
            "{label} обязан сгенерировать ровно 2 PortEndpoint"
        );
        for ep in eps {
            assert_eq!(ep.system_id, tray.system_id);
        }
    }

    let mut topo = PortTopology::default();
    topo.ingest_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints,
    )?;
    assert!(
        topo.are_connected(tray1.entity_id, tray2.entity_id),
        "кабельные лотки одной цепи IfcDistributionCircuit встык обязаны соединиться в PortTopology"
    );
    assert!(topo.are_connected(tray2.entity_id, tray1.entity_id));

    // Отдельная проверка `scan_ifc_relations` на `IfcBuiltSystem` (`IFC4X3`).
    let built_sys_ifc = build_minimal_ifc_with_schema(
        "IFC4X3_ADD2",
        DEFAULT_METRE_UNITS,
        "#60=IFCBUILTSYSTEM('0NormaCoreBsy0000060',$,'Система-Фасада',$,$,.FENESTRATION.,$);\n\
         #65=IFCWALL('0NormaCoreBsy0000065',$,'Стена-Фасада',$,$,#15,$,$,.NOTDEFINED.);\n\
         #66=IFCRELASSIGNSTOGROUP('0NormaCoreBsy0000066',$,$,$,(#65),$,#60);\n",
    );
    let rels = scan_ifc_relations(built_sys_ifc.as_bytes())?;
    assert_eq!(
        rels.system_of_product.get(&65),
        Some(&SystemId(60)),
        "IfcBuiltSystem #60 обязан распознаваться как подтип IfcSystem и назначаться элементу #65"
    );
    Ok(())
}

/// Проверяет, что `IfcPolygonalBoundedHalfSpace` с не-`IfcPolyline` границей (`IfcIndexedPolyCurve`
/// с дугой и `IfcCompositeCurve` с дугой `IfcCircle`) в `IfcBooleanClippingResult` выставляет
/// `has_unbounded_curvature == true` и `chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M`,
/// тогда как плоскогранная граница `IfcPolyline` оставляет `has_unbounded_curvature == false` и `0.0`.
#[test]
fn polygonal_bounded_half_space_with_arc_is_approximate_not_exact() -> TestResult {
    let build_clipped_wall_ifc = |boundary_defs: &str, boundary_id: u32| -> String {
        build_minimal_ifc(
            DEFAULT_METRE_UNITS,
            &format!(
                "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
                 #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
                 #32=IFCLOCALPLACEMENT(#15,#31);\n\
                 #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.3);\n\
                 #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
                 #35=IFCCARTESIANPOINT((0.,0.,1.5));\n\
                 #36=IFCAXIS2PLACEMENT3D(#35,#7,$);\n\
                 #37=IFCPLANE(#36);\n\
                 {boundary_defs}\
                 #52=IFCPOLYGONALBOUNDEDHALFSPACE(#37,.T.,#5,#{boundary_id});\n\
                 #53=IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,#34,#52);\n\
                 #54=IFCSHAPEREPRESENTATION(#6,'Body','Clipping',(#53));\n\
                 #55=IFCPRODUCTDEFINITIONSHAPE($,$,(#54));\n\
                 #56=IFCWALL('0NormaCorePbh0000056',$,'Стена-Подрезка-Полупространство',$,$,#32,#55,$,.NOTDEFINED.);\n"
            ),
        )
    };

    // 1. Граница `IfcIndexedPolyCurve` с дуговым сегментом `IFCARCINDEX`.
    let indexed_arc_ifc = build_clipped_wall_ifc(
        "#50=IFCCARTESIANPOINTLIST2D(((0.,0.),(2.,0.),(2.,2.),(0.,2.)));\n\
         #51=IFCINDEXEDPOLYCURVE(#50,(IFCLINEINDEX((1,2)),IFCARCINDEX((2,3,4)),IFCLINEINDEX((4,1))),.F.);\n",
        51,
    );
    let indexed_res =
        run_analytic_extract_for_step(indexed_arc_ifc.as_bytes(), 56, false, false, 0)?;
    assert_eq!(indexed_res.tier_a_parts.len(), 0);
    assert!(
        indexed_res.has_unbounded_curvature,
        "IfcPolygonalBoundedHalfSpace с IfcIndexedPolyCurve обязан выставлять has_unbounded_curvature = true"
    );
    assert!(
        indexed_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "IfcPolygonalBoundedHalfSpace с IfcIndexedPolyCurve обязан иметь chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {}",
        indexed_res.chord_error_m
    );

    // 2. Граница `IfcCompositeCurve` с дугой окружности `IfcCircle`.
    let composite_arc_ifc = build_clipped_wall_ifc(
        "#48=IFCCIRCLE(#5,1.5);\n\
         #49=IFCTRIMMEDCURVE(#48,(IFCPARAMETERVALUE(0.)),(IFCPARAMETERVALUE(3.141592653589793)),.T.,.PARAMETER.);\n\
         #50=IFCCOMPOSITECURVESEGMENT(.CONTINUOUS.,.T.,#49);\n\
         #51=IFCCOMPOSITECURVE((#50),.F.);\n",
        51,
    );
    let composite_res =
        run_analytic_extract_for_step(composite_arc_ifc.as_bytes(), 56, false, false, 0)?;
    assert_eq!(composite_res.tier_a_parts.len(), 0);
    assert!(
        composite_res.has_unbounded_curvature,
        "IfcPolygonalBoundedHalfSpace с IfcCompositeCurve обязан выставлять has_unbounded_curvature = true"
    );
    assert!(
        composite_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "IfcPolygonalBoundedHalfSpace с IfcCompositeCurve обязан иметь chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {}",
        composite_res.chord_error_m
    );

    // 3. Контроль: чисто прямолинейная граница `IfcPolyline` не помечается криволинейной.
    let polyline_ifc = build_clipped_wall_ifc(
        "#47=IFCCARTESIANPOINT((0.,0.));\n\
         #48=IFCCARTESIANPOINT((2.,0.));\n\
         #49=IFCCARTESIANPOINT((2.,2.));\n\
         #50=IFCCARTESIANPOINT((0.,2.));\n\
         #51=IFCPOLYLINE((#47,#48,#49,#50,#47));\n",
        51,
    );
    let polyline_res = run_analytic_extract_for_step(polyline_ifc.as_bytes(), 56, false, false, 0)?;
    assert_eq!(polyline_res.tier_a_parts.len(), 0);
    assert!(
        !polyline_res.has_unbounded_curvature,
        "чистый IfcPolyline в IfcPolygonalBoundedHalfSpace не должен выставлять has_unbounded_curvature"
    );
    assert_near(
        polyline_res.chord_error_m,
        0.0,
        1e-12,
        "chord_error_m для плоскогранного IfcPolygonalBoundedHalfSpace с IfcPolyline",
    );
    Ok(())
}

// ============================================================================
// Группа 11: Регрессионные тесты финальной волны (5 тестов)
// ============================================================================

/// Проверяет, что частично-дефектный `IfcFacetedBrep` (6 валидных граней куба + 7-я грань
/// с висячей ссылкой на несуществующий `#999`) не отравляет общий `ItemDedupCache`:
/// оба `IfcWall` (как с двумя идентичными экземплярами `IfcClosedShell`, так и с общим
/// `IfcFacetedBrep`) получают `GeometryQuality::Failed` и `part_count == 0`.
#[test]
fn shared_defective_faceted_brep_does_not_poison_dedup_cache() -> TestResult {
    // Дописывает в `out` экземпляр `IfcFacetedBrep` на базе `base..=base+28`:
    // 6 валидных граней единичного куба + 7-я дефектная грань `IFCFACE((#999))`.
    let append_defective_cube_brep = |out: &mut String, base: u32| -> u32 {
        let p0 = base;
        let p1 = base + 1;
        let p2 = base + 2;
        let p3 = base + 3;
        let p4 = base + 4;
        let p5 = base + 5;
        let p6 = base + 6;
        let p7 = base + 7;
        let l0 = base + 8;
        let l1 = base + 9;
        let l2 = base + 10;
        let l3 = base + 11;
        let l4 = base + 12;
        let l5 = base + 13;
        let b0 = base + 14;
        let b1 = base + 15;
        let b2 = base + 16;
        let b3 = base + 17;
        let b4 = base + 18;
        let b5 = base + 19;
        let f0 = base + 20;
        let f1 = base + 21;
        let f2 = base + 22;
        let f3 = base + 23;
        let f4 = base + 24;
        let f5 = base + 25;
        let f_bad = base + 26;
        let shell = base + 27;
        let brep = base + 28;
        let _ = write!(
            out,
            "#{p0}=IFCCARTESIANPOINT((0.,0.,0.));\n\
             #{p1}=IFCCARTESIANPOINT((1.,0.,0.));\n\
             #{p2}=IFCCARTESIANPOINT((1.,1.,0.));\n\
             #{p3}=IFCCARTESIANPOINT((0.,1.,0.));\n\
             #{p4}=IFCCARTESIANPOINT((0.,0.,1.));\n\
             #{p5}=IFCCARTESIANPOINT((1.,0.,1.));\n\
             #{p6}=IFCCARTESIANPOINT((1.,1.,1.));\n\
             #{p7}=IFCCARTESIANPOINT((0.,1.,1.));\n\
             #{l0}=IFCPOLYLOOP((#{p0},#{p3},#{p2},#{p1}));\n\
             #{l1}=IFCPOLYLOOP((#{p4},#{p5},#{p6},#{p7}));\n\
             #{l2}=IFCPOLYLOOP((#{p0},#{p1},#{p5},#{p4}));\n\
             #{l3}=IFCPOLYLOOP((#{p1},#{p2},#{p6},#{p5}));\n\
             #{l4}=IFCPOLYLOOP((#{p2},#{p3},#{p7},#{p6}));\n\
             #{l5}=IFCPOLYLOOP((#{p3},#{p0},#{p4},#{p7}));\n\
             #{b0}=IFCFACEOUTERBOUND(#{l0},.T.);\n\
             #{b1}=IFCFACEOUTERBOUND(#{l1},.T.);\n\
             #{b2}=IFCFACEOUTERBOUND(#{l2},.T.);\n\
             #{b3}=IFCFACEOUTERBOUND(#{l3},.T.);\n\
             #{b4}=IFCFACEOUTERBOUND(#{l4},.T.);\n\
             #{b5}=IFCFACEOUTERBOUND(#{l5},.T.);\n\
             #{f0}=IFCFACE((#{b0}));\n\
             #{f1}=IFCFACE((#{b1}));\n\
             #{f2}=IFCFACE((#{b2}));\n\
             #{f3}=IFCFACE((#{b3}));\n\
             #{f4}=IFCFACE((#{b4}));\n\
             #{f5}=IFCFACE((#{b5}));\n\
             #{f_bad}=IFCFACE((#999));\n\
             #{shell}=IFCCLOSEDSHELL((#{f0},#{f1},#{f2},#{f3},#{f4},#{f5},#{f_bad}));\n\
             #{brep}=IFCFACETEDBREP(#{shell});\n"
        );
        brep
    };

    // Случай 1: два отдельных `IfcWall` с двумя идентичными экземплярами `IfcClosedShell`/`IfcFacetedBrep`.
    let mut dup_body = String::new();
    let brep_a = append_defective_cube_brep(&mut dup_body, 100);
    let brep_b = append_defective_cube_brep(&mut dup_body, 200);
    let _ = write!(
        dup_body,
        "#301=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #302=IFCAXIS2PLACEMENT3D(#301,$,$);\n\
         #303=IFCLOCALPLACEMENT(#15,#302);\n\
         #304=IFCSHAPEREPRESENTATION(#6,'Body','Brep',(#{brep_a}));\n\
         #305=IFCPRODUCTDEFINITIONSHAPE($,$,(#304));\n\
         #300=IFCWALL('0NormaCoreDdp0000300',$,'Стена-ДефектBrep-1',$,$,#303,#305,$,.NOTDEFINED.);\n\
         #311=IFCCARTESIANPOINT((4.,0.,0.));\n\
         #312=IFCAXIS2PLACEMENT3D(#311,$,$);\n\
         #313=IFCLOCALPLACEMENT(#15,#312);\n\
         #314=IFCSHAPEREPRESENTATION(#6,'Body','Brep',(#{brep_b}));\n\
         #315=IFCPRODUCTDEFINITIONSHAPE($,$,(#314));\n\
         #310=IFCWALL('0NormaCoreDdp0000310',$,'Стена-ДефектBrep-2',$,$,#313,#315,$,.NOTDEFINED.);\n\
         #320=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreDdp0000320',$,$,$,(#300,#310),#16);\n"
    );
    let dup_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &dup_body);

    // Случай 2: два отдельных `IfcWall`, ссылающихся на один общий частично-дефектный `IfcFacetedBrep`.
    let mut shared_body = String::new();
    let brep_shared = append_defective_cube_brep(&mut shared_body, 100);
    let _ = write!(
        shared_body,
        "#301=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #302=IFCAXIS2PLACEMENT3D(#301,$,$);\n\
         #303=IFCLOCALPLACEMENT(#15,#302);\n\
         #304=IFCSHAPEREPRESENTATION(#6,'Body','Brep',(#{brep_shared}));\n\
         #305=IFCPRODUCTDEFINITIONSHAPE($,$,(#304));\n\
         #300=IFCWALL('0NormaCoreShb0000300',$,'Стена-ОбщийBrep-1',$,$,#303,#305,$,.NOTDEFINED.);\n\
         #311=IFCCARTESIANPOINT((4.,0.,0.));\n\
         #312=IFCAXIS2PLACEMENT3D(#311,$,$);\n\
         #313=IFCLOCALPLACEMENT(#15,#312);\n\
         #314=IFCSHAPEREPRESENTATION(#6,'Body','Brep',(#{brep_shared}));\n\
         #315=IFCPRODUCTDEFINITIONSHAPE($,$,(#314));\n\
         #310=IFCWALL('0NormaCoreShb0000310',$,'Стена-ОбщийBrep-2',$,$,#313,#315,$,.NOTDEFINED.);\n\
         #320=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreShb0000320',$,$,$,(#300,#310),#16);\n"
    );
    let shared_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &shared_body);

    for (label, shard_name, ifc_text) in [
        (
            "два одинаковых IfcClosedShell",
            "AR_DedupTwoShells",
            dup_ifc,
        ),
        (
            "общий частично-дефектный IfcFacetedBrep",
            "AR_DedupSharedBrep",
            shared_ifc,
        ),
    ] {
        let meta = make_shard_meta(
            shard_name,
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

        let wall_1 = find_entry_by_step(&bundle.tlas, 300)?;
        let wall_2 = find_entry_by_step(&bundle.tlas, 310)?;
        assert_eq!(
            wall_1.quality,
            GeometryQuality::Failed,
            "{label}: первый IfcWall обязан получить GeometryQuality::Failed"
        );
        assert_eq!(
            wall_1.part_count, 0,
            "{label}: первый IfcWall обязан иметь part_count == 0"
        );
        assert_eq!(
            wall_2.quality,
            GeometryQuality::Failed,
            "{label}: второй IfcWall не должен получать CacheAdmission::Hit и тихий Exact"
        );
        assert_eq!(
            wall_2.part_count, 0,
            "{label}: второй IfcWall обязан иметь part_count == 0"
        );
        assert_eq!(
            bundle.output.diagnostics.failed_count, 2,
            "{label}: оба IfcWall обязаны учитываться в failed_count"
        );
        assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
        assert_eq!(bundle.output.diagnostics.tier_b_count, 0);
        assert!(
            bundle.output.diagnostics.csg_failure_events >= 2,
            "{label}: оба IfcWall обязаны заново зафиксировать сбой грани (csg_failure_events >= 2), получено {}",
            bundle.output.diagnostics.csg_failure_events
        );
    }
    Ok(())
}

/// Проверяет 3-уровневый агрегат `IfcElementAssembly -> IfcStair -> IfcStairFlight`:
/// подъём частей снизу вверх, транзитивные пары в `PortTopology` (`grandparent–grandchild`)
/// и отсутствие ложных самоколлизий в `ClashMatrix` при `ignore_aggregates: true`.
#[test]
fn three_level_aggregate_excludes_grandparent_grandchild_self_clash() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCELEMENTASSEMBLY('0NormaCore3lv0000030',$,'Сборка-Лестницы',$,$,#15,$,$,$,.NOTDEFINED.);\n\
         #31=IFCSTAIR('0NormaCore3lv0000031',$,'Лестница-3Ур',$,$,#15,$,$,.NOTDEFINED.);\n\
         #32=IFCCARTESIANPOINT((1.,2.,0.));\n\
         #33=IFCAXIS2PLACEMENT3D(#32,$,$);\n\
         #34=IFCLOCALPLACEMENT(#15,#33);\n\
         #35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.4,1.2);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,0.2);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #39=IFCSTAIRFLIGHT('0NormaCore3lv0000039',$,'Марш-3Ур',$,$,#34,#38,$,10,9,0.15,0.3,.STRAIGHT.);\n\
         #40=IFCRELAGGREGATES('0NormaCore3lv0000040',$,$,$,#30,(#31));\n\
         #41=IFCRELAGGREGATES('0NormaCore3lv0000041',$,$,$,#31,(#39));\n\
         #42=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCore3lv0000042',$,$,$,(#30),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_ThreeLevelAgg",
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
    assert_eq!(bundle.tlas.len(), 3);

    let assembly = find_entry_by_step(&bundle.tlas, 30)?;
    let stair = find_entry_by_step(&bundle.tlas, 31)?;
    let flight = find_entry_by_step(&bundle.tlas, 39)?;

    // (а) Все три уровня агрегации имеют `part_count == 1` и совпадающий `aabb`.
    for (label, entry) in [
        ("IfcElementAssembly", assembly),
        ("IfcStair", stair),
        ("IfcStairFlight", flight),
    ] {
        assert_eq!(
            entry.quality,
            GeometryQuality::Exact,
            "{label} обязан иметь GeometryQuality::Exact"
        );
        assert_eq!(
            entry.part_count, 1,
            "{label} обязан иметь part_count == 1, получено {}",
            entry.part_count
        );
    }
    assert_aabb_near(
        &assembly.aabb,
        flight.aabb.min(),
        flight.aabb.max(),
        1e-9,
        "aabb IfcElementAssembly относительно IfcStairFlight",
    );
    assert_aabb_near(
        &stair.aabb,
        flight.aabb.min(),
        flight.aabb.max(),
        1e-9,
        "aabb IfcStair относительно IfcStairFlight",
    );

    // (б) Собираем `SpatialIndex` и `PortTopology` через `push_shard_topology` + `finalize_endpoint_index`.
    let spatial = SpatialIndex::build(&bundle.tlas)?;
    let mut port_topo = PortTopology::default();
    port_topo.push_shard_topology(
        &bundle.output.port_edges,
        &bundle.output.aggregate_pairs,
        bundle.output.port_endpoints.clone(),
    )?;
    port_topo.finalize_endpoint_index();

    assert!(
        port_topo.is_aggregate_pair(assembly.entity_id, flight.entity_id),
        "транзитивная пара (assembly, flight) обязана быть зарегистрирована в PortTopology"
    );
    assert!(
        port_topo.is_aggregate_pair(assembly.entity_id, stair.entity_id),
        "прямая пара (assembly, stair) обязана быть зарегистрирована в PortTopology"
    );
    assert!(
        port_topo.is_aggregate_pair(stair.entity_id, flight.entity_id),
        "прямая пара (stair, flight) обязана быть зарегистрирована в PortTopology"
    );

    // (в) `ClashMatrix` с `ignore_aggregates: true` возвращает 0 ложных самоколлизий.
    let all_entities =
        SelectionSet::from_entities(bundle.tlas.entries().iter().map(|entry| entry.entity_id));
    let mut filtered_matrix = ClashMatrix::new(30.0)?;
    filtered_matrix.add_rule(ClashRule {
        name: "Все элементы (исключить агрегаты)".to_owned(),
        set_a: all_entities.clone(),
        set_b: all_entities.clone(),
        expansion_m: 0.0,
        finish_allowance_m: 0.0,
        ignore_connected_ports: false,
        ignore_aggregates: true,
        same_system_only: false,
    })?;
    let filtered_pairs =
        filtered_matrix.collect_candidate_pairs(&bundle.tlas, &spatial, &port_topo)?;
    assert!(
        filtered_pairs.is_empty(),
        "ClashMatrix с ignore_aggregates: true обязан вернуть 0 пар, получено: {filtered_pairs:?}"
    );

    // Контроль: при `ignore_aggregates: false` те же совпадающие `aabb` образуют ровно 3 пары.
    let mut unfiltered_matrix = ClashMatrix::new(30.0)?;
    unfiltered_matrix.add_rule(ClashRule {
        name: "Все элементы (без фильтра агрегатов)".to_owned(),
        set_a: all_entities.clone(),
        set_b: all_entities,
        expansion_m: 0.0,
        finish_allowance_m: 0.0,
        ignore_connected_ports: false,
        ignore_aggregates: false,
        same_system_only: false,
    })?;
    let unfiltered_pairs =
        unfiltered_matrix.collect_candidate_pairs(&bundle.tlas, &spatial, &port_topo)?;
    assert_eq!(
        unfiltered_pairs.len(),
        3,
        "без ignore_aggregates три совпадающих по AABB уровня обязаны дать 3 пары"
    );
    Ok(())
}

/// Проверяет:
/// (а) `IfcHalfSpaceSolid` с неплоской `BaseSurface = IfcCylindricalSurface` внутри
///     `IfcBooleanClippingResult` выставляет `has_unbounded_curvature == true` и
///     `chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M`;
/// (б) `IfcExtrudedAreaSolid` с `IfcCircleHollowProfileDef (R = 0.20 м, t = 0.02 м)` при
///     `capture_brep: true` сохраняет точную `chord_error_m == circle_chord_error(0.20, 36)`
///     (`has_unbounded_curvature == false`) и захватывает `Some(AnalyticRefineSource::RawBrepStep)`.
#[test]
fn non_planar_half_space_and_hollow_profile_brep_capture() -> TestResult {
    // (а) `IfcHalfSpaceSolid` с цилиндрической базовой поверхностью `IfcCylindricalSurface`.
    let cyl_half_space_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.3);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCCARTESIANPOINT((0.,0.,1.5));\n\
         #36=IFCAXIS2PLACEMENT3D(#35,#7,$);\n\
         #37=IFCCYLINDRICALSURFACE(#36,1.5);\n\
         #38=IFCHALFSPACESOLID(#37,.T.);\n\
         #39=IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,#34,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','Clipping',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCWALL('0NormaCoreCyl0000042',$,'Стена-Цилиндр-Полупространство',$,$,#32,#41,$,.NOTDEFINED.);\n",
    );
    let cyl_res =
        run_analytic_extract_for_step(cyl_half_space_ifc.as_bytes(), 42, false, true, 65_536)?;
    assert!(
        cyl_res.tier_a_parts.is_empty(),
        "IfcBooleanClippingResult с IfcCylindricalSurface не должен давать Tier A"
    );
    assert!(
        cyl_res.has_unbounded_curvature,
        "IfcHalfSpaceSolid с BaseSurface = IfcCylindricalSurface обязан выставлять has_unbounded_curvature = true"
    );
    assert!(
        cyl_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "IfcHalfSpaceSolid с IfcCylindricalSurface обязан иметь chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {}",
        cyl_res.chord_error_m
    );

    // (б) `IfcExtrudedAreaSolid` с полым круглым профилем `IfcCircleHollowProfileDef (R = 0.20, t = 0.02)`.
    let hollow_profile_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCIRCLEHOLLOWPROFILEDEF(.AREA.,$,$,0.20,0.02);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.0);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCCOLUMN('0NormaCoreHlw0000037',$,'Колонна-Труба-Полая',$,$,#32,#36,$,.COLUMN.);\n",
    );
    let hollow_res =
        run_analytic_extract_for_step(hollow_profile_ifc.as_bytes(), 37, false, true, 65_536)?;
    let expected_chord = circle_chord_error(0.20, 36);
    assert!(
        hollow_res.tier_a_parts.is_empty(),
        "полый профиль IfcCircleHollowProfileDef не должен упрощаться в сплошной Tier A Cylinder"
    );
    assert!(
        !hollow_res.has_unbounded_curvature,
        "IfcCircleHollowProfileDef с известным радиусом 0.20 м не должен выставлять has_unbounded_curvature"
    );
    assert_near(
        hollow_res.chord_error_m,
        expected_chord,
        1e-15,
        "точная chord_error_m для IfcCircleHollowProfileDef (R = 0.20 м, 36 сегментов)",
    );
    let Some(AnalyticRefineSource::RawBrepStep {
        step_id,
        minimal_ifc_bytes,
        ..
    }) = hollow_res.refine_source
    else {
        return Err(fail(
            "IfcCircleHollowProfileDef при capture_brep: true обязан захватывать Some(AnalyticRefineSource::RawBrepStep)",
        ));
    };
    assert_eq!(step_id, 37);
    assert!(hollow_res.brep_bytes_used > 0);
    assert_eq!(hollow_res.brep_bytes_used, minimal_ifc_bytes.len());
    let sub_text = std::str::from_utf8(&minimal_ifc_bytes)?;
    assert!(
        sub_text.contains("IFCCIRCLEHOLLOWPROFILEDEF("),
        "в захваченном STEP-подграфе отсутствует IFCCIRCLEHOLLOWPROFILEDEF("
    );
    Ok(())
}

/// Проверяет Fail-Closed валидацию `IfcBuildingStorey`:
/// (а) переполнение `Elevation = 1.E999` -> `Err(GeoError::InvalidGeometry(_))` без мутации `ModelFederation`;
/// (б) явно заданный битый `ObjectPlacement = #9999` при валидном `Elevation` ->
///     `Err(GeoError::InvalidGeometry(_))` без тихого отката к `Elevation` и без мутации `ModelFederation`.
#[test]
fn invalid_storey_elevation_and_placement_fail_closed() -> TestResult {
    // (а) Переполнение `REAL` в `IfcBuildingStorey.Elevation`.
    let overflow_elev_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCoreElv0000025',$,'Этаж-Переполнение',$,$,$,$,$,.ELEMENT.,1.E999);\n\
         #26=IFCRELAGGREGATES('0NormaCoreElv0000026',$,$,$,#14,(#25));\n",
    );
    let mut fed_elev = ModelFederation::new("storey-overflow-fed", DVec3::ZERO)?;
    let snap_elev = fed_elev.clone();
    let mut blas_elev = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta_elev = make_shard_meta(
        "AR_StoreyOverflowElev",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let res_elev = run_ingest_shared(
        overflow_elev_ifc.as_bytes(),
        &meta_elev,
        &mut fed_elev,
        &mut blas_elev,
        &IngestConfig::default(),
    );
    assert!(
        matches!(res_elev, Err(GeoError::InvalidGeometry(_))),
        "Elevation = 1.E999 обязан возвращать Err(GeoError::InvalidGeometry(_)), получено: {res_elev:?}"
    );
    assert_eq!(
        fed_elev, snap_elev,
        "при ошибке Elevation федерация не должна мутироваться"
    );
    assert_eq!(fed_elev.shards(), []);

    // (б) Явно заданный битый `ObjectPlacement = #9999` при валидном `Elevation = 3.0`.
    let broken_placement_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCorePlc0000025',$,'Этаж-БитыйPlacement',$,$,#9999,$,$,.ELEMENT.,3.0);\n\
         #26=IFCRELAGGREGATES('0NormaCorePlc0000026',$,$,$,#14,(#25));\n",
    );
    let mut fed_place = ModelFederation::new("storey-broken-placement-fed", DVec3::ZERO)?;
    let snap_place = fed_place.clone();
    let mut blas_place = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta_place = make_shard_meta(
        "AR_StoreyBrokenPlacement",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let res_place = run_ingest_shared(
        broken_placement_ifc.as_bytes(),
        &meta_place,
        &mut fed_place,
        &mut blas_place,
        &IngestConfig::default(),
    );
    assert!(
        matches!(res_place, Err(GeoError::InvalidGeometry(_))),
        "битый ObjectPlacement = #9999 обязан возвращать Err(GeoError::InvalidGeometry(_)) без отката к Elevation, получено: {res_place:?}"
    );
    assert_eq!(
        fed_place, snap_place,
        "при битом ObjectPlacement этажа федерация не должна мутироваться"
    );
    assert_eq!(fed_place.shards(), []);
    Ok(())
}

/// Проверяет соблюдение бюджета обхода `MAX_ANALYTIC_WALK_NODES` на бинарном DAG
/// `IfcBooleanResult` глубины 11 поверх `IfcMappedItem` со списком несуществующих `#id`
/// (`2_048` и `5_000` висячих ссылок): `try_extract_tier_a_and_meta` завершается мгновенно
/// (`< 200 мс`) и Fail-Closed (`tier_a_parts.is_empty()`, `refine_source.is_none()`,
/// `has_unbounded_curvature == true`, `chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M`).
#[test]
fn boolean_dag_with_dangling_mapped_ids_respects_walk_budget() -> TestResult {
    for dangling_count in [2_048u32, 5_000u32] {
        // Формируем список из `dangling_count` несуществующих `#id` внутри `IfcShapeRepresentation` карты.
        let mut dangling_refs = String::with_capacity(usize::try_from(dangling_count)? * 8);
        for idx in 0..dangling_count {
            if idx > 0 {
                dangling_refs.push(',');
            }
            let missing_id = 900_000 + idx;
            let _ = write!(dangling_refs, "#{missing_id}");
        }

        let mut body = format!(
            "#49=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n\
             #50=IFCMAPPEDITEM(#51,#49);\n\
             #51=IFCREPRESENTATIONMAP(#5,#52);\n\
             #52=IFCSHAPEREPRESENTATION(#6,'Body','Brep',({dangling_refs}));\n"
        );
        // Строим 11 уровней бинарного DAG `IfcBooleanResult` (`2^11 = 2_048` путей к `#50`).
        let mut prev_id = 50u32;
        for level in 0u32..11 {
            let bool_id = 100 + level;
            let _ = writeln!(
                body,
                "#{bool_id}=IFCBOOLEANRESULT(.UNION.,#{prev_id},#{prev_id});"
            );
            prev_id = bool_id;
        }
        let _ = write!(
            body,
            "#900=IFCSHAPEREPRESENTATION(#6,'Body','CSG',(#{prev_id}));\n\
             #901=IFCPRODUCTDEFINITIONSHAPE($,$,(#900));\n\
             #902=IFCWALL('0NormaCoreBdg0000902',$,'Стена-БулевDAG-ВисячиеID',$,$,#15,#901,$,.NOTDEFINED.);\n"
        );
        let dag_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &body);
        let raw_bytes = dag_ifc.as_bytes();

        let rels = scan_ifc_relations(raw_bytes)?;
        let idx_arc: Arc<EntityIndex> =
            Arc::new(rels.entity_spans.iter().map(|(&k, &v)| (k, v)).collect());
        let mut decoder = EntityDecoder::with_arc_index(raw_bytes, idx_arc);
        let router = GeometryRouter::from_config(RouterConfig {
            unit_scale: 1.0,
            rtc_offset: (0.0, 0.0, 0.0),
            local_frame: Some(true),
            ..RouterConfig::default()
        });
        let &(start, end) = rels
            .entity_spans
            .get(&902)
            .ok_or_else(|| fail("отсутствует продукт #902 в entity_spans"))?;
        let product = decoder
            .decode_at_uncached(start, end)
            .map_err(|err| fail(format!("ошибка декодирования продукта #902: {err}")))?;
        let ctx = AnalyticExtractContext {
            has_voids: false,
            rtc: DVec3::ZERO,
            chord_segments: 36,
            capture_brep: true,
            max_brep_bytes_remaining: 65_536,
            content: raw_bytes,
            project_id: rels.project_id,
            spans: &rels.entity_spans,
        };

        let started = Instant::now();
        let extracted = try_extract_tier_a_and_meta(&product, &mut decoder, &router, &ctx)?;
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_millis(200),
            "обход DAG глубины 11 с {dangling_count} висячими #id обязан завершиться < 200 мс, занял {elapsed:?}"
        );
        assert!(
            extracted.tier_a_parts.is_empty(),
            "DAG с {dangling_count} висячими #id не должен давать Tier A"
        );
        assert!(
            extracted.refine_source.is_none(),
            "DAG с {dangling_count} висячими #id не должен сохранять refine_source"
        );
        assert!(
            extracted.has_unbounded_curvature,
            "DAG с {dangling_count} висячими #id обязан срабатывать Fail-Closed с has_unbounded_curvature == true"
        );
        assert!(
            extracted.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
            "DAG с {dangling_count} висячими #id обязан иметь chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {}",
            extracted.chord_error_m
        );
    }
    Ok(())
}

// ============================================================================
// Группа 12: Регрессионные тесты RTC, OOM-DAG и Fail-Closed валидации (4 теста)
// ============================================================================

/// Проверяет отсутствие двойного вычитания `RTC` на `IfcWall` и `IfcSlab` с проёмами, когда
/// `IfcSite` стоит в `(0, 0, 0)`, а госкоординаты `(500_000, 6_000_000, 150)` заданы на
/// `IfcBuilding.ObjectPlacement`, и подтверждает фактические вырезы проёмов через `GWN`.
#[test]
fn voided_wall_and_slab_in_building_georef_no_double_rtc_subtraction() -> TestResult {
    let geo_origin = DVec3::new(500_000.0, 6_000_000.0, 150.0);
    let ifc_text = "\
ISO-10303-21;\n\
HEADER;\n\
FILE_DESCRIPTION(('ViewDefinition [ReferenceView_V1.2]'),'2;1');\n\
FILE_NAME('building-georef-voids.ifc','2026-01-01T00:00:00',('NormaCore'),('NormaCore'),\
'normacore-geo::tests','NormaCore','');\n\
FILE_SCHEMA(('IFC4'));\n\
ENDSEC;\n\
DATA;\n\
#1=IFCSIUNIT(*,.LENGTHUNIT.,$,.METRE.);\n\
#2=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);\n\
#3=IFCUNITASSIGNMENT((#1,#2));\n\
#4=IFCCARTESIANPOINT((0.,0.,0.));\n\
#5=IFCAXIS2PLACEMENT3D(#4,$,$);\n\
#6=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,#5,$);\n\
#7=IFCDIRECTION((0.,0.,1.));\n\
#8=IFCPROJECT('0NormaCoreBgr0000008',$,'Проект-Здание-Госкоорд',$,$,$,$,(#6),#3);\n\
#11=IFCLOCALPLACEMENT($,#5);\n\
#12=IFCSITE('0NormaCoreBgr0000012',$,'Участок-В-Нуле',$,$,#11,$,$,.ELEMENT.,$,$,$,$,$);\n\
#9=IFCCARTESIANPOINT((500000.,6000000.,150.));\n\
#10=IFCAXIS2PLACEMENT3D(#9,$,$);\n\
#13=IFCLOCALPLACEMENT(#11,#10);\n\
#14=IFCBUILDING('0NormaCoreBgr0000014',$,'Корпус-Госкоорд',$,$,#13,$,$,.ELEMENT.,$,$,$);\n\
#15=IFCLOCALPLACEMENT(#13,#5);\n\
#16=IFCBUILDINGSTOREY('0NormaCoreBgr0000016',$,'Этаж 1',$,$,#15,$,$,.ELEMENT.,0.);\n\
#21=IFCRELAGGREGATES('0NormaCoreBgr0000021',$,$,$,#8,(#12));\n\
#22=IFCRELAGGREGATES('0NormaCoreBgr0000022',$,$,$,#12,(#14));\n\
#23=IFCRELAGGREGATES('0NormaCoreBgr0000023',$,$,$,#14,(#16));\n\
#30=IFCCARTESIANPOINT((5.,4.,0.));\n\
#31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
#32=IFCLOCALPLACEMENT(#15,#31);\n\
#33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,8.,0.2);\n\
#34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
#35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
#37=IFCWALL('0NormaCoreBgr0000037',$,'Стена-С-Проёмом',$,$,#32,#36,$,.NOTDEFINED.);\n\
#40=IFCCARTESIANPOINT((0.,0.,0.));\n\
#41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
#42=IFCLOCALPLACEMENT(#32,#41);\n\
#43=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.4);\n\
#44=IFCEXTRUDEDAREASOLID(#43,$,#7,2.1);\n\
#45=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#44));\n\
#46=IFCPRODUCTDEFINITIONSHAPE($,$,(#45));\n\
#47=IFCOPENINGELEMENT('0NormaCoreBgr0000047',$,'Проём-Стены',$,$,#42,#46,$,.NOTDEFINED.);\n\
#48=IFCRELVOIDSELEMENT('0NormaCoreBgr0000048',$,$,$,#37,#47);\n\
#50=IFCCARTESIANPOINT((5.,5.,3.));\n\
#51=IFCAXIS2PLACEMENT3D(#50,$,$);\n\
#52=IFCLOCALPLACEMENT(#15,#51);\n\
#53=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,8.,6.);\n\
#54=IFCEXTRUDEDAREASOLID(#53,$,#7,0.3);\n\
#55=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#54));\n\
#56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));\n\
#57=IFCSLAB('0NormaCoreBgr0000057',$,'Плита-С-Проёмом',$,$,#52,#56,$,.FLOOR.);\n\
#60=IFCCARTESIANPOINT((0.,0.,-0.1));\n\
#61=IFCAXIS2PLACEMENT3D(#60,$,$);\n\
#62=IFCLOCALPLACEMENT(#52,#61);\n\
#63=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,2.,2.);\n\
#64=IFCEXTRUDEDAREASOLID(#63,$,#7,0.5);\n\
#65=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#64));\n\
#66=IFCPRODUCTDEFINITIONSHAPE($,$,(#65));\n\
#67=IFCOPENINGELEMENT('0NormaCoreBgr0000067',$,'Проём-Плиты',$,$,#62,#66,$,.NOTDEFINED.);\n\
#68=IFCRELVOIDSELEMENT('0NormaCoreBgr0000068',$,$,$,#57,#67);\n\
#70=IFCCARTESIANPOINT((0.,0.,0.));\n\
#71=IFCAXIS2PLACEMENT3D(#70,$,$);\n\
#72=IFCLOCALPLACEMENT(#42,#71);\n\
#73=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.06);\n\
#74=IFCEXTRUDEDAREASOLID(#73,$,#7,2.1);\n\
#75=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#74));\n\
#76=IFCPRODUCTDEFINITIONSHAPE($,$,(#75));\n\
#77=IFCDOOR('0NormaCoreBgr0000077',$,'Дверь-Контроль',$,$,#72,#76,$,2.1,1.,.DOOR.,.SINGLE_SWING_LEFT.,$);\n\
#78=IFCRELFILLSELEMENT('0NormaCoreBgr0000078',$,$,$,#47,#77);\n\
#80=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreBgr0000080',$,$,$,(#37,#57,#77),#16);\n\
ENDSEC;\n\
END-ISO-10303-21;\n";

    let meta = make_shard_meta(
        "AR_BuildingGeorefVoids",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        ifc_text.as_bytes(),
        geo_origin,
        &meta,
        &IngestConfig::default(),
    )?;

    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.failed_opening_events, 0);
    assert_eq!(bundle.output.diagnostics.csg_failure_events, 0);

    let wall = find_entry_by_step(&bundle.tlas, 37)?;
    let slab = find_entry_by_step(&bundle.tlas, 57)?;
    let door = find_entry_by_step(&bundle.tlas, 77)?;

    assert_eq!(wall.quality, GeometryQuality::Exact);
    assert_eq!(slab.quality, GeometryQuality::Exact);
    assert_eq!(door.quality, GeometryQuality::Exact);

    // Все три элемента обязаны лежать в локальных метрах `[0..10]` без улёта на `-geo_origin`.
    assert_aabb_near(
        &wall.aabb,
        DVec3::new(1.0, 3.9, 0.0),
        DVec3::new(9.0, 4.1, 3.0),
        1e-4,
        "aabb стены с проёмом при госкоординатах на IfcBuilding",
    );
    assert_aabb_near(
        &slab.aabb,
        DVec3::new(1.0, 2.0, 3.0),
        DVec3::new(9.0, 8.0, 3.3),
        1e-4,
        "aabb плиты с проёмом при госкоординатах на IfcBuilding",
    );
    assert_aabb_near(
        &door.aabb,
        DVec3::new(4.5, 3.97, 0.0),
        DVec3::new(5.5, 4.03, 2.1),
        1e-4,
        "aabb контрольной двери при госкоординатах на IfcBuilding",
    );

    // Проверка фактического выреза проёма в стене через `GWN`.
    let (wall_hole_gwn, wall_hole_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall,
        DVec3::new(5.0, 4.0, 1.05),
    )?;
    assert_near(wall_hole_gwn.abs(), 0.0, 0.05, "GWN в центре проёма стены");
    assert_eq!(wall_hole_class, GwnClass::Outside);

    let (wall_solid_gwn, wall_solid_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall,
        DVec3::new(2.0, 4.0, 1.5),
    )?;
    assert_near(wall_solid_gwn.abs(), 1.0, 0.05, "GWN в теле стены");
    assert_eq!(wall_solid_class, GwnClass::Inside);

    let (wall_lintel_gwn, wall_lintel_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        wall,
        DVec3::new(5.0, 4.0, 2.6),
    )?;
    assert_near(
        wall_lintel_gwn.abs(),
        1.0,
        0.05,
        "GWN в перемычке над проёмом стены",
    );
    assert_eq!(wall_lintel_class, GwnClass::Inside);

    // Проверка фактического сквозного вертикального выреза в плите через `GWN`.
    let (slab_hole_gwn, slab_hole_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        slab,
        DVec3::new(5.0, 5.0, 3.15),
    )?;
    assert_near(slab_hole_gwn.abs(), 0.0, 0.05, "GWN в центре проёма плиты");
    assert_eq!(slab_hole_class, GwnClass::Outside);

    let (slab_solid_gwn, slab_solid_class) = gwn_of_single_mesh_entry(
        &bundle.tlas,
        &bundle.blas_store,
        slab,
        DVec3::new(2.0, 3.0, 3.15),
    )?;
    assert_near(slab_solid_gwn.abs(), 1.0, 0.05, "GWN в теле плиты");
    assert_eq!(slab_solid_class, GwnClass::Inside);
    Ok(())
}

/// Проверяет, что `ExecutionAccount` останавливает 25-уровневый бинарный DAG `IfcMappedItem`
/// (`2^25 * 12 = 402M` треугольников) быстро и без OOM, переводя стену-бомбу в `Failed` с
/// `budget_refusal_events >= 1`, а последующая валидная колонна `IfcColumn` индексируется как `Exact`.
#[test]
fn execution_account_stops_25_level_mapped_item_dag_oom_bomb() -> TestResult {
    // Уровень 0: простой куб `IfcExtrudedAreaSolid` (12 треугольников) и 25 уровней удвоения `IfcMappedItem`.
    let mut body = String::from(
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.5,0.5);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,0.5);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n\
         #33=IFCCARTESIANPOINT((0.01,0.,0.));\n\
         #34=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n\
         #35=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#33,1.,$);\n",
    );
    let mut prev_rep = 32u32;
    for level in 0u32..25 {
        let base = 100 + level * 10;
        let map_id = base;
        let item_a = base + 1;
        let item_b = base + 2;
        let rep_id = base + 3;
        let _ = write!(
            body,
            "#{map_id}=IFCREPRESENTATIONMAP(#5,#{prev_rep});\n\
             #{item_a}=IFCMAPPEDITEM(#{map_id},#34);\n\
             #{item_b}=IFCMAPPEDITEM(#{map_id},#35);\n\
             #{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#{item_a},#{item_b}));\n"
        );
        prev_rep = rep_id;
    }
    // Сначала объявляем стену-бомбу `#901`, затем здоровый `IfcColumn` `#910`.
    let _ = write!(
        body,
        "#900=IFCPRODUCTDEFINITIONSHAPE($,$,(#{prev_rep}));\n\
         #901=IFCWALL('0NormaCoreBom0000901',$,'Стена-DAG-25-Бомба',$,$,#15,#900,$,.NOTDEFINED.);\n\
         #905=IFCCARTESIANPOINT((5.,5.,0.));\n\
         #906=IFCAXIS2PLACEMENT3D(#905,$,$);\n\
         #907=IFCLOCALPLACEMENT(#15,#906);\n\
         #908=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #909=IFCEXTRUDEDAREASOLID(#908,$,#7,3.);\n\
         #911=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#909));\n\
         #912=IFCPRODUCTDEFINITIONSHAPE($,$,(#911));\n\
         #910=IFCCOLUMN('0NormaCoreBom0000910',$,'Колонна-Валидная',$,$,#907,#912,$,.COLUMN.);\n\
         #915=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreBom0000915',$,$,$,(#901,#910),#16);\n"
    );
    let dag_bomb_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &body);
    let meta = make_shard_meta(
        "AR_Dag25OomBomb",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );

    let started = Instant::now();
    let bundle = ingest_single_bundle(
        dag_bomb_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(5),
        "инжест 25-уровневого DAG IfcMappedItem обязан завершиться < 5 с без OOM, занял {elapsed:?}"
    );

    let bomb_wall = find_entry_by_step(&bundle.tlas, 901)?;
    assert_eq!(
        bomb_wall.quality,
        GeometryQuality::Failed,
        "стена с 25-уровневым DAG IfcMappedItem обязана получить GeometryQuality::Failed"
    );
    assert_eq!(bomb_wall.part_count, 0);
    assert!(
        bundle.output.diagnostics.failed_count >= 1,
        "ожидался diagnostics.failed_count >= 1, получено {:?}",
        bundle.output.diagnostics
    );
    assert!(
        bundle.output.diagnostics.budget_refusal_events >= 1,
        "ExecutionAccount обязан зафиксировать budget_refusal_events >= 1, получено {:?}",
        bundle.output.diagnostics
    );

    let healthy_col = find_entry_by_step(&bundle.tlas, 910)?;
    assert_eq!(
        healthy_col.quality,
        GeometryQuality::Exact,
        "валидный IfcColumn после DAG-бомбы обязан проиндексироваться чисто как Exact"
    );
    assert_eq!(healthy_col.part_count, 1);
    assert_aabb_near(
        &healthy_col.aabb,
        DVec3::new(4.8, 4.8, 0.0),
        DVec3::new(5.2, 5.2, 3.0),
        1e-6,
        "aabb здоровой колонны после DAG-бомбы",
    );
    Ok(())
}

/// Проверяет Fail-Closed отказ на общем проёме `IfcOpeningElement`, привязанном через два
/// `IfcRelVoidsElement` к двум разным стенам `IfcWall`, без мутации `ModelFederation`.
#[test]
fn shared_opening_multi_host_rejected_fail_closed() -> TestResult {
    let shared_opening_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCWALL('0NormaCoreShv0000037',$,'Стена-Хозяин-1',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #40=IFCCARTESIANPOINT((0.,1.,0.));\n\
         #41=IFCAXIS2PLACEMENT3D(#40,$,$);\n\
         #42=IFCLOCALPLACEMENT(#15,#41);\n\
         #47=IFCWALL('0NormaCoreShv0000047',$,'Стена-Хозяин-2',$,$,#42,#36,$,.NOTDEFINED.);\n\
         #53=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.4);\n\
         #54=IFCEXTRUDEDAREASOLID(#53,$,#7,2.1);\n\
         #55=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#54));\n\
         #56=IFCPRODUCTDEFINITIONSHAPE($,$,(#55));\n\
         #57=IFCOPENINGELEMENT('0NormaCoreShv0000057',$,'Общий-Проём',$,$,#32,#56,$,.NOTDEFINED.);\n\
         #58=IFCRELVOIDSELEMENT('0NormaCoreShv0000058',$,$,$,#37,#57);\n\
         #59=IFCRELVOIDSELEMENT('0NormaCoreShv0000059',$,$,$,#47,#57);\n\
         #60=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreShv0000060',$,$,$,(#37,#47),#16);\n",
    );

    assert!(
        matches!(
            scan_ifc_relations(shared_opening_ifc.as_bytes()),
            Err(GeoError::InvalidGeometry(_))
        ),
        "общий IfcOpeningElement для двух хостов обязан отклоняться в scan_ifc_relations"
    );

    let mut federation = ModelFederation::new("shared-opening-fed", DVec3::ZERO)?;
    let snapshot_before = federation.clone();
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta = make_shard_meta(
        "AR_SharedOpening",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let ingest_res = run_ingest_shared(
        shared_opening_ifc.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );

    assert!(
        matches!(ingest_res, Err(GeoError::InvalidGeometry(_))),
        "общий проём для двух разных IfcWall обязан возвращать Err(GeoError::InvalidGeometry(_)), получено: {ingest_res:?}"
    );
    assert_eq!(
        federation, snapshot_before,
        "при отказе по общему проёму ModelFederation не должна мутировать"
    );
    assert_eq!(federation.shards(), []);
    Ok(())
}

/// Проверяет Fail-Closed обработку не-null не-ссылочных токенов в слотах размещения и представления:
/// (а) `IfcBuildingStorey` с `ObjectPlacement = 'BAD_PLACEMENT'` в слоте `5` отклоняет инжест без
///     отката к `Elevation` и без мутации `ModelFederation`;
/// (б) родитель-агрегат `IfcWall` с `Representation = 'BAD_REP'` в слоте `6` и валидным дочерним
///     `IfcBuildingElementPart` даёт `Err(GeoError::InvalidGeometry(_))` в `try_extract_tier_a_and_meta`,
///     а в `ingest_ifc_shard` получает `GeometryQuality::Failed` и `part_count == 0`.
#[test]
fn non_ref_tokens_in_placement_and_representation_slots_fail_closed() -> TestResult {
    // (а) Не-ссылочный строковый токен `'BAD_PLACEMENT'` в слоте `5` `IfcBuildingStorey`.
    let bad_storey_placement_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCoreNrt0000025',$,'Этаж-СтрокаPlacement',$,$,'BAD_PLACEMENT',$,$,.ELEMENT.,3.0);\n\
         #26=IFCRELAGGREGATES('0NormaCoreNrt0000026',$,$,$,#14,(#25));\n",
    );
    let mut fed_storey = ModelFederation::new("non-ref-storey-placement", DVec3::ZERO)?;
    let snap_storey = fed_storey.clone();
    let mut blas_storey = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta_storey = make_shard_meta(
        "AR_BadStoreyToken",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let storey_res = run_ingest_shared(
        bad_storey_placement_ifc.as_bytes(),
        &meta_storey,
        &mut fed_storey,
        &mut blas_storey,
        &IngestConfig::default(),
    );
    assert!(
        matches!(storey_res, Err(GeoError::InvalidGeometry(_))),
        "ObjectPlacement = 'BAD_PLACEMENT' в IfcBuildingStorey обязан возвращать Err(GeoError::InvalidGeometry(_)), получено: {storey_res:?}"
    );
    assert_eq!(
        fed_storey, snap_storey,
        "при ошибке не-ссылочного ObjectPlacement федерация не должна мутировать"
    );
    assert_eq!(fed_storey.shards(), []);

    // (б) Родитель-агрегат `IfcWall` с `Representation = 'BAD_REP'` в слоте `6` и валидным ребёнком `IfcBuildingElementPart`.
    let bad_rep_agg_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((2.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #37=IFCWALL('0NormaCoreNrt0000037',$,'Стена-СтрокаRep',$,$,#32,'BAD_REP',$,.NOTDEFINED.);\n\
         #51=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #52=IFCEXTRUDEDAREASOLID(#51,$,#7,3.);\n\
         #53=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#52));\n\
         #54=IFCPRODUCTDEFINITIONSHAPE($,$,(#53));\n\
         #55=IFCBUILDINGELEMENTPART('0NormaCoreNrt0000055',$,'Деталь-Валидная',$,$,#32,#54,$,.NOTDEFINED.);\n\
         #56=IFCRELAGGREGATES('0NormaCoreNrt0000056',$,$,$,#37,(#55));\n\
         #57=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreNrt0000057',$,$,$,(#37),#16);\n",
    );
    let raw_bytes = bad_rep_agg_ifc.as_bytes();
    let rels = scan_ifc_relations(raw_bytes)?;
    let mut decoder = EntityDecoder::new(raw_bytes);
    let router = GeometryRouter::from_config(RouterConfig {
        unit_scale: 1.0,
        rtc_offset: (0.0, 0.0, 0.0),
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    let &(start, end) = rels
        .entity_spans
        .get(&37)
        .ok_or_else(|| fail("отсутствует родитель IfcWall #37 в entity_spans"))?;
    let parent_entity = decoder
        .decode_at_uncached(start, end)
        .map_err(|err| fail(format!("ошибка декодирования родителя #37: {err}")))?;
    let ctx = AnalyticExtractContext {
        has_voids: false,
        rtc: DVec3::ZERO,
        chord_segments: 36,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        content: raw_bytes,
        project_id: rels.project_id,
        spans: &rels.entity_spans,
    };
    let extract_res = try_extract_tier_a_and_meta(&parent_entity, &mut decoder, &router, &ctx);
    assert!(
        matches!(extract_res, Err(GeoError::InvalidGeometry(_))),
        "Representation = 'BAD_REP' в слоте 6 обязан возвращать Err(GeoError::InvalidGeometry(_)) в try_extract_tier_a_and_meta, получено: {extract_res:?}"
    );

    let meta_rep = make_shard_meta(
        "AR_BadRepTokenAgg",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(raw_bytes, DVec3::ZERO, &meta_rep, &IngestConfig::default())?;

    let child_part = find_entry_by_step(&bundle.tlas, 55)?;
    assert_eq!(
        child_part.quality,
        GeometryQuality::Exact,
        "валидный дочерний IfcBuildingElementPart обязан быть GeometryQuality::Exact"
    );
    assert_eq!(child_part.part_count, 1);

    let parent_wall = find_entry_by_step(&bundle.tlas, 37)?;
    assert_eq!(
        parent_wall.quality,
        GeometryQuality::Failed,
        "родитель IfcWall с Representation = 'BAD_REP' обязан остаться Failed и не маскироваться ребёнком"
    );
    assert_eq!(parent_wall.part_count, 0);
    assert_eq!(bundle.tlas.parts_of(parent_wall), []);
    assert!(
        bundle.output.diagnostics.failed_count >= 1,
        "ожидался diagnostics.failed_count >= 1, получено {:?}",
        bundle.output.diagnostics
    );
    Ok(())
}

/// Проверяет Fail-Closed обработку derived-токена `*` в слотах `5`/`6` и битого `ObjectPlacement` на родителе-агрегате:
/// (а) `IfcBuildingStorey` с `ObjectPlacement = *` в слоте `5` отклоняет инжест без отката к `Elevation`;
/// (б) родитель-агрегат `IfcWall` с `Representation = *` в слоте `6` даёт `Err(GeoError::InvalidGeometry(_))`
///     в `try_extract_tier_a_and_meta`, а в `ingest_ifc_shard` остаётся `Failed` с `part_count == 0`;
/// (в) родитель-агрегат `IfcWall` без `Representation` (`$`), но с битым `ObjectPlacement = #9999` (слот `5`)
///     остаётся `Failed` с `part_count == 0` и не маскируется валидным `Exact` дочерним `IfcBuildingElementPart`.
#[test]
fn derived_star_in_slots_5_6_and_broken_placement_on_aggregate_parent_fail_closed() -> TestResult {
    // (а) Derived-токен `*` в слоте `5` (`ObjectPlacement`) у `IfcBuildingStorey`.
    let derived_storey_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCoreDst0000025',$,'Этаж-DerivedPlacement',$,$,*,$,$,.ELEMENT.,3.0);\n\
         #26=IFCRELAGGREGATES('0NormaCoreDst0000026',$,$,$,#14,(#25));\n",
    );
    let mut fed_storey = ModelFederation::new("derived-storey-placement", DVec3::ZERO)?;
    let snap_storey = fed_storey.clone();
    let mut blas_storey = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta_storey = make_shard_meta(
        "AR_DerivedStoreyPlacement",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let storey_res = run_ingest_shared(
        derived_storey_ifc.as_bytes(),
        &meta_storey,
        &mut fed_storey,
        &mut blas_storey,
        &IngestConfig::default(),
    );
    assert!(
        matches!(storey_res, Err(GeoError::InvalidGeometry(_))),
        "ObjectPlacement = * в IfcBuildingStorey обязан возвращать Err(GeoError::InvalidGeometry(_)) без отката к Elevation, получено: {storey_res:?}"
    );
    assert_eq!(
        fed_storey, snap_storey,
        "при ошибке derived-токена в ObjectPlacement этажа федерация не должна мутировать"
    );
    assert_eq!(fed_storey.shards(), []);

    // (б) Родитель-агрегат `IfcWall` с `Representation = *` в слоте `6` и валидным дочерним `IfcBuildingElementPart`.
    let derived_rep_agg_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((2.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #37=IFCWALL('0NormaCoreDrp0000037',$,'Стена-DerivedRep',$,$,#32,*,$,.NOTDEFINED.);\n\
         #51=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #52=IFCEXTRUDEDAREASOLID(#51,$,#7,3.);\n\
         #53=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#52));\n\
         #54=IFCPRODUCTDEFINITIONSHAPE($,$,(#53));\n\
         #55=IFCBUILDINGELEMENTPART('0NormaCoreDrp0000055',$,'Деталь-Валидная-DerivedRep',$,$,#32,#54,$,.NOTDEFINED.);\n\
         #56=IFCRELAGGREGATES('0NormaCoreDrp0000056',$,$,$,#37,(#55));\n\
         #57=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreDrp0000057',$,$,$,(#37),#16);\n",
    );
    let derived_rep_bytes = derived_rep_agg_ifc.as_bytes();
    let rels_rep = scan_ifc_relations(derived_rep_bytes)?;
    let mut decoder_rep = EntityDecoder::new(derived_rep_bytes);
    let router_rep = GeometryRouter::from_config(RouterConfig {
        unit_scale: 1.0,
        rtc_offset: (0.0, 0.0, 0.0),
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    let &(start_rep, end_rep) = rels_rep
        .entity_spans
        .get(&37)
        .ok_or_else(|| fail("отсутствует родитель IfcWall #37 в entity_spans"))?;
    let parent_rep_ent = decoder_rep
        .decode_at_uncached(start_rep, end_rep)
        .map_err(|err| fail(format!("ошибка декодирования родителя #37: {err}")))?;
    let ctx_rep = AnalyticExtractContext {
        has_voids: false,
        rtc: DVec3::ZERO,
        chord_segments: 36,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        content: derived_rep_bytes,
        project_id: rels_rep.project_id,
        spans: &rels_rep.entity_spans,
    };
    let extract_rep_res =
        try_extract_tier_a_and_meta(&parent_rep_ent, &mut decoder_rep, &router_rep, &ctx_rep);
    assert!(
        matches!(extract_rep_res, Err(GeoError::InvalidGeometry(_))),
        "Representation = * в слоте 6 обязан возвращать Err(GeoError::InvalidGeometry(_)) в try_extract_tier_a_and_meta, получено: {extract_rep_res:?}"
    );

    let meta_derived_rep = make_shard_meta(
        "AR_DerivedRepAgg",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle_rep = ingest_single_bundle(
        derived_rep_bytes,
        DVec3::ZERO,
        &meta_derived_rep,
        &IngestConfig::default(),
    )?;
    let child_rep = find_entry_by_step(&bundle_rep.tlas, 55)?;
    assert_eq!(
        child_rep.quality,
        GeometryQuality::Exact,
        "валидный дочерний IfcBuildingElementPart обязан быть GeometryQuality::Exact"
    );
    assert_eq!(child_rep.part_count, 1);

    let parent_rep = find_entry_by_step(&bundle_rep.tlas, 37)?;
    assert_eq!(
        parent_rep.quality,
        GeometryQuality::Failed,
        "родитель IfcWall с Representation = * обязан остаться Failed"
    );
    assert_eq!(parent_rep.part_count, 0);
    assert_eq!(bundle_rep.tlas.parts_of(parent_rep), []);
    assert!(bundle_rep.output.diagnostics.failed_count >= 1);

    // (в) Родитель-агрегат `IfcWall` без `Representation` (`$`), но с битым `ObjectPlacement = #9999` (слот `5`).
    let broken_pl_agg_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((2.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #37=IFCWALL('0NormaCoreBpl0000037',$,'Стена-БитыйPlacement',$,$,#9999,$,$,.NOTDEFINED.);\n\
         #51=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #52=IFCEXTRUDEDAREASOLID(#51,$,#7,3.);\n\
         #53=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#52));\n\
         #54=IFCPRODUCTDEFINITIONSHAPE($,$,(#53));\n\
         #55=IFCBUILDINGELEMENTPART('0NormaCoreBpl0000055',$,'Деталь-Валидная-БитыйPl',$,$,#32,#54,$,.NOTDEFINED.);\n\
         #56=IFCRELAGGREGATES('0NormaCoreBpl0000056',$,$,$,#37,(#55));\n\
         #57=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreBpl0000057',$,$,$,(#37),#16);\n",
    );
    let meta_broken_pl = make_shard_meta(
        "AR_BrokenPlacementAgg",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle_pl = ingest_single_bundle(
        broken_pl_agg_ifc.as_bytes(),
        DVec3::ZERO,
        &meta_broken_pl,
        &IngestConfig::default(),
    )?;
    let child_pl = find_entry_by_step(&bundle_pl.tlas, 55)?;
    assert_eq!(
        child_pl.quality,
        GeometryQuality::Exact,
        "валидный дочерний IfcBuildingElementPart обязан быть GeometryQuality::Exact"
    );
    assert_eq!(child_pl.part_count, 1);

    let parent_pl = find_entry_by_step(&bundle_pl.tlas, 37)?;
    assert_eq!(
        parent_pl.quality,
        GeometryQuality::Failed,
        "родитель IfcWall с битым ObjectPlacement = #9999 обязан остаться Failed и не маскироваться Exact ребёнком"
    );
    assert_eq!(parent_pl.part_count, 0);
    assert_eq!(bundle_pl.tlas.parts_of(parent_pl), []);
    assert!(bundle_pl.output.diagnostics.failed_count >= 1);
    Ok(())
}

/// Проверяет захват `AnalyticRefineSource::RawBrepStep` для криволинейных Tier B элементов без `has_voids`:
/// (а) круглая колонна с плоской подрезкой `IfcBooleanClippingResult(.DIFFERENCE., IfcExtrudedAreaSolid(IfcCircleProfileDef), IfcHalfSpaceSolid(IfcPlane))`;
/// (б) составной `Body` из круглого цилиндра и треугольной призмы (не Tier A, но `chord_error_m > 0.0`).
#[test]
fn clipped_cylinder_and_composite_curved_tier_b_capture_raw_brep_step() -> TestResult {
    // (а) Круглая колонна `#42` с плоской подрезкой `IfcBooleanClippingResult` + `IfcHalfSpaceSolid(IfcPlane)`.
    let clipped_cyl_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((1.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.3);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCCARTESIANPOINT((0.,0.,2.));\n\
         #36=IFCAXIS2PLACEMENT3D(#35,#7,$);\n\
         #37=IFCPLANE(#36);\n\
         #38=IFCHALFSPACESOLID(#37,.F.);\n\
         #39=IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,#34,#38);\n\
         #40=IFCSHAPEREPRESENTATION(#6,'Body','Clipping',(#39));\n\
         #41=IFCPRODUCTDEFINITIONSHAPE($,$,(#40));\n\
         #42=IFCCOLUMN('0NormaCoreClp0000042',$,'Колонна-ПодрезанныйЦилиндр',$,$,#32,#41,$,.COLUMN.);\n\
         #43=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreClp0000043',$,$,$,(#42),#16);\n",
    );
    let clipped_extract =
        run_analytic_extract_for_step(clipped_cyl_ifc.as_bytes(), 42, false, true, 65_536)?;
    assert!(
        clipped_extract.chord_error_m > 0.0,
        "подрезанная круглая колонна обязана иметь chord_error_m > 0"
    );
    assert!(
        clipped_extract.tier_a_parts.is_empty(),
        "подрезанная круглая колонна не должна попадать в Tier A"
    );
    assert!(
        matches!(
            clipped_extract.refine_source,
            Some(AnalyticRefineSource::RawBrepStep { step_id: 42, .. })
        ),
        "подрезанная круглая колонна обязана захватывать AnalyticRefineSource::RawBrepStep"
    );
    let clipped_extract_no_brep =
        run_analytic_extract_for_step(clipped_cyl_ifc.as_bytes(), 42, false, false, 65_536)?;
    assert!(
        clipped_extract_no_brep.refine_source.is_none(),
        "при capture_brep = false подрезанная колонна не должна захватывать RawBrepStep"
    );

    let clipped_meta = make_shard_meta(
        "KR_ClippedCylinder",
        FederationDiscipline::Structure,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let clipped_bundle = ingest_single_bundle(
        clipped_cyl_ifc.as_bytes(),
        DVec3::ZERO,
        &clipped_meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(clipped_bundle.output.diagnostics.failed_count, 0);
    assert_eq!(clipped_bundle.output.diagnostics.tier_b_count, 1);
    let clipped_col = find_entry_by_step(&clipped_bundle.tlas, 42)?;
    assert_eq!(clipped_col.quality, GeometryQuality::Approximate);
    assert!(
        matches!(
            clipped_bundle
                .tlas
                .refine_source_of_part(clipped_col, 0)
                .map(Arc::as_ref),
            Some(AnalyticRefineSource::RawBrepStep { step_id: 42, .. })
        ),
        "подрезанная круглая колонна обязана сохранять RawBrepStep в TLAS"
    );

    // (б) Составной криволинейный Tier B `Body`: круглый цилиндр + треугольная призма.
    let composite_curved_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((4.,2.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.25);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,2.);\n\
         #35=IFCCARTESIANPOINT((0.,0.));\n\
         #36=IFCCARTESIANPOINT((1.,0.));\n\
         #37=IFCCARTESIANPOINT((0.,1.));\n\
         #38=IFCPOLYLINE((#35,#36,#37,#35));\n\
         #39=IFCARBITRARYCLOSEDPROFILEDEF(.AREA.,$,#38);\n\
         #40=IFCEXTRUDEDAREASOLID(#39,$,#7,2.);\n\
         #41=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34,#40));\n\
         #42=IFCPRODUCTDEFINITIONSHAPE($,$,(#41));\n\
         #46=IFCCOLUMN('0NormaCoreCcv0000046',$,'Колонна-СоставнойКриволинейный',$,$,#32,#42,$,.COLUMN.);\n\
         #47=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreCcv0000047',$,$,$,(#46),#16);\n",
    );
    let comp_extract =
        run_analytic_extract_for_step(composite_curved_ifc.as_bytes(), 46, false, true, 65_536)?;
    assert!(
        comp_extract.chord_error_m > 0.0,
        "составной криволинейный Tier B обязан иметь chord_error_m > 0"
    );
    assert!(
        comp_extract.tier_a_parts.is_empty(),
        "составной Body с треугольной призмой не должен попадать в Tier A"
    );
    assert!(
        matches!(
            comp_extract.refine_source,
            Some(AnalyticRefineSource::RawBrepStep { step_id: 46, .. })
        ),
        "составной криволинейный Tier B обязан захватывать AnalyticRefineSource::RawBrepStep"
    );
    let comp_meta = make_shard_meta(
        "KR_CompositeCurvedTierB",
        FederationDiscipline::Structure,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let comp_bundle = ingest_single_bundle(
        composite_curved_ifc.as_bytes(),
        DVec3::ZERO,
        &comp_meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(comp_bundle.output.diagnostics.failed_count, 0);
    assert_eq!(comp_bundle.output.diagnostics.tier_b_count, 1);
    let comp_col = find_entry_by_step(&comp_bundle.tlas, 46)?;
    assert_eq!(comp_col.quality, GeometryQuality::Approximate);
    assert!(comp_col.part_count >= 1);
    for local_part in 0..comp_col.part_count {
        assert!(
            matches!(
                comp_bundle
                    .tlas
                    .refine_source_of_part(comp_col, usize::from(local_part))
                    .map(Arc::as_ref),
                Some(AnalyticRefineSource::RawBrepStep { step_id: 46, .. })
            ),
            "каждая часть составного криволинейного Tier B обязана ссылаться на RawBrepStep #46"
        );
    }
    Ok(())
}

/// Проверяет, что `ExecutionAccount` (`work`/`occurrences` в `PRODUCT_RESOURCE_LIMITS`)
/// быстро прерывает 3-уровневый `IfcMappedItem`-DAG из `20 × 20 × 20 = 8_000` далёких инстансов
/// со сдвигом `10_000 м` на каждом узле (защита от `O(P^2)` в `matching_frame`).
#[test]
fn multi_frame_mapped_dag_bounded_by_work_limit() -> TestResult {
    // Уровень 0: компактный куб `0.5 × 0.5 × 0.5 м`; уровни 1..3: по 20 инстансов со сдвигом `10_000 м` по X, Y, Z.
    let mut body = String::from(
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.5,0.5);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,0.5);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n",
    );
    let step_m = 10_000.0_f64;
    let count_per_level: u32 = 20;
    let mut prev_rep: u32 = 32;

    for (level, axis) in [(0u32, DVec3::X), (1u32, DVec3::Y), (2u32, DVec3::Z)] {
        let base = 100 + level * 100;
        let map_id = base;
        let _ = writeln!(body, "#{map_id}=IFCREPRESENTATIONMAP(#5,#{prev_rep});");
        let mut mapped_refs = String::new();
        for idx in 0..count_per_level {
            let pt_id = base + 1 + idx;
            let op_id = base + 21 + idx;
            let item_id = base + 41 + idx;
            let shift = axis * (f64::from(idx) * step_m);
            let _ = write!(
                body,
                "#{pt_id}=IFCCARTESIANPOINT(({:.1},{:.1},{:.1}));\n\
                 #{op_id}=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#{pt_id},1.,$);\n\
                 #{item_id}=IFCMAPPEDITEM(#{map_id},#{op_id});\n",
                shift.x, shift.y, shift.z
            );
            if idx > 0 {
                mapped_refs.push(',');
            }
            let _ = write!(mapped_refs, "#{item_id}");
        }
        let rep_id = base + 61;
        let _ = writeln!(
            body,
            "#{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',({mapped_refs}));"
        );
        prev_rep = rep_id;
    }

    let _ = write!(
        body,
        "#900=IFCPRODUCTDEFINITIONSHAPE($,$,(#{prev_rep}));\n\
         #901=IFCWALL('0NormaCoreMfr0000901',$,'Стена-MultiFrame-DAG',$,$,#15,#900,$,.NOTDEFINED.);\n\
         #902=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreMfr0000902',$,$,$,(#901),#16);\n"
    );
    let dag_ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &body);
    let meta = make_shard_meta(
        "AR_MultiFrameDagWorkLimit",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );

    let started = Instant::now();
    let bundle = ingest_single_bundle(
        dag_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(5),
        "инжест multi-frame DAG 20x20x20 обязан завершиться < 5 с по лимиту work/occurrences, занял {elapsed:?}"
    );
    let wall = find_entry_by_step(&bundle.tlas, 901)?;
    assert_eq!(
        wall.quality,
        GeometryQuality::Failed,
        "стена с 8_000 далёкими инстансами обязана получить GeometryQuality::Failed"
    );
    assert_eq!(wall.part_count, 0);
    assert!(
        bundle.output.diagnostics.failed_count >= 1,
        "ожидался diagnostics.failed_count >= 1, получено {:?}",
        bundle.output.diagnostics
    );
    assert!(
        bundle.output.diagnostics.budget_refusal_events >= 1,
        "ExecutionAccount обязан зафиксировать budget_refusal_events >= 1, получено {:?}",
        bundle.output.diagnostics
    );
    Ok(())
}

/// Проверяет Fail-Closed обработку derived-токена `*` в `IfcBuildingStorey.Elevation`,
/// недопустимого `IfcProductRepresentation` на `IfcWall` и не-ссылочного токена `*` в `Items`:
/// (а) `IfcBuildingStorey(..., $, $, $, .ELEMENT., *)` -> `Err(GeoError::InvalidGeometry(_))` в
///     `scan_ifc_relations` и `ingest_ifc_shard` без мутации `ModelFederation`;
/// (б) `IfcWall` со ссылкой слота `6` на `IfcProductRepresentation` (не `IfcProductDefinitionShape`)
///     -> `Err(GeoError::InvalidGeometry(_))` в `try_extract_tier_a_and_meta`;
/// (в) `IfcWall` с `IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34,*))` ->
///     `try_extract_tier_a_and_meta` не возвращает Tier A (`tier_a_parts.is_empty()` и
///     `has_unbounded_curvature == true`).
#[test]
fn derived_star_elevation_and_invalid_shape_representation_tokens_fail_closed() -> TestResult {
    // (а) Derived-токен `*` в слоте `9` (`Elevation`) у `IfcBuildingStorey`.
    let derived_elev_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#25=IFCBUILDINGSTOREY('0NormaCoreElv0000025',$,'Этаж-DerivedElev',$,$,$,$,$,.ELEMENT.,*);\n\
         #26=IFCRELAGGREGATES('0NormaCoreElv0000026',$,$,$,#14,(#25));\n",
    );
    let scan_res = scan_ifc_relations(derived_elev_ifc.as_bytes());
    assert!(
        matches!(scan_res, Err(GeoError::InvalidGeometry(_))),
        "Elevation = * в IfcBuildingStorey обязан возвращать Err(GeoError::InvalidGeometry(_)) в scan_ifc_relations, получено: {scan_res:?}"
    );
    let mut federation = ModelFederation::new("derived-storey-elevation", DVec3::ZERO)?;
    let snapshot_before = federation.clone();
    let mut blas_store = BlasStore::in_memory(MemoryBudget::default_workstation());
    let meta = make_shard_meta(
        "AR_DerivedStoreyElevation",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let ingest_res = run_ingest_shared(
        derived_elev_ifc.as_bytes(),
        &meta,
        &mut federation,
        &mut blas_store,
        &IngestConfig::default(),
    );
    assert!(
        matches!(ingest_res, Err(GeoError::InvalidGeometry(_))),
        "Elevation = * в IfcBuildingStorey обязан возвращать Err(GeoError::InvalidGeometry(_)) в ingest_ifc_shard, получено: {ingest_res:?}"
    );
    assert_eq!(
        federation, snapshot_before,
        "при отказе по derived-токену Elevation федерация не должна мутировать"
    );
    assert_eq!(federation.shards(), []);

    // (б) `IfcWall` со ссылкой слота `6` на `IfcProductRepresentation` вместо `IfcProductDefinitionShape`.
    let product_rep_wall_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34));\n\
         #36=IFCPRODUCTREPRESENTATION($,$,(#35));\n\
         #37=IFCWALL('0NormaCorePrp0000037',$,'Стена-ProductRep',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #38=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCorePrp0000038',$,$,$,(#37),#16);\n",
    );
    let prod_rep_bytes = product_rep_wall_ifc.as_bytes();
    let rels_rep = scan_ifc_relations(prod_rep_bytes)?;
    let mut decoder_rep = EntityDecoder::new(prod_rep_bytes);
    let router_rep = GeometryRouter::from_config(RouterConfig {
        unit_scale: 1.0,
        rtc_offset: (0.0, 0.0, 0.0),
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    let &(start_rep, end_rep) = rels_rep
        .entity_spans
        .get(&37)
        .ok_or_else(|| fail("отсутствует IfcWall #37 в entity_spans"))?;
    let wall_ent = decoder_rep
        .decode_at_uncached(start_rep, end_rep)
        .map_err(|err| fail(format!("ошибка декодирования стены #37: {err}")))?;
    let ctx_rep = AnalyticExtractContext {
        has_voids: false,
        rtc: DVec3::ZERO,
        chord_segments: 36,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        content: prod_rep_bytes,
        project_id: rels_rep.project_id,
        spans: &rels_rep.entity_spans,
    };
    let prod_rep_res =
        try_extract_tier_a_and_meta(&wall_ent, &mut decoder_rep, &router_rep, &ctx_rep);
    assert!(
        matches!(prod_rep_res, Err(GeoError::InvalidGeometry(_))),
        "IfcProductRepresentation на IfcWall обязан возвращать Err(GeoError::InvalidGeometry(_)), получено: {prod_rep_res:?}"
    );

    // (в) `IfcWall` с не-ссылочным токеном `*` в списке `Items` `IFCSHAPEREPRESENTATION` рядом с валидным блоком.
    let star_item_wall_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCLOCALPLACEMENT(#15,#31);\n\
         #33=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.2);\n\
         #34=IFCEXTRUDEDAREASOLID(#33,$,#7,3.);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#34,*));\n\
         #36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));\n\
         #37=IFCWALL('0NormaCoreItm0000037',$,'Стена-StarItem',$,$,#32,#36,$,.NOTDEFINED.);\n\
         #38=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreItm0000038',$,$,$,(#37),#16);\n",
    );
    let star_item_res =
        run_analytic_extract_for_step(star_item_wall_ifc.as_bytes(), 37, false, true, 65_536)?;
    assert!(
        star_item_res.tier_a_parts.is_empty(),
        "токен * в Items IFCSHAPEREPRESENTATION обязан запрещать Tier A (Fail-Closed)"
    );
    assert!(
        star_item_res.has_unbounded_curvature,
        "токен * в Items IFCSHAPEREPRESENTATION обязан выставлять has_unbounded_curvature == true"
    );
    assert!(
        star_item_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "токен * в Items обязан выставлять консервативную chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M, получено {}",
        star_item_res.chord_error_m
    );
    Ok(())
}

/// Проверяет учёт miter-растяжения (`MAX_STRETCH = 4.0`) в `chord_error_m` для 2-сегментной
/// ломаной `IfcSweptDiskSolid` (`r = 0.05 м`, излом `90°`): ошибка хорды обязана быть
/// `>= circle_chord_error(4.0 * 0.05, 24) - 1e-12` и строго превышать ошибку прямой трубы.
#[test]
fn multisegment_swept_disk_miter_chord_error_exceeds_straight_cylinder() -> TestResult {
    // 2-сегментная ломаная трасса `IfcPolyline`: `(0,0,0) -> (2,0,0) -> (2,2,0)` с изломом `90°` и `r = 0.05 м`.
    let miter_pipe_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((2.,0.,0.));\n\
         #31=IFCCARTESIANPOINT((2.,2.,0.));\n\
         #32=IFCPOLYLINE((#4,#30,#31));\n\
         #33=IFCSWEPTDISKSOLID(#32,0.05,$,$,$);\n\
         #34=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#33));\n\
         #35=IFCPRODUCTDEFINITIONSHAPE($,$,(#34));\n\
         #36=IFCPIPESEGMENT('0NormaCoreMtr0000036',$,'Труба-Ломаная90',$,$,#15,#35,$,.NOTDEFINED.);\n\
         #37=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreMtr0000037',$,$,$,(#36),#16);\n",
    );
    let expected_miter_chord = circle_chord_error(4.0 * 0.05, 24);
    let straight_tube_chord = circle_chord_error(0.05, 24);
    assert!(
        expected_miter_chord > straight_tube_chord,
        "оценка ошибки хорды на митре обязана строго превышать ошибку прямого сечения"
    );

    // Прямая проверка аналитического анализатора `try_extract_tier_a_and_meta`.
    let analytic =
        run_analytic_extract_for_step(miter_pipe_ifc.as_bytes(), 36, false, true, 65_536)?;
    assert!(
        analytic.tier_a_parts.is_empty(),
        "2-сегментная ломаная IfcSweptDiskSolid не должна упрощаться в одиночный Tier A Cylinder"
    );
    assert!(
        analytic.chord_error_m >= expected_miter_chord - 1e-12,
        "chord_error_m из try_extract_tier_a_and_meta ({}) обязана быть >= {expected_miter_chord} - 1e-12",
        analytic.chord_error_m
    );

    // Сквозной инжест и проверка `chord_error_m` в меш-частях `TlasEntry`.
    let meta = make_shard_meta(
        "MEP_MiterPipe",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        miter_pipe_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);

    let entry = find_entry_by_step(&bundle.tlas, 36)?;
    assert_eq!(entry.kind, GeoElementKind::Pipe);
    assert_eq!(entry.quality, GeometryQuality::Approximate);
    let parts = bundle.tlas.parts_of(entry);
    assert!(
        !parts.is_empty(),
        "2-сегментная труба обязана иметь непустой набор частей Tier B"
    );
    for part in parts {
        let TlasPartKind::Mesh { chord_error_m, .. } = part.kind else {
            return Err(fail(
                "2-сегментная ломаная IfcSweptDiskSolid обязана быть Tier B (Mesh)",
            ));
        };
        assert!(
            chord_error_m >= expected_miter_chord - 1e-12,
            "chord_error_m части ({chord_error_m}) обязана учитывать miter MAX_STRETCH = 4.0 (>= {expected_miter_chord} - 1e-12)"
        );
        assert!(
            chord_error_m > straight_tube_chord,
            "chord_error_m части ({chord_error_m}) обязана строго превышать ошибку прямой трубы ({straight_tube_chord})"
        );
    }
    Ok(())
}

/// Проверяет, что дуговой отвод `#121` (`Отвод-В1-2`, `SweptArc`) из `clean-office-floor.ifc`
/// порождает ровно 2 `PortEndpoint` строго на реальных торцах дуги `(5.0, 5.0, 2.6)` и
/// `(5.5, 5.5, 2.6)` с единичными внешними касательными `(-1, 0, 0)` и `(0, 1, 0)`,
/// без фантомных AABB-торцов `(4.95, 5.25, 2.6)` / `(5.55, 5.25, 2.6)`.
#[test]
fn swept_arc_elbow_emits_exact_arc_endpoints_and_no_phantom_aabb_endpoints() -> TestResult {
    let raw_bytes = fs::read(fixture_path("clean-office-floor.ifc"))?;
    let meta = make_shard_meta(
        "MEP_ElbowEndpoints",
        FederationDiscipline::Plumbing,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(&raw_bytes, DVec3::ZERO, &meta, &IngestConfig::default())?;
    let elbow_entry = find_entry_by_step(&bundle.tlas, 121)?;

    // Отбираем все `PortEndpoint`, принадлежащие отводу `#121`.
    let elbow_endpoints: Vec<_> = bundle
        .output
        .port_endpoints
        .iter()
        .filter(|ep| ep.entity_id == elbow_entry.entity_id)
        .copied()
        .collect();
    assert_eq!(
        elbow_endpoints.len(),
        2,
        "дуговой отвод #121 обязан иметь ровно 2 PortEndpoint, получено: {elbow_endpoints:?}"
    );

    // Ожидаемые пары `(позиция_торца, внешняя_касательная_ось)` для дуги `r = 0.5 м` из `synthetic.rs`:
    // центр `(5.0, 5.5, 2.6)`, `ex = (0, -1, 0)`, `ey = (1, 0, 0)`, угол `[0, pi/2]`.
    let expected_pairs = [
        (DVec3::new(5.0, 5.0, 2.6), DVec3::new(-1.0, 0.0, 0.0)),
        (DVec3::new(5.5, 5.5, 2.6), DVec3::new(0.0, 1.0, 0.0)),
    ];
    let phantom_aabb_points = [DVec3::new(4.95, 5.25, 2.6), DVec3::new(5.55, 5.25, 2.6)];

    let mut matched = [false; 2];
    for ep in &elbow_endpoints {
        let axis = ep.axis.ok_or_else(|| {
            fail(format!(
                "PortEndpoint отвода #121 в {:?} обязан иметь заданную ось",
                ep.position
            ))
        })?;
        assert_near(
            axis.length(),
            1.0,
            1e-6,
            "длина оси PortEndpoint отвода #121",
        );
        // Проверяем, что торец не совпадает ни с одним фантомным AABB-торцом.
        for phantom in phantom_aabb_points {
            let dist = ep.position.distance(phantom);
            assert!(
                dist > 0.1,
                "PortEndpoint {:?} слишком близок к фантомному AABB-торцу {:?} (расстояние {dist})",
                ep.position,
                phantom
            );
        }
        // Сопоставляем с одной из двух ожидаемых пар `(позиция, ось)`.
        let mut found_slot = None;
        for (idx, &(exp_pos, exp_axis)) in expected_pairs.iter().enumerate() {
            if !matched[idx] && (ep.position - exp_pos).abs().max_element() <= 1e-5 {
                assert_vec3_near(
                    ep.position,
                    exp_pos,
                    1e-5,
                    &format!("позиция торца #{idx} отвода #121"),
                );
                assert_vec3_near(
                    axis,
                    exp_axis,
                    1e-5,
                    &format!("внешняя касательная ось торца #{idx} отвода #121"),
                );
                matched[idx] = true;
                found_slot = Some(idx);
                break;
            }
        }
        assert!(
            found_slot.is_some(),
            "PortEndpoint отвода #121 {:?} (ось {axis:?}) не совпал ни с одним реальным торцом дуги {expected_pairs:?}",
            ep.position
        );
    }
    assert!(
        matched.into_iter().all(|ok| ok),
        "должны быть найдены оба реальных торца дуги отвода #121"
    );
    Ok(())
}

/// Проверяет: (а) второе `Body`-представление со слотом `Items = *` запрещает Tier A (Fail-Closed);
/// (б) резервный тир `Body-FallBack` с цилиндром при пустом `Body` учитывается в `chord_error_m`.
#[test]
fn fallback_body_tier_curvature_and_invalid_items_list_fail_closed() -> TestResult {
    // (а) Два `Body`-представления: валидный прямоугольник + сломанный `Items = *`.
    let invalid_items_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,3.);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',*);\n\
         #39=IFCPRODUCTDEFINITIONSHAPE($,$,(#37,#38));\n\
         #40=IFCCOLUMN('0NormaCoreInv0000040',$,'Колонна-ЗвездаItems',$,$,#15,#39,$,.NOTDEFINED.);\n\
         #41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreInv0000041',$,$,$,(#40),#16);\n",
    );
    let invalid_res =
        run_analytic_extract_for_step(invalid_items_ifc.as_bytes(), 40, false, false, 0)?;
    assert!(
        invalid_res.tier_a_parts.is_empty(),
        "при Items = * во втором Body-представлении Tier A обязан быть отклонён"
    );
    assert!(
        invalid_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M,
        "при Items = * ожидалась консервативная chord_error_m >= {COMPLEX_CURVE_CHORD_ERROR_M}, получено {}",
        invalid_res.chord_error_m
    );

    // (б) Пустой основной тир `Body` (`Tessellation` без граней) + цилиндр `r = 0.5 м` в `Body-FallBack`.
    let fallback_tier_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#50=IFCCARTESIANPOINTLIST3D(((0.,0.,0.),(1.,0.,0.),(0.,1.,0.)));\n\
         #51=IFCTRIANGULATEDFACESET(#50,$,$,(),$);\n\
         #52=IFCSHAPEREPRESENTATION(#6,'Body','Tessellation',(#51));\n\
         #53=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.5);\n\
         #54=IFCEXTRUDEDAREASOLID(#53,$,#7,3.);\n\
         #55=IFCSHAPEREPRESENTATION(#6,'Body-FallBack','SweptSolid',(#54));\n\
         #56=IFCPRODUCTDEFINITIONSHAPE($,$,(#52,#55));\n\
         #60=IFCCOLUMN('0NormaCoreFbt0000060',$,'Колонна-BodyFallBack',$,$,#15,#56,$,.NOTDEFINED.);\n\
         #61=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreFbt0000061',$,$,$,(#60),#16);\n",
    );
    let expected_chord = circle_chord_error(0.5, 36);
    let fb_analytic =
        run_analytic_extract_for_step(fallback_tier_ifc.as_bytes(), 60, false, false, 0)?;
    assert!(
        fb_analytic.tier_a_parts.is_empty(),
        "продукт с пустым основным Body и резервным Body-FallBack не должен идти в Tier A"
    );
    assert!(
        fb_analytic.chord_error_m >= expected_chord - 1e-12,
        "chord_error_m ({}) обязан учитывать кривизну цилиндра из Body-FallBack (>= {expected_chord})",
        fb_analytic.chord_error_m
    );

    let meta = make_shard_meta(
        "AR_FallbackBodyTier",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        fallback_tier_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    let col = find_entry_by_step(&bundle.tlas, 60)?;
    assert_eq!(
        col.quality,
        GeometryQuality::Approximate,
        "колонна из резервного Body-FallBack обязана иметь качество Approximate, не Exact"
    );
    let parts = bundle.tlas.parts_of(col);
    assert!(
        !parts.is_empty(),
        "колонна из резервного Body-FallBack обязана содержать меш-часть"
    );
    for part in parts {
        let TlasPartKind::Mesh { chord_error_m, .. } = part.kind else {
            return Err(fail("ожидалась часть Mesh из резервного Body-FallBack"));
        };
        assert!(
            chord_error_m >= expected_chord - 1e-12,
            "chord_error_m части ({chord_error_m}) обязана отражать кривизну Body-FallBack (>= {expected_chord})"
        );
    }
    Ok(())
}

/// Проверяет Fail-Closed перевод стены-хозяина в `Failed`, если у её проёма `IfcOpeningElement`
/// в слоте `5` (`ObjectPlacement`) стоит некорректное derived-значение `*`.
#[test]
fn void_opening_with_derived_star_placement_fails_host_closed() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,4.,0.25);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,3.);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #40=IFCWALL('0NormaCoreVds0000040',$,'Стена-Хозяин',$,$,#15,#38,$,.NOTDEFINED.);\n\
         #45=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.5);\n\
         #46=IFCEXTRUDEDAREASOLID(#45,$,#7,2.1);\n\
         #47=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#46));\n\
         #48=IFCPRODUCTDEFINITIONSHAPE($,$,(#47));\n\
         #50=IFCOPENINGELEMENT('0NormaCoreVds0000050',$,'Проём-ЗвездаPlacement',$,$,*,#48,$,.OPENING.);\n\
         #51=IFCRELVOIDSELEMENT('0NormaCoreVds0000051',$,$,$,#40,#50);\n\
         #52=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreVds0000052',$,$,$,(#40),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_VoidDerivedStar",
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

    let wall = find_entry_by_step(&bundle.tlas, 40)?;
    assert_eq!(
        wall.quality,
        GeometryQuality::Failed,
        "стена с проёмом, у которого ObjectPlacement = *, обязана стать Failed"
    );
    assert_eq!(wall.part_count, 0);
    assert_eq!(bundle.tlas.parts_of(wall), []);
    assert!(
        bundle.output.diagnostics.failed_opening_events >= 1,
        "failed_opening_events обязан быть >= 1, получено {}",
        bundle.output.diagnostics.failed_opening_events
    );
    Ok(())
}

/// Проверяет, что агрегат `A -> M (IfcVirtualElement, без репрезентации) -> B (с геометрией)`
/// при наличии второго прямого валидного ребёнка `C` переводит `A` в `GeometryQuality::Failed`,
/// а не теряет геометрию поддерева `B` молча.
#[test]
fn unindexed_virtual_element_subtree_in_aggregates_fails_parent_closed() -> TestResult {
    let ifc_text = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCWALL('0NormaCoreVrt0000030',$,'Стена-КореньАгрегата',$,$,#15,$,$,.NOTDEFINED.);\n\
         #31=IFCVIRTUALELEMENT('0NormaCoreVrt0000031',$,'Виртуальный-Узел',$,$,#15,$,$);\n\
         #34=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.2);\n\
         #35=IFCEXTRUDEDAREASOLID(#34,$,#7,2.5);\n\
         #36=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#35));\n\
         #37=IFCPRODUCTDEFINITIONSHAPE($,$,(#36));\n\
         #32=IFCBUILDINGELEMENTPART('0NormaCoreVrt0000032',$,'Часть-ЗаВиртуальным',$,$,#15,#37,$,.NOTDEFINED.);\n\
         #38=IFCCARTESIANPOINT((2.,0.,0.));\n\
         #39=IFCAXIS2PLACEMENT3D(#38,$,$);\n\
         #40=IFCLOCALPLACEMENT(#15,#39);\n\
         #41=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.2);\n\
         #42=IFCEXTRUDEDAREASOLID(#41,$,#7,2.5);\n\
         #43=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#42));\n\
         #44=IFCPRODUCTDEFINITIONSHAPE($,$,(#43));\n\
         #33=IFCBUILDINGELEMENTPART('0NormaCoreVrt0000033',$,'Часть-Прямая',$,$,#40,#44,$,.NOTDEFINED.);\n\
         #50=IFCRELAGGREGATES('0NormaCoreVrt0000050',$,$,$,#30,(#31,#33));\n\
         #51=IFCRELAGGREGATES('0NormaCoreVrt0000051',$,$,$,#31,(#32));\n\
         #52=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreVrt0000052',$,$,$,(#30),#16);\n",
    );
    let meta = make_shard_meta(
        "AR_VirtualSubtree",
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

    let part_b = find_entry_by_step(&bundle.tlas, 32)?;
    let part_c = find_entry_by_step(&bundle.tlas, 33)?;
    let root_a = find_entry_by_step(&bundle.tlas, 30)?;
    assert_eq!(part_b.quality, GeometryQuality::Exact);
    assert_eq!(part_c.quality, GeometryQuality::Exact);
    assert_eq!(
        root_a.quality,
        GeometryQuality::Failed,
        "корень агрегата A с геометрическим потомком B под IfcVirtualElement обязан быть Failed"
    );
    assert_eq!(root_a.part_count, 0);
    assert_eq!(bundle.tlas.parts_of(root_a), []);
    Ok(())
}

/// Проверяет устойчивость инжеста к `HashDoS` по разрежённым `STEP #id = m * 65536`:
/// `ColumnarEntityIndex` исключает деградацию `FxHashMap` в `O(N^2)` и сохраняет точный инжест.
#[test]
fn anti_hashdos_sparse_step_ids_multiple_of_65536_ingests_linearly() -> TestResult {
    let mut body = String::with_capacity(128 * 1024);
    for m in 1u32..=2_048 {
        let step_id = m * 65_536;
        let _ = writeln!(body, "#{step_id}=IFCCARTESIANPOINT((0.,0.,0.));");
    }
    let prof_id = 2_049u32 * 65_536;
    let solid_id = 2_050u32 * 65_536;
    let rep_id = 2_051u32 * 65_536;
    let shape_id = 2_052u32 * 65_536;
    let col_id = 2_053u32 * 65_536;
    let contain_id = 2_054u32 * 65_536;
    let _ = write!(
        body,
        "#{prof_id}=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #{solid_id}=IFCEXTRUDEDAREASOLID(#{prof_id},$,#7,3.);\n\
         #{rep_id}=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#{solid_id}));\n\
         #{shape_id}=IFCPRODUCTDEFINITIONSHAPE($,$,(#{rep_id}));\n\
         #{col_id}=IFCCOLUMN('0NormaCoreHds0000001',$,'Колонна-SparseID',$,$,#15,#{shape_id},$,.NOTDEFINED.);\n\
         #{contain_id}=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreHds0000002',$,$,$,(#{col_id}),#16);\n"
    );
    let ifc_text = build_minimal_ifc(DEFAULT_METRE_UNITS, &body);
    let meta = make_shard_meta(
        "AR_SparseIds",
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
    assert_eq!(bundle.output.diagnostics.tier_a_count, 1);
    let col = find_entry_by_step(&bundle.tlas, col_id)?;
    assert_eq!(col.quality, GeometryQuality::Exact);
    assert_eq!(col.part_count, 1);
    Ok(())
}

/// Проверяет: (а) высокая слегка наклонная экструзия (`ExtrudedDirection = (4e-5, 0, 1)`, `Depth = 50 м`,
/// боковой сдвиг верха 2 мм ниже порога `1e-3` в `ifc-lite 41.1`) отклоняется из Tier A и получает
/// честную `chord_error_m >= 1.99 мм` + `RawBrepStep` в Tier B;
/// (б) экструзия с наклоном `2e-3` (выше порога `ifc-lite`) даёт реальный сдвиг AABB `>= 0.09 м`;
/// (в) `IfcMappedItem` со ссылкой на не-`IfcRepresentationMap` не проходит в Tier A.
#[test]
fn slightly_tilted_tall_extrusion_and_bad_mapped_item_type_skip_tier_a() -> TestResult {
    // (а) Наклон `4e-5 рад` на высоте 50 м даёт `|az - 1| ≈ 8e-10 <= 1e-9`, сдвиг верха = 2.0 мм.
    let tilted_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCDIRECTION((0.00004,0.,1.));\n\
         #31=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #32=IFCEXTRUDEDAREASOLID(#31,$,#30,50.);\n\
         #33=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#32));\n\
         #34=IFCPRODUCTDEFINITIONSHAPE($,$,(#33));\n\
         #35=IFCCOLUMN('0NormaCoreTlt0000035',$,'Колонна-Наклон50м',$,$,#15,#34,$,.NOTDEFINED.);\n\
         #36=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreTlt0000036',$,$,$,(#35),#16);\n",
    );
    let tilted_analytic =
        run_analytic_extract_for_step(tilted_ifc.as_bytes(), 35, false, true, 65_536)?;
    assert!(
        tilted_analytic.tier_a_parts.is_empty(),
        "наклонная высокая экструзия (сдвиг верха 2 мм) обязана не попадать в Tier A"
    );
    assert!(
        tilted_analytic.chord_error_m >= 1.99e-3,
        "chord_error_m ({}) обязана перекрывать сдвиг 2 мм, схлопнутый ifc-lite 41.1",
        tilted_analytic.chord_error_m
    );
    assert!(
        matches!(
            tilted_analytic.refine_source,
            Some(AnalyticRefineSource::RawBrepStep { .. })
        ),
        "схлопнутая ifc-lite наклонная экструзия обязана сохранять RawBrepStep для Tier C"
    );
    let meta = make_shard_meta(
        "AR_TiltedTall",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        tilted_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(bundle.output.diagnostics.failed_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_a_count, 0);
    assert_eq!(bundle.output.diagnostics.tier_b_count, 1);
    let col = find_entry_by_step(&bundle.tlas, 35)?;
    assert_eq!(col.quality, GeometryQuality::Approximate);
    let TlasPartKind::Mesh { chord_error_m, .. } = bundle.tlas.parts_of(col)[0].kind else {
        return Err(fail("ожидалась часть Mesh для наклонной колонны"));
    };
    assert!(
        chord_error_m >= 1.99e-3,
        "chord_error_m в TLAS ({chord_error_m}) обязана перекрывать 2 мм сдвиг"
    );

    // (б) Наклон `2e-3 рад` на высоте 50 м (выше порога `1e-3` ifc-lite) -> реальный сдвиг ~0.10 м.
    let shear_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCDIRECTION((0.002,0.,1.));\n\
         #31=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #32=IFCEXTRUDEDAREASOLID(#31,$,#30,50.);\n\
         #33=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#32));\n\
         #34=IFCPRODUCTDEFINITIONSHAPE($,$,(#33));\n\
         #35=IFCCOLUMN('0NormaCoreShr0000035',$,'Колонна-Сдвиг50м',$,$,#15,#34,$,.NOTDEFINED.);\n\
         #36=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreShr0000036',$,$,$,(#35),#16);\n",
    );
    let shear_meta = make_shard_meta(
        "AR_ShearTall",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let shear_bundle = ingest_single_bundle(
        shear_ifc.as_bytes(),
        DVec3::ZERO,
        &shear_meta,
        &IngestConfig::default(),
    )?;
    assert_eq!(shear_bundle.output.diagnostics.failed_count, 0);
    assert_eq!(shear_bundle.output.diagnostics.tier_a_count, 0);
    let shear_col = find_entry_by_step(&shear_bundle.tlas, 35)?;
    let x_span = shear_col.aabb.max().x - shear_col.aabb.min().x;
    assert!(
        x_span > 0.4 + 0.09,
        "Tier B AABB наклонной колонны (2e-3 × 50 м) обязан отражать сдвиг ~0.1 м по X (получено {x_span})"
    );

    // (в) Битый `IfcMappedItem`, указывающий в слоте 0 на `IfcProductDefinitionShape` вместо `IfcRepresentationMap`.
    let bad_mapped_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#40=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.5,0.5);\n\
         #41=IFCEXTRUDEDAREASOLID(#40,$,#7,2.);\n\
         #42=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#41));\n\
         #43=IFCPRODUCTDEFINITIONSHAPE($,#42,());\n\
         #44=IFCCARTESIANTRANSFORMATIONOPERATOR3D($,$,#4,1.,$);\n\
         #45=IFCMAPPEDITEM(#43,#44);\n\
         #46=IFCSHAPEREPRESENTATION(#6,'Body','MappedRepresentation',(#45));\n\
         #47=IFCPRODUCTDEFINITIONSHAPE($,$,(#46));\n\
         #48=IFCCOLUMN('0NormaCoreBmi0000048',$,'Колонна-БитыйMapped',$,$,#15,#47,$,.NOTDEFINED.);\n\
         #49=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreBmi0000049',$,$,$,(#48),#16);\n",
    );
    let bad_res = run_analytic_extract_for_step(bad_mapped_ifc.as_bytes(), 48, false, false, 0)?;
    assert!(
        bad_res.tier_a_parts.is_empty(),
        "IfcMappedItem со ссылкой не на IfcRepresentationMap обязан отклоняться из Tier A"
    );
    Ok(())
}

/// Прямой тест публичного трейта `StepSpanLookup`: `ColumnarEntityIndex`, `&Arc<T>`,
/// `&dyn StepSpanLookup`, а также защита от паники на враждебной неидемпотентной реализации.
#[test]
fn step_span_lookup_columnar_dyn_arc_and_non_idempotent_panic_safe() -> TestResult {
    use ifc_lite_core::ColumnarEntityIndex;
    use normacore_geo::{StepSpanLookup, extract_minimal_step_subgraph};
    use std::cell::Cell;
    use std::sync::Arc;

    // Враждебная неидемпотентная реализация: при первом обращении к ID отдаёт валидный срез,
    // а при любом повторном обращении (если код вызывает `span_of` > 1 раза) — out-of-bounds.
    struct FlakyLookup<'a> {
        inner: &'a ColumnarEntityIndex,
        seen_root: Cell<bool>,
    }
    impl StepSpanLookup for FlakyLookup<'_> {
        fn span_of(&self, step_id: u32) -> Option<(usize, usize)> {
            if step_id == 34 && self.seen_root.replace(true) {
                return Some((usize::MAX - 4, usize::MAX));
            }
            self.inner.span_of(step_id)
        }
    }

    let ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.5,0.5);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,2.);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n\
         #33=IFCPRODUCTDEFINITIONSHAPE($,$,(#32));\n\
         #34=IFCCOLUMN('0NormaCoreSsl0000034',$,'Колонна-Lookup',$,$,#15,#33,$,.NOTDEFINED.);\n",
    );
    let bytes = ifc.as_bytes();
    let rel = scan_ifc_relations(bytes)?;

    // Строим `ColumnarEntityIndex` напрямую из отсканированных срезов.
    let mut rows: Vec<(u32, u32, u32)> = rel
        .entity_spans
        .iter()
        .map(|(&id, &(s, e))| Ok((id, u32::try_from(s)?, u32::try_from(e.saturating_sub(s))?)))
        .collect::<TestResult<_>>()?;
    rows.sort_unstable_by_key(|r| r.0);
    let (mut ids, mut starts, mut lengths) = (Vec::new(), Vec::new(), Vec::new());
    for (id, s, l) in rows {
        ids.push(id);
        starts.push(s);
        lengths.push(l);
    }
    let col = Arc::new(
        ColumnarEntityIndex::from_owned_columns(ids, starts, lengths)
            .map_err(|e| fail(format!("ошибка ColumnarEntityIndex: {e}")))?,
    );

    // 1. Вызов через `&ColumnarEntityIndex`, `&Arc<ColumnarEntityIndex>`, `&dyn StepSpanLookup` и `&&dyn StepSpanLookup` (`impl for &T`).
    let sub_ref = extract_minimal_step_subgraph(bytes, 34, rel.project_id, col.as_ref(), 65_536)?;
    let sub_arc = extract_minimal_step_subgraph(bytes, 34, rel.project_id, &col, 65_536)?;
    let dyn_lookup: &dyn StepSpanLookup = col.as_ref();
    let sub_dyn = extract_minimal_step_subgraph(bytes, 34, rel.project_id, dyn_lookup, 65_536)?;
    let sub_ref_dyn =
        extract_minimal_step_subgraph(bytes, 34, rel.project_id, &dyn_lookup, 65_536)?;
    assert_eq!(sub_ref.as_ref(), sub_arc.as_ref());
    assert_eq!(sub_ref.as_ref(), sub_dyn.as_ref());
    assert_eq!(sub_ref.as_ref(), sub_ref_dyn.as_ref());
    let text = std::str::from_utf8(sub_ref.as_ref())?;
    assert!(text.contains("#34=IFCCOLUMN("));

    // 2. Проверка неидемпотентной реализации `FlakyLookup` без паники и повторного вызова `span_of`.
    let flaky = FlakyLookup {
        inner: col.as_ref(),
        seen_root: Cell::new(false),
    };
    let sub_flaky = extract_minimal_step_subgraph(bytes, 34, rel.project_id, &flaky, 65_536)?;
    assert_eq!(sub_flaky.as_ref(), sub_ref.as_ref());

    // 3. Отсутствующий `root_product_id` возвращает `Err(InvalidGeometry)` без паники.
    let missing = extract_minimal_step_subgraph(bytes, 999_999, rel.project_id, &col, 65_536);
    assert!(matches!(missing, Err(GeoError::InvalidGeometry(_))));
    Ok(())
}

/// Проверяет: (а) `' Body-FallBack '` с пробелами вокруг идентификатора учитывается в кривизне;
/// (б) пустое не-body представление `'Axis'` (`Items = ()`) + криволинейный `'Body-FallBack'`
/// (когда `item_ids.is_empty()` и `can_tier_a == true`) также обходит `fallback_ids`.
#[test]
fn trimmed_body_fallback_and_empty_preferred_tier_preserve_curvature() -> TestResult {
    let expected_chord = circle_chord_error(0.5, 36);

    // (а) Пустой `Body` + `' Body-FallBack '` с пробелами.
    let trimmed_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#50=IFCCARTESIANPOINTLIST3D(((0.,0.,0.),(1.,0.,0.),(0.,1.,0.)));\n\
         #51=IFCTRIANGULATEDFACESET(#50,$,$,(),$);\n\
         #52=IFCSHAPEREPRESENTATION(#6,'Body','Tessellation',(#51));\n\
         #53=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.5);\n\
         #54=IFCEXTRUDEDAREASOLID(#53,$,#7,3.);\n\
         #55=IFCSHAPEREPRESENTATION(#6,' Body-FallBack ','SweptSolid',(#54));\n\
         #56=IFCPRODUCTDEFINITIONSHAPE($,$,(#52,#55));\n\
         #60=IFCCOLUMN('0NormaCoreTrm0000060',$,'Колонна-ПробелыFallback',$,$,#15,#56,$,.NOTDEFINED.);\n\
         #61=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreTrm0000061',$,$,$,(#60),#16);\n",
    );
    let trimmed_res =
        run_analytic_extract_for_step(trimmed_ifc.as_bytes(), 60, false, true, 65_536)?;
    assert_eq!(trimmed_res.tier_a_parts.len(), 0);
    assert!(
        trimmed_res.chord_error_m >= expected_chord - 1e-12,
        "пробелы вокруг ' Body-FallBack ' не должны терять кривизну: {}",
        trimmed_res.chord_error_m
    );

    // (б) `IfcStructuralCurveMember` с пустым `Body` + пустым не-body `Preferred` (`IfcTopologyRepresentation`)
    // и резервным `'Body-FallBack'` (цилиндр `r = 0.5 м`): `item_ids` пуст и `can_tier_a == true`,
    // но `fallback_ids` обязан обходиться!
    let empty_preferred_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#51=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',());\n\
         #52=IFCTOPOLOGYREPRESENTATION(#6,'Reference','Edge',());\n\
         #53=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.5);\n\
         #54=IFCEXTRUDEDAREASOLID(#53,$,#7,3.);\n\
         #55=IFCSHAPEREPRESENTATION(#6,'Body-FallBack','SweptSolid',(#54));\n\
         #56=IFCPRODUCTDEFINITIONSHAPE($,$,(#51,#52,#55));\n\
         #60=IFCSTRUCTURALCURVEMEMBER('0NormaCoreEpr0000060',$,'Стержень-ПустойRef',$,$,#15,#56,.RIGID_JOINED_MEMBER.,#7);\n",
    );
    let empty_pref_res =
        run_analytic_extract_for_step(empty_preferred_ifc.as_bytes(), 60, false, true, 65_536)?;
    assert_eq!(empty_pref_res.tier_a_parts.len(), 0);
    assert!(
        empty_pref_res.chord_error_m >= expected_chord - 1e-12,
        "пустой не-body Preferred + Body-FallBack обязан обходить fallback_ids: {}",
        empty_pref_res.chord_error_m
    );
    assert!(matches!(
        empty_pref_res.refine_source,
        Some(AnalyticRefineSource::RawBrepStep { .. })
    ));
    Ok(())
}

/// Проверяет компенсацию порога `1e-3` `ifc-lite 41.1` и аддитивное сложение `prof_err + tilt_err`:
/// (а) наклонная полая труба `IfcCircleHollowProfileDef` (`R = 0.05 м`, `Depth = 20 м`, `axis = (0.0009, 0, 1)`);
/// (б) наклонный цилиндр `IfcCircleProfileDef` (`R = 0.5 м`, `Depth = 20 м`, `axis = (0.0005, 0, 1)`).
#[test]
fn tilted_hollow_and_circular_extrusions_sum_profile_and_tilt_errors() -> TestResult {
    // (а) Полая труба: сагитта 0.19 мм + сдвиг верха 18.0 мм -> `chord_error_m >= 18.1 мм`.
    let hollow_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCDIRECTION((0.0009,0.,1.));\n\
         #31=IFCCIRCLEHOLLOWPROFILEDEF(.AREA.,$,$,0.05,0.005);\n\
         #32=IFCEXTRUDEDAREASOLID(#31,$,#30,20.);\n\
         #33=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#32));\n\
         #34=IFCPRODUCTDEFINITIONSHAPE($,$,(#33));\n\
         #35=IFCPIPESEGMENT('0NormaCoreHlw0000035',$,'Труба-ПолаяНаклон',$,$,#15,#34,$,.NOTDEFINED.);\n\
         #36=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreHlw0000036',$,$,$,(#35),#16);\n",
    );
    let hollow_prof = circle_chord_error(0.05, 36);
    let hollow_res = run_analytic_extract_for_step(hollow_ifc.as_bytes(), 35, false, true, 65_536)?;
    assert_eq!(hollow_res.tier_a_parts.len(), 0);
    assert!(
        hollow_res.chord_error_m >= hollow_prof + 0.017_99,
        "полая наклонная труба обязана суммировать сагитту ({hollow_prof}) и сдвиг 18 мм, получено {}",
        hollow_res.chord_error_m
    );
    assert!(matches!(
        hollow_res.refine_source,
        Some(AnalyticRefineSource::RawBrepStep { .. })
    ));

    // (б) Полный круглый цилиндр: сагитта `circle_chord_error(0.5, 36) ≈ 1.9 мм` + сдвиг 10.0 мм.
    let circle_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCDIRECTION((0.0005,0.,1.));\n\
         #31=IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.5);\n\
         #32=IFCEXTRUDEDAREASOLID(#31,$,#30,20.);\n\
         #33=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#32));\n\
         #34=IFCPRODUCTDEFINITIONSHAPE($,$,(#33));\n\
         #35=IFCCOLUMN('0NormaCoreClr0000035',$,'Колонна-КругНаклон',$,$,#15,#34,$,.NOTDEFINED.);\n\
         #36=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreClr0000036',$,$,$,(#35),#16);\n",
    );
    let circle_prof = circle_chord_error(0.5, 36);
    let circle_res = run_analytic_extract_for_step(circle_ifc.as_bytes(), 35, false, true, 65_536)?;
    assert_eq!(circle_res.tier_a_parts.len(), 0);
    assert!(
        circle_res.chord_error_m >= circle_prof + 0.009_99,
        "круглый наклонный цилиндр обязан суммировать сагитту ({circle_prof}) и сдвиг 10 мм, получено {}",
        circle_res.chord_error_m
    );
    Ok(())
}

/// Проверяет: (а) продукт с > `MAX_REPS_PER_PRODUCT` представлений переводится в `Failed` с инкрементом
/// `budget_refusal_events >= 1`; (б) `generate_mega_bim_federation(1, u32::MAX, 1, ...)` мгновенно
/// отклоняется с `BudgetExceeded` до аллокации вектора этажей.
#[test]
fn oversized_reps_counts_budget_refusal_and_mega_bim_rejects_excess_storeys() -> TestResult {
    let mut reps = String::from(
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,3.);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n",
    );
    let mut rep_refs = String::new();
    for i in 0..70u32 {
        if i > 0 {
            rep_refs.push(',');
        }
        rep_refs.push_str("#32");
    }
    let _ = write!(
        reps,
        "#33=IFCPRODUCTDEFINITIONSHAPE($,$,({rep_refs}));\n\
         #34=IFCCOLUMN('0NormaCoreRep0000034',$,'Колонна-70Reps',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #35=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreRep0000035',$,$,$,(#34),#16);\n"
    );
    let ifc = build_minimal_ifc(DEFAULT_METRE_UNITS, &reps);
    let meta = make_shard_meta(
        "AR_ManyReps",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle =
        ingest_single_bundle(ifc.as_bytes(), DVec3::ZERO, &meta, &IngestConfig::default())?;
    let col = find_entry_by_step(&bundle.tlas, 34)?;
    assert_eq!(col.quality, GeometryQuality::Failed);
    assert!(
        bundle.output.diagnostics.budget_refusal_events >= 1,
        "Err(BudgetExceeded) из try_extract_tier_a_and_meta обязан инкрементировать budget_refusal_events"
    );

    // Отказ до аллокации ~16 ГБ `storey_ids` при `storeys = u32::MAX` и отказ по `MAX_PORT_ENDPOINTS`.
    let mega_out =
        generate_mega_bim_federation(1, u32::MAX, 1, MemoryBudget::default_workstation());
    assert!(matches!(mega_out, Err(GeoError::BudgetExceeded(_))));
    let ep_ovf =
        generate_mega_bim_federation(1_000_000, 1_000, 4, MemoryBudget::default_workstation());
    assert!(matches!(ep_ovf, Err(GeoError::BudgetExceeded(_))));
    Ok(())
}

/// Проверяет точный отбор резервных тиров `BodyTier::Mapped | BodyTier::FallBack`:
/// (а) плоская стена с проёмом и безымянным 2D `Curve2D` не получает ложную ~10-см кривизну;
/// (б) валидный отвод `SweptArc` со штатным `Body-FallBack` сохраняет `AnalyticRefineSource::SweptArc`;
/// (в) битый `Items = *` в `Body-FallBack` выставляет `chord_error_m >= 2 мм` (Fail-Closed).
#[test]
fn fallback_tier_strict_selection_preserves_flat_voided_wall_and_swept_arc() -> TestResult {
    // (а) Плоская стена `10×0.25×3 м` с прямоугольным проёмом и 2D-представлением `($, 'Curve2D')`.
    let flat_wall_with_2d_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#70=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Plan',2,1.E-5,#5,$);\n\
         #71=IFCCARTESIANPOINT((0.,0.));\n\
         #72=IFCCARTESIANPOINT((10.,0.));\n\
         #73=IFCPOLYLINE((#71,#72));\n\
         #74=IFCSHAPEREPRESENTATION(#70,$,'Curve2D',(#73));\n\
         #30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,10.,0.25);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,3.);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n\
         #33=IFCPRODUCTDEFINITIONSHAPE($,$,(#32,#74));\n\
         #34=IFCWALL('0NormaCoreF2d0000034',$,'Стена-Плоская2D',$,$,#15,#33,$,.NOTDEFINED.);\n\
         #35=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,1.,0.5);\n\
         #36=IFCEXTRUDEDAREASOLID(#35,$,#7,2.);\n\
         #37=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#36));\n\
         #38=IFCPRODUCTDEFINITIONSHAPE($,$,(#37));\n\
         #39=IFCOPENINGELEMENT('0NormaCoreF2d0000039',$,'Проём-Плоский',$,$,#15,#38,$,.OPENING.);\n\
         #40=IFCRELVOIDSELEMENT('0NormaCoreF2d0000040',$,$,$,#34,#39);\n\
         #41=IFCRELCONTAINEDINSPATIALSTRUCTURE('0NormaCoreF2d0000041',$,$,$,(#34),#16);\n",
    );
    let wall_res =
        run_analytic_extract_for_step(flat_wall_with_2d_ifc.as_bytes(), 34, true, true, 65_536)?;
    assert!(
        !wall_res.has_unbounded_curvature && wall_res.chord_error_m == 0.0,
        "безымянный 2D Curve2D не должен вешать ложную кривизну на плоскую стену с проёмом: err={}, unbounded={}",
        wall_res.chord_error_m,
        wall_res.has_unbounded_curvature
    );
    let meta = make_shard_meta(
        "AR_FlatWall2D",
        FederationDiscipline::Architecture,
        ShardCoordMode::GeoreferencedWorld,
        DVec3::ZERO,
    );
    let bundle = ingest_single_bundle(
        flat_wall_with_2d_ifc.as_bytes(),
        DVec3::ZERO,
        &meta,
        &IngestConfig::default(),
    )?;
    let wall = find_entry_by_step(&bundle.tlas, 34)?;
    assert_eq!(wall.quality, GeometryQuality::Exact);

    // (б) Дуговой отвод `SweptArc` + штатный `Body-FallBack` (`Tessellation`) не теряет `SweptArc`.
    let arc_with_fb_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCCARTESIANPOINT((0.,0.,0.));\n\
         #31=IFCAXIS2PLACEMENT3D(#30,$,$);\n\
         #32=IFCCIRCLE(#31,0.5);\n\
         #33=IFCTRIMMEDCURVE(#32,(IFCPARAMETERVALUE(0.)),(IFCPARAMETERVALUE(1.5707963267948966)),.T.,.PARAMETER.);\n\
         #34=IFCSWEPTDISKSOLID(#33,0.05,$,$,$);\n\
         #35=IFCSHAPEREPRESENTATION(#6,'Body','AdvancedSweptSolid',(#34));\n\
         #36=IFCCARTESIANPOINTLIST3D(((0.,0.,0.),(1.,0.,0.),(0.,1.,0.)));\n\
         #37=IFCTRIANGULATEDFACESET(#36,$,$,((1,2,3)),$);\n\
         #38=IFCSHAPEREPRESENTATION(#6,'Body-FallBack','Tessellation',(#37));\n\
         #39=IFCPRODUCTDEFINITIONSHAPE($,$,(#35,#38));\n\
         #40=IFCPIPESEGMENT('0NormaCoreArc0000040',$,'Отвод-СFallback',$,$,#15,#39,$,.NOTDEFINED.);\n",
    );
    let arc_res =
        run_analytic_extract_for_step(arc_with_fb_ifc.as_bytes(), 40, false, true, 65_536)?;
    assert!(
        matches!(
            arc_res.refine_source,
            Some(AnalyticRefineSource::SweptArc { .. })
        ),
        "штатный Body-FallBack не должен уничтожать AnalyticRefineSource::SweptArc: {:?}",
        arc_res.refine_source
    );

    // (в) Битый слот `Items = *` в `Body-FallBack` переводит анализ в Fail-Closed (`>= 2 мм`).
    let bad_fb_items_ifc = build_minimal_ifc(
        DEFAULT_METRE_UNITS,
        "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,$,0.4,0.4);\n\
         #31=IFCEXTRUDEDAREASOLID(#30,$,#7,3.);\n\
         #32=IFCSHAPEREPRESENTATION(#6,'Body','SweptSolid',(#31));\n\
         #33=IFCSHAPEREPRESENTATION(#6,'Body-FallBack','Tessellation',*);\n\
         #34=IFCPRODUCTDEFINITIONSHAPE($,$,(#32,#33));\n\
         #35=IFCCOLUMN('0NormaCoreBfb0000035',$,'Колонна-БитыйFallback',$,$,#15,#34,$,.NOTDEFINED.);\n",
    );
    let bad_fb_res =
        run_analytic_extract_for_step(bad_fb_items_ifc.as_bytes(), 35, false, false, 0)?;
    assert_eq!(bad_fb_res.tier_a_parts.len(), 0);
    assert!(bad_fb_res.chord_error_m >= COMPLEX_CURVE_CHORD_ERROR_M);
    Ok(())
}
