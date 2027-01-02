//! Пошардовый `IFC`-инжест в `ModelFederation` поверх `ifc-lite-{core,geometry} 41.1`.
//!
//! Гарантирует точность `f64` с единым `federation_origin`, строгий Fail-Closed дренаж
//! CSG/бюджета/проёмов внутри `with_product_csg_scope`, маршрутизацию Tier A -> Tier B (`BlasStore`),
//! пост-проход `IfcRelAggregates` снизу вверх и атомарную регистрацию шарда.

use crate::blas_store::BlasStore;
use crate::ifc_analytic::{
    AnalyticExtractContext, COMPLEX_CURVE_CHORD_ERROR_M, circle_chord_error,
    try_extract_tier_a_and_meta,
};
use crate::ifc_ingest_helpers::{
    AggregateResolveState, allocate_entity_maps, build_shard_storeys,
    build_transitive_aggregate_pairs, ingest_mesh_to_part, max_mesh_local_diag,
    maybe_push_tier_a_endpoints, maybe_push_tier_b_endpoints, resolve_aggregates_bottom_up,
    resolve_entity_pose, storey_for_z_slice, union_parts_aabb,
};
use crate::ifc_relations::scan_ifc_relations;
use crate::ingest_types::{
    DoorFillingLink, IngestConfig, IngestDiagnostics, ShardIngestOutput, ShardMeta,
    SpaceBoundaryLink,
};
use crate::model::{AnalyticRefineSource, TlasEntry};
use crate::primitives::Aabb3;
use crate::types::{GeoError, SystemId, compute_shard_rtc};
use ifc_lite_core::{EntityDecoder, EntityIndex};
use ifc_lite_geometry::resource::{ExecutionAccount, ExecutionPolicy, ResourceLimits};
use ifc_lite_geometry::{GeometryRouter, Mesh, RouterConfig, TessellationQuality, kernel};
use normacore_core::{
    FederationError, GeometryQuality as Q, ModelFederation, ShardId, ShardRegistration,
};
use rustc_hash::FxHashMap;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use twox_hash::XxHash3_64;

/// Интервал очистки кэшей сущностей и точек в `EntityDecoder` на мега-BIM.
const DECODER_CACHE_CLEAR_INTERVAL: usize = 4_096;
/// Интервал полной очистки всех кэшей `EntityDecoder` (включая `placement_transform_cache`).
const DECODER_FULL_CACHE_CLEAR_INTERVAL: usize = 16_384;
/// Верхний порог Tier B продуктов между профилактическими сбросами `GeometryRouter`.
const TIER_B_ROUTER_RESET_INTERVAL: usize = 4_096;
/// Предел `live_bytes`/`copy_bytes` (`256 МиБ`) и `output_bytes` (`128 МиБ`) на продукт (анти-DAG-бомба).
const PRODUCT_RESOURCE_LIMITS: ResourceLimits = ResourceLimits {
    work: None,
    occurrences: None,
    live_bytes: Some(256 * 1024 * 1024),
    copy_bytes: Some(256 * 1024 * 1024),
    output_bytes: Some(128 * 1024 * 1024),
};
/// Глобальная сериализация установки процессных лимитов `ifc-lite-geometry::kernel::budget`.
static CSG_BUDGET_LOCK: Mutex<()> = Mutex::new(());
/// RAII-страж глобальных лимитов `CSG` в `ifc-lite-geometry::kernel::budget`.
struct CsgBudgetGuard {
    _lock: MutexGuard<'static, ()>, // захваченная блокировка процессного бюджета
    prev: (Option<u64>, Option<u64>), // прежние лимиты `(op_cap, element_cap)`
}
impl CsgBudgetGuard {
    /// Захватывает блокировку, сохраняет прежние лимиты `CSG` и устанавливает новые из `cfg`.
    fn enter(cfg: &IngestConfig) -> Self {
        let lock = CSG_BUDGET_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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
    use GeoError as E;
    let c = config;
    if [c.max_ifc_bytes, c.max_shard_parts].contains(&0)
        || [c.budget_op_cap, c.budget_element_cap].contains(&0)
        || c.chord_segments_default < 3
    {
        return Err(E::InvalidGeometry("некорректный IngestConfig"));
    }
    if content.len() > c.max_ifc_bytes {
        return Err(E::BudgetExceeded("превышен max_ifc_bytes"));
    }
    if federation.shards().iter().any(|s| s.name == meta.name) {
        return Err(FederationError::DuplicateShardName(meta.name.clone()).into());
    }
    let orig = federation.federation_origin();
    let rtc = compute_shard_rtc(orig, meta.local_origin_offset, meta.coord_mode)?;
    let mut rel = scan_ifc_relations(content)?;
    if rel.product_ids.len() > c.max_shard_parts {
        return Err(E::BudgetExceeded("число продуктов > max_shard_parts"));
    }
    let idx_arc: Arc<EntityIndex> = Arc::new(rel.entity_spans.drain().collect());
    rel.entity_spans.shrink_to_fit();
    let mut decoder =
        EntityDecoder::with_arc_index(content, Arc::clone(&idx_arc)).with_strict_reals();
    // Read-only роутер шарда: проверяет единицы длины и разрешает позы/аналитику без тесселяции.
    let base_router = GeometryRouter::with_units(&content, &mut decoder);
    let unit_scale = base_router.unit_scale();
    if base_router.length_unit_refused() || !unit_scale.is_finite() || unit_scale <= 0.0 {
        return Err(E::InvalidGeometry("единица длины IFC отклонена"));
    }
    let rcfg = RouterConfig {
        unit_scale,
        rtc_offset: (rtc.x, rtc.y, rtc.z),
        tessellation_quality: TessellationQuality::Medium,
        local_frame: Some(true),
        ..RouterConfig::default()
    };
    let _budget_guard = CsgBudgetGuard::enter(c);
    // Переиспользуемый Tier B роутер шарда (без `ItemDedupCache`, несовместимого с `Bounded`
    // `ExecutionAccount` в `ifc-lite-geometry 41.1`, но с прогретыми `ProcessorRegistry`,
    // `mapped_item_cache` и `geometry_hash_cache`; сбрасывается при сбое или раз в 4 096 продуктов).
    let (mut pr, mut tn) = (GeometryRouter::from_config(rcfg.clone()), 0);
    let (storeys, st_map) =
        build_shard_storeys(&rel, &idx_arc, &mut decoder, &base_router, unit_scale, rtc)?;
    let mut sorted_storeys: Vec<_> = storeys.iter().map(|s| (s.elevation_m, s.id)).collect();
    sorted_storeys.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.0.cmp(&b.1.0)));

    let ovf_u32 = |_| E::BudgetExceeded("число элементов/частей шарда превышает u32");
    let ovf_u16 = |_| E::BudgetExceeded("число частей элемента превышает u16");
    let off = federation.total_entities();
    let prod_n = rel.product_ids.len();
    let entity_count = u32::try_from(prod_n).map_err(ovf_u32)?;
    let _ = off
        .checked_add(entity_count)
        .ok_or(FederationError::EntityCountOverflow)?;
    let sys_map = build_system_remap(federation.shards().len(), &rel.system_of_product)?;
    let (s2e, s2i) = allocate_entity_maps(&rel.product_ids, off)?;
    // `own_rep_failed` защищает родителя со сломанным `Representation` от перезаписи детьми.
    let (mut entries, mut own_rep_failed) = (Vec::with_capacity(prod_n), vec![false; prod_n]);
    let (mut parts, mut refine_sources) = (Vec::new(), HashMap::new());
    let (mut port_endpoints, mut open_cache) = (Vec::new(), HashMap::new());
    let (mut diag, mut brep_rem) = (IngestDiagnostics::default(), c.max_shard_brep_bytes);
    let (sys_of, st_of) = (&rel.system_of_product, &rel.storey_of_product);

    for (prod_idx, &(step_id, kind)) in rel.product_ids.iter().enumerate() {
        if prod_idx > 0 && prod_idx.is_multiple_of(DECODER_FULL_CACHE_CLEAR_INTERVAL) {
            decoder.clear_cache();
        } else if prod_idx > 0 && prod_idx.is_multiple_of(DECODER_CACHE_CLEAR_INTERVAL) {
            decoder.clear_entity_cache();
            decoder.clear_point_cache();
        }
        let _ = decoder.take_refused_record_ids();
        let Some(&entity_id) = s2e.get(&step_id) else {
            continue;
        };
        let entry_idx = entries.len();
        let &(start, end) = idx_arc
            .get(&step_id)
            .ok_or(E::InvalidGeometry("нет STEP-среза"))?;
        let entity = decoder
            .decode_at_uncached(start, end)
            .map_err(|_| E::InvalidGeometry("ошибка декодирования продукта IFC"))?;
        let voids = rel.voids_by_host.get(&step_id).map(Vec::as_slice);
        let (has_voids, has_rep) = (voids.is_some(), entity.get(6).is_some_and(|a| !a.is_null()));
        let sys_id = sys_of
            .get(&step_id)
            .and_then(|s| sys_map.get(&s.0).copied());
        let st_id = st_of.get(&step_id).and_then(|s| st_map.get(s).copied());
        let base_pose = resolve_entity_pose(&base_router, &entity, &mut decoder, rtc);
        let point_aabb = Aabb3::try_new(base_pose.translation, base_pose.translation)?;
        let part_offset = u32::try_from(parts.len()).map_err(ovf_u32)?;

        // Собирает `TlasEntry` элемента с Z-fallback этажа по центру `aabb`, если этаж не задан явно.
        let make_entry = |quality, aabb: Aabb3, part_count| TlasEntry {
            entity_id,
            quality,
            kind,
            pose: base_pose,
            aabb,
            storey: st_id.unwrap_or_else(|| storey_for_z_slice(&sorted_storeys, aabb.center().z)),
            class_id: None,
            system_id: sys_id,
            step_id,
            part_offset,
            part_count,
        };

        // Элемент без собственного `Representation`: всегда `Failed` до пост-прохода `IfcRelAggregates`.
        if !has_rep {
            entries.push(make_entry(Q::Failed, point_aabb, 0));
            continue;
        }

        let ctx = AnalyticExtractContext {
            has_voids,
            rtc,
            chord_segments: c.chord_segments_default,
            capture_brep: c.capture_brep_subgraphs,
            content,
            project_id: rel.project_id,
            spans: &*idx_arc,
            max_brep_bytes_remaining: brep_rem,
        };
        let Ok(mut res) = try_extract_tier_a_and_meta(&entity, &mut decoder, &base_router, &ctx)
        else {
            own_rep_failed[entry_idx] = true;
            entries.push(make_entry(Q::Failed, point_aabb, 0));
            continue;
        };
        brep_rem = brep_rem.saturating_sub(res.brep_bytes_used);

        // Ветка Tier A: элемент целиком представлен аналитическими примитивами без вырезов.
        if !res.tier_a_parts.is_empty() && decoder.refused_records() == 0 {
            check_parts_limit(parts.len(), res.tier_a_parts.len(), c.max_shard_parts)?;
            let part_count = u16::try_from(res.tier_a_parts.len()).map_err(ovf_u16)?;
            for &part in &res.tier_a_parts {
                parts.push(part);
                maybe_push_tier_a_endpoints(entity_id, kind, sys_id, &part, &mut port_endpoints);
            }
            let aabb = union_parts_aabb(&res.tier_a_parts, base_pose.translation)?;
            diag.tier_a_count = diag.tier_a_count.saturating_add(1);
            entries.push(make_entry(Q::Exact, aabb, part_count));
            continue;
        }

        // Ветка Tier B: учёт кривизны/бюджета проёмов ДО тесселяции и ограниченный `ExecutionAccount`.
        if let Some(vids) = voids {
            let Ok((ve, vu)) =
                max_voids_chord_error(vids, &mut decoder, &base_router, &ctx, &mut open_cache)
            else {
                own_rep_failed[entry_idx] = true;
                entries.push(make_entry(Q::Failed, point_aabb, 0));
                continue;
            };
            res.chord_error_m = res.chord_error_m.max(ve);
            res.has_unbounded_curvature |= vu;
        }
        let refine_arc = res.refine_source.map(Arc::new);
        let out = run_mesh_scope(&mut pr, &rcfg, &mut tn, &entity, &mut decoder, voids);
        let (csg_f, open_f, unsup_f) = out.flags;
        let csg_ev = usize::from(csg_f || (unsup_f && !has_voids));
        let open_ev = out.opening_events.max(u64::from(unsup_f && has_voids));
        diag.csg_failure_events = diag.csg_failure_events.saturating_add(csg_ev);
        diag.budget_refusal_events = diag.budget_refusal_events.saturating_add(out.budget_total);
        diag.failed_opening_events = diag.failed_opening_events.saturating_add(open_ev);
        let mut failed = out.meshes.is_err() || csg_f || out.budget_total > 0 || open_f || unsup_f;
        let (mut effective_chord, mut elem_parts) = (res.chord_error_m, Vec::new());
        if !failed && let Ok(meshes) = out.meshes {
            if res.has_unbounded_curvature && !meshes.is_empty() {
                let err = circle_chord_error(0.5 * max_mesh_local_diag(&meshes), 16);
                effective_chord = effective_chord.max(err).max(COMPLEX_CURVE_CHORD_ERROR_M);
            }
            let non_empty = |ms: &&Mesh| !ms.positions.is_empty() && !ms.indices.is_empty();
            for mesh in meshes.iter().filter(non_empty) {
                match ingest_mesh_to_part(mesh, rtc, effective_chord, blas_store) {
                    Ok(part) => {
                        elem_parts.push(part);
                        check_parts_limit(parts.len(), elem_parts.len(), c.max_shard_parts)?;
                    }
                    Err(err @ (E::Io(_) | E::CorruptedBlas(_) | E::BudgetExceeded(_))) => {
                        return Err(err);
                    }
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
        }
        if failed || elem_parts.is_empty() {
            own_rep_failed[entry_idx] |= failed;
            entries.push(make_entry(Q::Failed, point_aabb, 0));
            continue;
        }
        let part_count = u16::try_from(elem_parts.len()).map_err(ovf_u16)?;
        // Для многочастного элемента сохраняем только `RawBrepStep` всего продукта.
        let attach_refine = refine_arc.filter(|s| {
            elem_parts.len() == 1 || matches!(s.as_ref(), AnalyticRefineSource::RawBrepStep { .. })
        });
        let aabb = union_parts_aabb(&elem_parts, base_pose.translation)?;
        for part in &elem_parts {
            let idx = u32::try_from(parts.len()).map_err(ovf_u32)?;
            parts.push(*part);
            if let Some(ref src) = attach_refine {
                refine_sources.insert(idx, Arc::clone(src));
            }
        }
        maybe_push_tier_b_endpoints(entity_id, kind, sys_id, &aabb, &mut port_endpoints);
        let qual = if effective_chord > 0.0 {
            Q::Approximate
        } else {
            Q::Exact
        };
        diag.tier_b_count = diag.tier_b_count.saturating_add(1);
        entries.push(make_entry(qual, aabb, part_count));
    }

    resolve_aggregates_bottom_up(
        &rel,
        &idx_arc,
        &s2i,
        &sorted_storeys,
        &mut decoder,
        &mut AggregateResolveState {
            entries: &mut entries,
            own_rep_failed: &own_rep_failed,
            parts: &mut parts,
            refine_sources: &mut refine_sources,
            diagnostics: &mut diag,
            max_shard_parts: c.max_shard_parts,
        },
    )?;
    diag.failed_count = entries.iter().filter(|e| e.quality == Q::Failed).count();
    let eid = |id| s2e.get(&id).copied();
    let port_edges = rel
        .port_edges
        .iter()
        .filter_map(|&(p1, p2)| Some((eid(p1)?, eid(p2)?)))
        .collect();
    let aggregate_pairs = build_transitive_aggregate_pairs(&rel.aggregates, &s2e);
    let mut space_boundaries = Vec::new();
    for &(sp, el, is_external) in &rel.space_boundaries {
        if let (Some(space_id), Some(element_id)) = (eid(sp), eid(el)) {
            space_boundaries.push(SpaceBoundaryLink {
                space_id,
                element_id,
                is_external,
            });
        }
    }
    let mut door_fillings = Vec::new();
    for &(fl, op, host) in &rel.door_fillings {
        if let (Some(filling_id), Some(opening_id), Some(host_id)) = (eid(fl), eid(op), eid(host)) {
            door_fillings.push(DoorFillingLink {
                filling_id,
                opening_id,
                host_id,
            });
        }
    }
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
        diagnostics: diag,
    })
}
/// Проверяет, что добавление `add` частей не превысит `max_shard_parts`.
fn check_parts_limit(cur: usize, add: usize, max: usize) -> Result<(), GeoError> {
    let ok = cur.checked_add(add).is_some_and(|n| n <= max);
    ok.then_some(())
        .ok_or(GeoError::BudgetExceeded("превышен max_shard_parts"))
}
/// Результат тесселяции одного продукта и дренажа всех 6 Fail-Closed диагностик.
struct ProductMeshOutcome {
    meshes: ifc_lite_geometry::Result<Vec<Mesh>>, // меши продукта
    budget_total: u64,                            // отказы `kernel::budget`
    opening_events: u64,                          // провалы вырезания проёмов
    flags: (bool, bool, bool),                    // `(csg, opening, unsup)`
}
/// Выполняет тесселяцию одного продукта под лимитом RAM `ExecutionAccount` и дренирует диагностики.
/// При любом сбое или каждые `TIER_B_ROUTER_RESET_INTERVAL` продуктов пересоздаёт `router`.
fn run_mesh_scope(
    router: &mut GeometryRouter,
    cfg: &RouterConfig,
    seen: &mut usize,
    ent: &ifc_lite_core::DecodedEntity,
    dec: &mut EntityDecoder,
    void_ids: Option<&[u32]>,
) -> ProductMeshOutcome {
    let outcome = router.with_product_csg_scope(|| {
        let _elem_budget = kernel::budget::enter_element();
        let sv: FxHashMap<_, _> = void_ids
            .into_iter()
            .map(|ids| (ent.id, ids.to_vec()))
            .collect();
        let account = ExecutionAccount::new(ExecutionPolicy::Bounded(PRODUCT_RESOURCE_LIMITS));
        let meshes = account.scope(|| router.process_element_with_voids_parts(ent, dec, &sv));
        let mem_stopped = account.check().is_err();
        let pf = router.finish_product_failures();
        let csg_failed = !pf.is_ok_and(|res| res.records.is_empty() && res.items.is_empty());
        let (bt, _) = router.take_budget_refusal_report();
        let budget_total = bt.saturating_add(u64::from(mem_stopped));
        let (host_diag, no_ops) = router.take_host_opening_report();
        let unchecked = router.take_unchecked_opening_volumes();
        let csg_open = host_diag.values().fold(0u64, |acc, hd| {
            acc.saturating_add(u64::try_from(hd.csg_failure_count).unwrap_or(u64::MAX))
        });
        let opening_events = no_ops.saturating_add(unchecked).saturating_add(csg_open);
        let unsup = !router.take_unsupported_items().is_empty()
            || router.take_content_hash_oversized_ref_drops() > 0
            || !dec.take_refused_record_ids().is_empty();
        ProductMeshOutcome {
            meshes,
            budget_total,
            opening_events,
            flags: (csg_failed, opening_events > 0, unsup),
        }
    });
    *seen = seen.saturating_add(1);
    let fl = outcome.flags;
    let tainted = outcome.meshes.is_err() || outcome.budget_total > 0 || fl.0 || fl.1 || fl.2;
    if tainted || *seen >= TIER_B_ROUTER_RESET_INTERVAL {
        *router = GeometryRouter::from_config(cfg.clone());
        *seen = 0;
    }
    outcome
}
/// Вычисляет максимальную ошибку хорды и флаг неограниченной кривизны среди проёмов элемента.
/// Кэширует разбор `opening_id` на время шарда (`Err(true)` = `BudgetExceeded`).
fn max_voids_chord_error<S: BuildHasher>(
    void_ids: &[u32],
    decoder: &mut EntityDecoder,
    base_router: &GeometryRouter,
    base_ctx: &AnalyticExtractContext<'_, S>,
    cache: &mut HashMap<u32, Result<(f64, bool), bool>>,
) -> Result<(f64, bool), GeoError> {
    let ctx = AnalyticExtractContext {
        has_voids: false,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        ..*base_ctx
    };
    let (mut max_err, mut unbounded) = (0.0_f64, false);
    for &oid in void_ids {
        let entry = if let Some(&cached) = cache.get(&oid) {
            cached
        } else {
            let res = decoder
                .decode_by_id(oid)
                .map_err(|_| GeoError::InvalidGeometry("ошибка проёма"))
                .and_then(|ent| try_extract_tier_a_and_meta(&ent, decoder, base_router, &ctx));
            let val = match res {
                Ok(meta) => Ok((meta.chord_error_m, meta.has_unbounded_curvature)),
                Err(GeoError::BudgetExceeded(_)) => Err(true),
                Err(_) => Ok((COMPLEX_CURVE_CHORD_ERROR_M, true)),
            };
            cache.insert(oid, val);
            val
        };
        let (err, unb) = entry.map_err(|_| GeoError::BudgetExceeded("бюджет проёма IFC"))?;
        max_err = max_err.max(err);
        unbounded |= unb;
    }
    Ok((max_err, unbounded))
}
/// Перенумеровывает локальные `SystemId` шарда в уникальные федеративные `(shard_id << 16) | seq`.
fn build_system_remap(
    next_shard_id: usize,
    system_of_product: &HashMap<u32, SystemId>,
) -> Result<HashMap<u32, SystemId>, GeoError> {
    let ovf = |_| GeoError::BudgetExceeded("превышен лимит систем/шардов для SystemId");
    let hi = u32::from(u16::try_from(next_shard_id).map_err(ovf)?) << 16;
    let mut uniq: Vec<u32> = system_of_product.values().map(|s| s.0).collect();
    uniq.sort_unstable();
    uniq.dedup();
    let _ = u16::try_from(uniq.len()).map_err(ovf)?;
    uniq.into_iter()
        .enumerate()
        .map(|(i, gid)| Ok((gid, SystemId(hi | u32::try_from(i + 1).map_err(ovf)?))))
        .collect()
}
