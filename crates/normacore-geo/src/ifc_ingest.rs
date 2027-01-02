//! Пошардовый `IFC`-инжест в `ModelFederation` поверх `ifc-lite-{core,geometry} 41.1`.
//!
//! Гарантирует точность `f64` с единым `federation_origin`, строгий Fail-Closed дренаж
//! CSG/бюджета/проёмов внутри `with_product_csg_scope`, маршрутизацию Tier A -> Tier B (`BlasStore`),
//! пост-проход `IfcRelAggregates` снизу вверх и атомарную регистрацию шарда.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ifc_lite_core::{EntityDecoder, EntityIndex};
use ifc_lite_geometry::{
    GeometryRouter, ItemDedupCache, RouterConfig, TessellationQuality, kernel,
};
use normacore_core::{GeometryQuality, ModelFederation, ShardId, ShardRegistration};
use twox_hash::XxHash3_64;

use crate::blas_store::BlasStore;
use crate::ifc_analytic::{
    AnalyticExtractContext, COMPLEX_CURVE_CHORD_ERROR_M, try_extract_tier_a_and_meta,
};
use crate::ifc_ingest_helpers::{
    AggregateResolveState, allocate_entity_maps, build_shard_storeys, ingest_mesh_to_part,
    map_step_pairs, maybe_push_tier_a_endpoints, maybe_push_tier_b_endpoints,
    resolve_aggregates_bottom_up, resolve_entity_pose, storey_for_z_slice, union_parts_aabb,
};
use crate::ifc_relations::scan_ifc_relations;
use crate::ingest_types::{
    DoorFillingLink, IngestConfig, IngestDiagnostics, ShardIngestOutput, ShardMeta,
    SpaceBoundaryLink,
};
use crate::model::{AnalyticRefineSource, TlasEntry};
use crate::primitives::Aabb3;
use crate::types::{GeoError, StoreyId, SystemId, compute_shard_rtc};

/// Интервал очистки кэша `DecodedEntity` в `EntityDecoder` для ограничения RAM на мега-BIM.
const DECODER_CACHE_CLEAR_INTERVAL: usize = 4_096;
/// Верхний порог уникальных записей в общем `ItemDedupCache` до пересоздания кэша.
const DEDUP_CACHE_MAX_ENTRIES: usize = 4_096;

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
        return Err(GeoError::InvalidGeometry("некорректный IngestConfig"));
    }
    if content.len() > config.max_ifc_bytes {
        return Err(GeoError::BudgetExceeded("превышен max_ifc_bytes"));
    }
    if federation.shards().iter().any(|s| s.name == meta.name) {
        return Err(normacore_core::FederationError::DuplicateShardName(meta.name.clone()).into());
    }
    let rtc = compute_shard_rtc(
        federation.federation_origin(),
        meta.local_origin_offset,
        meta.coord_mode,
    )?;

    let relations = scan_ifc_relations(content, &mut EntityDecoder::new(content))?;
    let idx: EntityIndex = relations
        .entity_spans
        .iter()
        .map(|(&k, &v)| (k, v))
        .collect();
    let mut decoder = EntityDecoder::with_index(content, idx).with_strict_reals();

    // Read-only роутер шарда: проверяет единицы длины и разрешает позы/аналитику без тесселяции.
    let base_router = GeometryRouter::with_units(&content, &mut decoder);
    let unit_scale = base_router.unit_scale();
    if base_router.length_unit_refused() || !unit_scale.is_finite() || unit_scale <= 0.0 {
        return Err(GeoError::InvalidGeometry("единица длины IFC отклонена"));
    }
    let router_cfg = RouterConfig {
        unit_scale,
        rtc_offset: (rtc.x, rtc.y, rtc.z),
        tessellation_quality: TessellationQuality::Medium,
        local_frame: Some(true),
        ..RouterConfig::default()
    };
    let mut dedup_cache = GeometryRouter::new_dedup_cache();

    let _budget_guard = CsgBudgetGuard::enter(config);
    let (storeys, storey_step_to_id) =
        build_shard_storeys(&relations, &mut decoder, &base_router, unit_scale, rtc)?;
    let mut sorted_storeys: Vec<(f64, StoreyId)> =
        storeys.iter().map(|s| (s.elevation_m, s.id)).collect();
    sorted_storeys.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.0.cmp(&b.1.0)));

    let entity_offset = federation.total_entities();
    let entity_count = u32::try_from(relations.product_ids.len())
        .map_err(|_| GeoError::BudgetExceeded("число элементов шарда превышает u32"))?;
    let _ = entity_offset
        .checked_add(entity_count)
        .ok_or(normacore_core::FederationError::EntityCountOverflow)?;
    let system_remap = build_system_remap(federation.shards().len(), &relations.system_of_product)?;

    let (step_to_entity, step_to_entry_idx) =
        allocate_entity_maps(&relations.product_ids, entity_offset)?;
    let mut entries = Vec::with_capacity(relations.product_ids.len());
    let (mut parts, mut refine_sources, mut port_endpoints) =
        (Vec::new(), HashMap::new(), Vec::new());
    let (mut diagnostics, mut brep_budget_remaining) =
        (IngestDiagnostics::default(), config.max_shard_brep_bytes);

    for (prod_idx, &(step_id, kind)) in relations.product_ids.iter().enumerate() {
        if prod_idx > 0 && prod_idx.is_multiple_of(DECODER_CACHE_CLEAR_INTERVAL) {
            decoder.clear_entity_cache();
        }
        let _ = decoder.take_refused_record_ids();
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
        let system_id = relations
            .system_of_product
            .get(&step_id)
            .and_then(|raw_sys| system_remap.get(&raw_sys.0).copied());
        let explicit_storey = relations
            .storey_of_product
            .get(&step_id)
            .and_then(|st_step| storey_step_to_id.get(st_step).copied());
        let base_pose = resolve_entity_pose(&base_router, &entity, &mut decoder, rtc);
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
        let Ok(res) = try_extract_tier_a_and_meta(&entity, &mut decoder, &base_router, &ctx) else {
            entries.push(make_entry(GeometryQuality::Failed, point_aabb, 0));
            continue;
        };
        brep_budget_remaining = brep_budget_remaining.saturating_sub(res.brep_bytes_used);

        // Ветка Tier A: элемент целиком представлен аналитическими примитивами без вырезов.
        if !res.tier_a_parts.is_empty() && decoder.refused_records() == 0 {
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

        // Ветка Tier B: учёт кривизны проёмов и тесселяция через изолированный `GeometryRouter`.
        let voids_err = relations.voids_by_host.get(&step_id).map_or(0.0, |voids| {
            max_voids_chord_error(voids, &mut decoder, &base_router, &ctx)
        });
        let chord_error_m = res.chord_error_m.max(voids_err);
        let refine_arc = res.refine_source.map(Arc::new);
        let out = run_product_mesh_scope(
            &router_cfg,
            &mut dedup_cache,
            &entity,
            &mut decoder,
            &relations.voids_by_host,
        );
        let (csg_f, open_f, unsup_f) = out.flags;
        let csg_ev = usize::from(csg_f || (unsup_f && !has_voids));
        let open_ev = out.opening_events.max(u64::from(unsup_f && has_voids));
        diagnostics.csg_failure_events = diagnostics.csg_failure_events.saturating_add(csg_ev);
        diagnostics.budget_refusal_events = diagnostics
            .budget_refusal_events
            .saturating_add(out.budget_total);
        diagnostics.failed_opening_events =
            diagnostics.failed_opening_events.saturating_add(open_ev);

        let mut failed = out.meshes.is_err() || csg_f || out.budget_total > 0 || open_f || unsup_f;
        let mut elem_parts = Vec::new();
        if !failed && let Ok(meshes) = out.meshes {
            for mesh in meshes
                .iter()
                .filter(|m| !m.positions.is_empty() && !m.indices.is_empty())
            {
                match ingest_mesh_to_part(mesh, rtc, chord_error_m, blas_store) {
                    Ok(part) => {
                        elem_parts.push(part);
                        check_parts_limit(parts.len(), elem_parts.len(), config.max_shard_parts)?;
                    }
                    Err(
                        e @ (GeoError::Io(_)
                        | GeoError::CorruptedBlas(_)
                        | GeoError::BudgetExceeded(_)),
                    ) => {
                        return Err(e);
                    }
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            failed |= elem_parts.is_empty();
        }
        if failed {
            entries.push(make_entry(GeometryQuality::Failed, point_aabb, 0));
            continue;
        }

        let part_count = u16::try_from(elem_parts.len())
            .map_err(|_| GeoError::BudgetExceeded("число частей элемента превышает u16"))?;
        // Для многочастного элемента сохраняем только `RawBrepStep` всего продукта.
        let attach_refine = refine_arc.filter(|s| {
            elem_parts.len() == 1 || matches!(s.as_ref(), AnalyticRefineSource::RawBrepStep { .. })
        });
        let aabb = union_parts_aabb(&elem_parts, base_pose.translation)?;
        for part in &elem_parts {
            let idx = u32::try_from(parts.len())
                .map_err(|_| GeoError::BudgetExceeded("индекс части превышает u32"))?;
            parts.push(*part);
            if let Some(ref src) = attach_refine {
                refine_sources.insert(idx, Arc::clone(src));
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
        &sorted_storeys,
        &mut decoder,
        &mut AggregateResolveState {
            entries: &mut entries,
            parts: &mut parts,
            refine_sources: &mut refine_sources,
            diagnostics: &mut diagnostics,
            max_shard_parts: config.max_shard_parts,
        },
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
        .filter_map(|&(f, op, h)| {
            Some(DoorFillingLink {
                filling_id: *step_to_entity.get(&f)?,
                opening_id: *step_to_entity.get(&op)?,
                host_id: *step_to_entity.get(&h)?,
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
    let ok = cur.checked_add(add).is_some_and(|n| n <= max);
    ok.then_some(())
        .ok_or(GeoError::BudgetExceeded("превышен лимит max_shard_parts"))
}

/// Результат тесселяции одного продукта и дренажа всех 6 Fail-Closed диагностик.
struct ProductMeshOutcome {
    /// Результат тесселяции мешей продукта.
    meshes: ifc_lite_geometry::Result<Vec<ifc_lite_geometry::Mesh>>,
    /// Суммарное число отказов по бюджету `kernel::budget`.
    budget_total: u64,
    /// Суммарное число провалов проёмов (`no_ops + unchecked_openings + sum(csg_failure_count)`).
    opening_events: u64,
    /// Флаги отказов `(csg_failed, opening_failed, unsupported_failed)`.
    flags: (bool, bool, bool),
}

/// Выполняет тесселяцию одного продукта в изолированном `GeometryRouter` и дренирует диагностики.
fn run_product_mesh_scope(
    router_cfg: &RouterConfig,
    dedup_cache: &mut ItemDedupCache,
    entity: &ifc_lite_core::DecodedEntity,
    decoder: &mut EntityDecoder,
    voids_by_host: &HashMap<u32, Vec<u32>>,
) -> ProductMeshOutcome {
    let mut prod_router = GeometryRouter::from_config(router_cfg.clone());
    prod_router.enable_content_dedup_shared(dedup_cache.clone());
    let outcome = prod_router.with_product_csg_scope(|| {
        let _elem_budget = kernel::budget::enter_element();
        let single_void: rustc_hash::FxHashMap<u32, Vec<u32>> = voids_by_host
            .get(&entity.id)
            .map(|ops| (entity.id, ops.clone()))
            .into_iter()
            .collect();
        let meshes = prod_router.process_element_with_voids_parts(entity, decoder, &single_void);
        let csg_failed = prod_router
            .finish_product_failures()
            .map_or(true, |pf| !pf.records.is_empty() || !pf.items.is_empty());
        let (budget_total, _) = prod_router.take_budget_refusal_report();
        let (host_diag, no_ops) = prod_router.take_host_opening_report();
        let unchecked = prod_router.take_unchecked_opening_volumes();
        let csg_open = host_diag.values().fold(0u64, |acc, d| {
            acc.saturating_add(u64::try_from(d.csg_failure_count).unwrap_or(u64::MAX))
        });
        let opening_events = no_ops.saturating_add(unchecked).saturating_add(csg_open);
        let unsup = !prod_router.take_unsupported_items().is_empty()
            || prod_router.take_content_hash_oversized_ref_drops() > 0
            || !decoder.take_refused_record_ids().is_empty();
        ProductMeshOutcome {
            meshes,
            budget_total,
            opening_events,
            flags: (csg_failed, opening_events > 0, unsup),
        }
    });
    if prod_router.dedup_unique_count() > DEDUP_CACHE_MAX_ENTRIES {
        *dedup_cache = GeometryRouter::new_dedup_cache();
    }
    outcome
}

/// Вычисляет максимальную ошибку хорды `chord_error_m` среди всех вырезов `IfcRelVoidsElement`.
fn max_voids_chord_error(
    void_ids: &[u32],
    decoder: &mut EntityDecoder,
    base_router: &GeometryRouter,
    base_ctx: &AnalyticExtractContext<'_>,
) -> f64 {
    let ctx = AnalyticExtractContext {
        has_voids: false,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        ..*base_ctx
    };
    void_ids.iter().fold(0.0_f64, |acc, &opening_id| {
        let err = decoder
            .decode_by_id(opening_id)
            .ok()
            .and_then(|e| try_extract_tier_a_and_meta(&e, decoder, base_router, &ctx).ok())
            .map_or(COMPLEX_CURVE_CHORD_ERROR_M, |meta| meta.chord_error_m);
        acc.max(err)
    })
}

/// Перенумеровывает локальные `SystemId` шарда в уникальные федеративные `(shard_id << 16) | seq`.
fn build_system_remap(
    next_shard_id: usize,
    system_of_product: &HashMap<u32, SystemId>,
) -> Result<HashMap<u32, SystemId>, GeoError> {
    const ERR: &str = "превышен лимит систем/шардов для федеративного SystemId";
    let shard_hi =
        u32::from(u16::try_from(next_shard_id).map_err(|_| GeoError::BudgetExceeded(ERR))?);
    let mut uniq: Vec<u32> = system_of_product.values().map(|s| s.0).collect();
    uniq.sort_unstable();
    uniq.dedup();
    if uniq.len() > usize::from(u16::MAX) {
        return Err(GeoError::BudgetExceeded(ERR));
    }
    uniq.into_iter()
        .enumerate()
        .map(|(i, gid)| {
            let seq = u32::try_from(i + 1).map_err(|_| GeoError::BudgetExceeded(ERR))?;
            Ok((gid, SystemId((shard_hi << 16) | seq)))
        })
        .collect()
}
