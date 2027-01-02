//! Пошардовый `IFC`-инжест в `ModelFederation` поверх `ifc-lite-{core,geometry} 41.1`.
//!
//! Гарантирует точность `f64` с единым `federation_origin`, строгий Fail-Closed дренаж
//! CSG/бюджета/проёмов внутри `with_product_csg_scope`, маршрутизацию Tier A -> Tier B (`BlasStore`),
//! пост-проход `IfcRelAggregates` снизу вверх и атомарную регистрацию шарда.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use glam::DVec3;
use ifc_lite_core::{EntityDecoder, extract_length_unit_scale};
use ifc_lite_geometry::{GeometryRouter, RouterConfig, kernel};
use normacore_core::{EntityId, GeometryQuality, ModelFederation, ShardId, ShardRegistration};
use twox_hash::XxHash3_64;

use crate::blas_store::BlasStore;
use crate::ifc_analytic::{AnalyticExtractContext, try_extract_tier_a_and_meta};
use crate::ifc_ingest_helpers::{
    ingest_mesh_to_part, map_step_pairs, maybe_push_tier_a_endpoints, maybe_push_tier_b_endpoints,
    resolve_aggregates_bottom_up, resolve_entity_pose, storey_for_z_slice, union_parts_aabb,
};
use crate::ifc_relations::{IfcRelationsIndex, scan_ifc_relations};
use crate::ingest_types::{
    DoorFillingLink, IngestConfig, IngestDiagnostics, ShardIngestOutput, ShardMeta,
    SpaceBoundaryLink, StoreyInfo,
};
use crate::model::{AnalyticRefineSource, TlasEntry, TlasPart};
use crate::primitives::Aabb3;
use crate::types::{GeoError, MAX_STOREYS, StoreyId, compute_shard_rtc};

/// Глобальная сериализация установки процессных лимитов `ifc-lite-geometry::kernel::budget`.
static CSG_BUDGET_LOCK: Mutex<()> = Mutex::new(());

/// RAII-страж глобальных лимитов `CSG` в `ifc-lite-geometry::kernel::budget`.
struct CsgBudgetGuard {
    /// Захваченная блокировка сериализации процессного бюджета.
    _lock: MutexGuard<'static, ()>,
    /// Прежние лимиты `(op_cap, element_cap)`, восстанавливаемые при выходе.
    prev: (Option<u64>, Option<u64>),
}

impl CsgBudgetGuard {
    /// Захватывает блокировку, сохраняет прежние лимиты `CSG` и устанавливает новые из `cfg`.
    fn enter(cfg: &IngestConfig) -> Self {
        let lock = CSG_BUDGET_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = (kernel::budget::cap(), kernel::budget::element_cap());
        kernel::budget::set_cap(Some(cfg.budget_op_cap));
        kernel::budget::set_element_cap(Some(cfg.budget_element_cap));
        Self { _lock: lock, prev }
    }
}

impl Drop for CsgBudgetGuard {
    fn drop(&mut self) {
        kernel::budget::set_cap(self.prev.0);
        kernel::budget::set_element_cap(self.prev.1);
    }
}

/// Инжестирует один `IFC`-шард (`ModelShard`) в `BlasStore` и атомарно регистрирует его в `federation`.
///
/// При любой ошибке (`InvalidGeometry`, `BudgetExceeded`, `Federation`) состояние `federation`
/// не изменяется. Для элементов с проёмами обязательно вызывается `process_element_with_voids_parts`,
/// а диагностики `CSG`/бюджета/невырезанных проёмов дренируются строго внутри `with_product_csg_scope`.
pub fn ingest_ifc_shard(
    content: &[u8],
    meta: &ShardMeta,
    federation: &mut ModelFederation,
    blas_store: &mut BlasStore,
    config: &IngestConfig,
) -> Result<ShardIngestOutput, GeoError> {
    if config.max_ifc_bytes == 0
        || config.budget_op_cap == 0
        || config.budget_element_cap == 0
        || config.chord_segments_default < 3
        || config.max_shard_parts == 0
    {
        return Err(GeoError::InvalidGeometry(
            "некорректные параметры IngestConfig",
        ));
    }
    if content.len() > config.max_ifc_bytes {
        return Err(GeoError::BudgetExceeded(
            "размер IFC-файла превышает IngestConfig::max_ifc_bytes",
        ));
    }
    if federation.shards().iter().any(|s| s.name == meta.name) {
        return Err(GeoError::Federation(
            normacore_core::FederationError::DuplicateShardName(meta.name.clone()),
        ));
    }
    let rtc = compute_shard_rtc(
        federation.federation_origin(),
        meta.local_origin_offset,
        meta.coord_mode,
    )?;

    let mut decoder = EntityDecoder::new(content);
    let relations = scan_ifc_relations(content, &mut decoder)?;
    let unit_scale = resolve_unit_scale(&mut decoder, relations.project_id)?;

    let mut router = GeometryRouter::from_config(RouterConfig {
        unit_scale,
        rtc_offset: (rtc.x, rtc.y, rtc.z),
        local_frame: Some(true),
        ..RouterConfig::default()
    });
    router.enable_content_dedup_shared(GeometryRouter::new_dedup_cache());
    if router.length_unit_refused() {
        return Err(GeoError::InvalidGeometry(
            "единица длины IFC отклонена геометрическим роутером",
        ));
    }

    let _budget_guard = CsgBudgetGuard::enter(config);
    let (storeys, storey_step_to_id) =
        build_shard_storeys(&relations, &mut decoder, &router, unit_scale, rtc)?;
    let mut sorted_storeys: Vec<(f64, StoreyId)> =
        storeys.iter().map(|s| (s.elevation_m, s.id)).collect();
    sorted_storeys.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.0.cmp(&b.1.0)));

    let entity_offset = federation.total_entities();
    let entity_count = u32::try_from(relations.product_ids.len())
        .map_err(|_| GeoError::BudgetExceeded("число элементов шарда превышает u32"))?;
    let _ = entity_offset
        .checked_add(entity_count)
        .ok_or(GeoError::Federation(
            normacore_core::FederationError::EntityCountOverflow,
        ))?;

    let (step_to_entity, step_to_entry_idx) =
        allocate_entity_maps(&relations.product_ids, entity_offset)?;
    let mut entries = Vec::with_capacity(relations.product_ids.len());
    let (mut parts, mut refine_sources, mut port_endpoints) =
        (Vec::new(), HashMap::new(), Vec::new());
    let (mut diagnostics, mut brep_budget_remaining) =
        (IngestDiagnostics::default(), config.max_shard_brep_bytes);

    for &(step_id, kind) in &relations.product_ids {
        let Some(&entity_id) = step_to_entity.get(&step_id) else {
            continue;
        };
        let Some(&(start, end)) = relations.entity_spans.get(&step_id) else {
            return Err(GeoError::InvalidGeometry("отсутствует диапазон STEP"));
        };
        let entity = decoder
            .decode_at_uncached(start, end)
            .map_err(|_| GeoError::InvalidGeometry("ошибка декодирования продукта IFC"))?;
        let has_voids = relations.voids_by_host.contains_key(&step_id);
        let has_rep = entity.get_ref(6).is_some();
        let system_id = relations.system_of_product.get(&step_id).copied();
        let explicit_storey = relations
            .storey_of_product
            .get(&step_id)
            .and_then(|st_step| storey_step_to_id.get(st_step).copied());
        let base_pose = resolve_entity_pose(&router, &entity, &mut decoder, rtc);
        let point_aabb = Aabb3::try_new(base_pose.translation, base_pose.translation)?;
        let part_offset = u32::try_from(parts.len())
            .map_err(|_| GeoError::BudgetExceeded("число частей шарда превышает u32"))?;

        // Собирает `TlasEntry` элемента с Z-fallback этажа по центру `aabb`, если этаж не задан явно.
        let make_entry = |quality, aabb: Aabb3, part_count| TlasEntry {
            entity_id,
            quality,
            kind,
            pose: base_pose,
            aabb,
            storey: explicit_storey
                .unwrap_or_else(|| storey_for_z_slice(&sorted_storeys, aabb.center().z)),
            class_id: None,
            system_id,
            step_id,
            part_offset,
            part_count,
        };

        // Элемент без собственного `Representation`: всегда `Failed` до пост-прохода `IfcRelAggregates`.
        if !has_rep {
            entries.push(make_entry(GeometryQuality::Failed, point_aabb, 0));
            continue;
        }

        let ctx = AnalyticExtractContext {
            has_voids,
            rtc,
            chord_segments: config.chord_segments_default,
            capture_brep: config.capture_brep_subgraphs,
            content,
            project_id: relations.project_id,
            spans: &relations.entity_spans,
            max_brep_bytes_remaining: brep_budget_remaining,
        };
        let Ok(res) = try_extract_tier_a_and_meta(&entity, &mut decoder, &router, &ctx) else {
            entries.push(make_entry(GeometryQuality::Failed, point_aabb, 0));
            continue;
        };
        brep_budget_remaining = brep_budget_remaining.saturating_sub(res.brep_bytes_used);

        // Ветка Tier A: элемент целиком представлен аналитическими примитивами без вырезов.
        if !res.tier_a_parts.is_empty() {
            check_parts_limit(parts.len(), res.tier_a_parts.len(), config.max_shard_parts)?;
            let part_count = u16::try_from(res.tier_a_parts.len())
                .map_err(|_| GeoError::BudgetExceeded("число частей элемента превышает u16"))?;
            for &part in &res.tier_a_parts {
                parts.push(part);
                maybe_push_tier_a_endpoints(entity_id, kind, system_id, &part, &mut port_endpoints);
            }
            let aabb = union_parts_aabb(&res.tier_a_parts, base_pose.translation)?;
            diagnostics.tier_a_count = diagnostics.tier_a_count.saturating_add(1);
            entries.push(make_entry(GeometryQuality::Exact, aabb, part_count));
            continue;
        }

        // Ветка Tier B: тесселяция и булевы вырезы проёмов через `ifc-lite-geometry`.
        let (chord_error_m, refine_arc) = (res.chord_error_m, res.refine_source.map(Arc::new));
        let outcome =
            run_product_mesh_scope(&router, &entity, &mut decoder, &relations.voids_by_host);
        let (csg_failed, opening_failed, unsupported_failed) = outcome.flags;
        let csg_ev = csg_failed || (unsupported_failed && !has_voids);
        let open_ev = opening_failed || (unsupported_failed && has_voids);
        diagnostics.csg_failure_events = diagnostics
            .csg_failure_events
            .saturating_add(usize::from(csg_ev));
        diagnostics.budget_refusal_events = diagnostics
            .budget_refusal_events
            .saturating_add(outcome.budget_total);
        diagnostics.failed_opening_events = diagnostics
            .failed_opening_events
            .saturating_add(u64::from(open_ev));

        let mut failed = outcome.meshes.is_err()
            || csg_failed
            || outcome.budget_total > 0
            || opening_failed
            || unsupported_failed;
        let mut elem_parts: Vec<TlasPart> = Vec::new();
        if !failed && let Ok(meshes) = outcome.meshes {
            for mesh in &meshes {
                if mesh.positions.is_empty() || mesh.indices.is_empty() {
                    continue;
                }
                if let Ok(part) = ingest_mesh_to_part(mesh, rtc, chord_error_m, blas_store) {
                    elem_parts.push(part);
                    check_parts_limit(parts.len(), elem_parts.len(), config.max_shard_parts)?;
                } else {
                    failed = true;
                    break;
                }
            }
            if elem_parts.is_empty() {
                failed = true;
            }
        }

        if failed {
            entries.push(make_entry(GeometryQuality::Failed, point_aabb, 0));
            continue;
        }

        let part_count = u16::try_from(elem_parts.len())
            .map_err(|_| GeoError::BudgetExceeded("число частей элемента превышает u16"))?;
        // Для многочастного элемента не прикрепляем аналитику `CircularExtrusion`/`SweptArc`
        // ко всем частям подряд — сохраняем только `RawBrepStep` всего продукта.
        let attach_refine = refine_arc.filter(|src| {
            elem_parts.len() == 1
                || matches!(src.as_ref(), AnalyticRefineSource::RawBrepStep { .. })
        });
        let aabb = union_parts_aabb(&elem_parts, base_pose.translation)?;
        for part in &elem_parts {
            let local_part_idx = u32::try_from(parts.len())
                .map_err(|_| GeoError::BudgetExceeded("индекс части превышает u32"))?;
            parts.push(*part);
            if let Some(ref src) = attach_refine {
                refine_sources.insert(local_part_idx, Arc::clone(src));
            }
        }
        maybe_push_tier_b_endpoints(entity_id, kind, system_id, &aabb, &mut port_endpoints);
        let quality = if chord_error_m > 0.0 {
            GeometryQuality::Approximate
        } else {
            GeometryQuality::Exact
        };
        diagnostics.tier_b_count = diagnostics.tier_b_count.saturating_add(1);
        entries.push(make_entry(quality, aabb, part_count));
    }

    resolve_aggregates_bottom_up(
        &relations,
        &step_to_entry_idx,
        &mut entries,
        &mut parts,
        &mut refine_sources,
        &mut diagnostics,
        config.max_shard_parts,
    )?;
    diagnostics.failed_count = entries
        .iter()
        .filter(|e| e.quality == GeometryQuality::Failed)
        .count();

    let port_edges = map_step_pairs(&relations.port_edges, &step_to_entity);
    let aggregate_pairs = map_step_pairs(&relations.aggregate_pairs, &step_to_entity);
    let space_boundaries = relations
        .space_boundaries
        .iter()
        .filter_map(|&(sp, el, is_external)| {
            Some(SpaceBoundaryLink {
                space_id: *step_to_entity.get(&sp)?,
                element_id: *step_to_entity.get(&el)?,
                is_external,
            })
        })
        .collect();
    let door_fillings = relations
        .door_fillings
        .iter()
        .filter_map(|&(fill, op, host)| {
            Some(DoorFillingLink {
                filling_id: *step_to_entity.get(&fill)?,
                opening_id: *step_to_entity.get(&op)?,
                host_id: *step_to_entity.get(&host)?,
            })
        })
        .collect();

    let shard_id: ShardId = federation.register_shard(ShardRegistration {
        name: meta.name.clone(),
        discipline: meta.discipline.clone(),
        source_schema: meta.source_schema,
        content_hash_xxh3: XxHash3_64::oneshot(content),
        entity_count,
        local_origin_offset: meta.local_origin_offset,
    })?;

    Ok(ShardIngestOutput {
        shard_id,
        entries,
        parts,
        refine_sources,
        storeys,
        port_edges,
        port_endpoints,
        aggregate_pairs,
        space_boundaries,
        door_fillings,
        diagnostics,
    })
}

/// Проверяет, что добавление `add` частей не превысит `max_shard_parts`.
fn check_parts_limit(cur: usize, add: usize, max: usize) -> Result<(), GeoError> {
    if cur.checked_add(add).is_none_or(|n| n > max) {
        return Err(GeoError::BudgetExceeded(
            "превышен лимит частей шарда max_shard_parts",
        ));
    }
    Ok(())
}

/// Результат тесселяции одного продукта и дренажа всех 5 Fail-Closed диагностик.
struct ProductMeshOutcome {
    /// Результат тесселяции мешей продукта.
    meshes: ifc_lite_geometry::Result<Vec<ifc_lite_geometry::Mesh>>,
    /// Суммарное число отказов по бюджету `kernel::budget`.
    budget_total: u64,
    /// Флаги отказов `(csg_failed, opening_failed, unsupported_failed)`.
    flags: (bool, bool, bool),
}

/// Выполняет тесселяцию одного продукта и дренирует все 5 диагностик строго внутри CSG-scope.
fn run_product_mesh_scope(
    router: &GeometryRouter,
    entity: &ifc_lite_core::DecodedEntity,
    decoder: &mut EntityDecoder,
    voids_by_host: &HashMap<u32, Vec<u32>>,
) -> ProductMeshOutcome {
    router.with_product_csg_scope(|| {
        let _elem_budget = kernel::budget::enter_element();
        let mut single_void = rustc_hash::FxHashMap::default();
        if let Some(ops) = voids_by_host.get(&entity.id) {
            single_void.insert(entity.id, ops.clone());
        }
        let meshes = router.process_element_with_voids_parts(entity, decoder, &single_void);
        let csg_failed = match router.finish_product_failures() {
            Ok(pf) => !pf.records.is_empty() || !pf.items.is_empty(),
            Err(_) => true,
        };
        let (budget_total, _) = router.take_budget_refusal_report();
        let (host_map, no_ops) = router.take_host_opening_report();
        let opening_failed = no_ops > 0
            || host_map.values().any(|d| {
                d.csg_failure_count > 0
                    || (d.rect_boxes_processed > 0
                        && matches!((d.tris_before, d.tris_after), (Some(b), Some(a)) if b == a))
            });
        let unsupported = router.take_unsupported_items();
        let ref_drops = router.take_content_hash_oversized_ref_drops();
        let unsupported_failed = !unsupported.is_empty() || ref_drops > 0;
        ProductMeshOutcome {
            meshes,
            budget_total,
            flags: (csg_failed, opening_failed, unsupported_failed),
        }
    })
}

/// Карты соответствия `step_id -> EntityId` и `step_id -> индекс записи`.
type EntityIndexMaps = (HashMap<u32, EntityId>, HashMap<u32, usize>);

/// Выделяет сквозные `EntityId` и индексы записей шарда без мутации `ModelFederation`.
fn allocate_entity_maps(
    product_ids: &[(u32, crate::types::GeoElementKind)],
    entity_offset: u32,
) -> Result<EntityIndexMaps, GeoError> {
    let mut step_to_entity = HashMap::with_capacity(product_ids.len());
    let mut step_to_idx = HashMap::with_capacity(product_ids.len());
    for (idx, &(step_id, _)) in product_ids.iter().enumerate() {
        let local = u32::try_from(idx)
            .map_err(|_| GeoError::BudgetExceeded("индекс элемента превышает u32"))?;
        let eid = entity_offset
            .checked_add(local)
            .ok_or(GeoError::BudgetExceeded("переполнение EntityId"))?;
        step_to_entity.insert(step_id, EntityId(eid));
        step_to_idx.insert(step_id, idx);
    }
    Ok((step_to_entity, step_to_idx))
}

/// Извлекает и валидирует масштаб единиц длины `IFC` в метрах (`> 0.0`, конечный).
fn resolve_unit_scale(
    decoder: &mut EntityDecoder,
    project_id: Option<u32>,
) -> Result<f64, GeoError> {
    let Some(pid) = project_id else {
        return Ok(1.0);
    };
    let scale = extract_length_unit_scale(decoder, pid)
        .map_err(|_| GeoError::InvalidGeometry("неподдерживаемая единица длины IFC"))?;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(GeoError::InvalidGeometry("некорректный масштаб длины IFC"));
    }
    Ok(scale)
}

/// Строит локальную таблицу этажей шарда и карту `storey_step_id -> StoreyId`.
fn build_shard_storeys(
    relations: &IfcRelationsIndex,
    decoder: &mut EntityDecoder,
    router: &GeometryRouter,
    unit_scale: f64,
    rtc: DVec3,
) -> Result<(Vec<StoreyInfo>, HashMap<u32, StoreyId>), GeoError> {
    if relations.storeys.len() > MAX_STOREYS {
        return Err(GeoError::BudgetExceeded(
            "число этажей шарда превышает MAX_STOREYS",
        ));
    }
    let mut out = Vec::with_capacity(relations.storeys.len());
    let mut map = HashMap::with_capacity(relations.storeys.len());
    for (idx, (step_id, name, raw_elev)) in relations.storeys.iter().enumerate() {
        // Разрешаем матрицу размещения только при заданном `ObjectPlacement` (`#5`),
        // иначе при `$` роутер вернёт `IDENTITY` (`z = 0`) вместо `Elevation * unit_scale`.
        let elev_m = relations
            .entity_spans
            .get(step_id)
            .and_then(|&(s, e)| decoder.decode_at_uncached(s, e).ok())
            .filter(|ent| ent.get_ref(5).is_some())
            .and_then(|ent| router.resolve_scaled_placement_strict(&ent, decoder).ok())
            .map(|cols| cols[14] - rtc.z)
            .filter(|z| z.is_finite())
            .unwrap_or_else(|| raw_elev * unit_scale - rtc.z);
        if !elev_m.is_finite() {
            return Err(GeoError::InvalidGeometry("неконечная отметка этажа IFC"));
        }
        let id = StoreyId(
            i32::try_from(idx).map_err(|_| GeoError::BudgetExceeded("переполнение StoreyId"))?,
        );
        let (name, elevation_m) = (name.clone(), elev_m);
        out.push(StoreyInfo {
            id,
            name,
            elevation_m,
        });
        map.insert(*step_id, id);
    }
    Ok((out, map))
}
