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
use ifc_lite_geometry::{
    GeometryRouter, ItemDedupCache, Mesh, RouterConfig, TessellationQuality, kernel,
};
use normacore_core::{
    FederationError, GeometryQuality as Q, ModelFederation, ShardId, ShardRegistration,
};
use rustc_hash::FxHashMap;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use twox_hash::XxHash3_64;

/// Интервал очистки кэшей сущностей и точек в `EntityDecoder` на мега-BIM.
const DECODER_CACHE_CLEAR_INTERVAL: usize = 4_096;
/// Интервал полной очистки всех кэшей `EntityDecoder` (включая `placement_transform_cache`).
const DECODER_FULL_CACHE_CLEAR_INTERVAL: usize = 16_384;
/// Верхний порог уникальных записей в общем `ItemDedupCache` до пересоздания кэша.
const DEDUP_CACHE_MAX_ENTRIES: usize = 4_096;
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
    let mut rel = scan_ifc_relations(content, &mut EntityDecoder::new(content))?;
    if rel.product_ids.len() > c.max_shard_parts {
        return Err(E::BudgetExceeded(
            "число продуктов в шарде превышает max_shard_parts",
        ));
    }
    let idx_arc: Arc<EntityIndex> =
        Arc::new(rel.entity_spans.iter().map(|(&k, &v)| (k, v)).collect());
    if !c.capture_brep_subgraphs {
        rel.entity_spans.clear();
        rel.entity_spans.shrink_to_fit();
    }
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
    let (mut dedup, _budget_guard) = (GeometryRouter::new_dedup_cache(), CsgBudgetGuard::enter(c));
    let (storeys, st_map) =
        build_shard_storeys(&rel, &idx_arc, &mut decoder, &base_router, unit_scale, rtc)?;
    let mut sorted_storeys: Vec<_> = storeys.iter().map(|s| (s.elevation_m, s.id)).collect();
    sorted_storeys.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.0.cmp(&b.1.0)));

    let ovf_u32 = |_| E::BudgetExceeded("число элементов/частей шарда превышает u32");
    let ovf_u16 = |_| E::BudgetExceeded("число частей элемента превышает u16");
    let off = federation.total_entities();
    let entity_count = u32::try_from(rel.product_ids.len()).map_err(ovf_u32)?;
    let _ = off
        .checked_add(entity_count)
        .ok_or(FederationError::EntityCountOverflow)?;
    let sys_map = build_system_remap(federation.shards().len(), &rel.system_of_product)?;
    let (s2e, step_to_entry_idx) = allocate_entity_maps(&rel.product_ids, off)?;
    let mut entries = Vec::with_capacity(rel.product_ids.len());
    // Флаги явного сбоя собственного `Representation` (защищают родителя от перезаписи детьми).
    let mut own_rep_failed = vec![false; rel.product_ids.len()];
    let (mut parts, mut refine_sources, mut port_endpoints) =
        (Vec::new(), HashMap::new(), Vec::new());
    let (mut diagnostics, mut brep_budget_remaining) =
        (IngestDiagnostics::default(), c.max_shard_brep_bytes);
    let (sys_of, st_of) = (&rel.system_of_product, &rel.storey_of_product);

    for (prod_idx, &(step_id, kind)) in rel.product_ids.iter().enumerate() {
        if prod_idx > 0 {
            if prod_idx.is_multiple_of(DECODER_FULL_CACHE_CLEAR_INTERVAL) {
                decoder.clear_cache();
            } else if prod_idx.is_multiple_of(DECODER_CACHE_CLEAR_INTERVAL) {
                decoder.clear_entity_cache();
                decoder.clear_point_cache();
            }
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
        let (has_voids, has_rep) = (voids.is_some(), entity.get_ref(6).is_some());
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
            spans: &rel.entity_spans,
            max_brep_bytes_remaining: brep_budget_remaining,
        };
        let Ok(mut res) = try_extract_tier_a_and_meta(&entity, &mut decoder, &base_router, &ctx)
        else {
            own_rep_failed[entry_idx] = true;
            entries.push(make_entry(Q::Failed, point_aabb, 0));
            continue;
        };
        brep_budget_remaining = brep_budget_remaining.saturating_sub(res.brep_bytes_used);

        // Ветка Tier A: элемент целиком представлен аналитическими примитивами без вырезов.
        if !res.tier_a_parts.is_empty() && decoder.refused_records() == 0 {
            check_parts_limit(parts.len(), res.tier_a_parts.len(), c.max_shard_parts)?;
            let part_count = u16::try_from(res.tier_a_parts.len()).map_err(ovf_u16)?;
            for &part in &res.tier_a_parts {
                parts.push(part);
                maybe_push_tier_a_endpoints(entity_id, kind, sys_id, &part, &mut port_endpoints);
            }
            let aabb = union_parts_aabb(&res.tier_a_parts, base_pose.translation)?;
            diagnostics.tier_a_count = diagnostics.tier_a_count.saturating_add(1);
            entries.push(make_entry(Q::Exact, aabb, part_count));
            continue;
        }

        // Ветка Tier B: учёт кривизны/бюджета проёмов ДО тесселяции и изолированный `GeometryRouter`.
        if let Some(v) = voids {
            let Ok((ve, vu)) = max_voids_chord_error(v, &mut decoder, &base_router, &ctx) else {
                own_rep_failed[entry_idx] = true;
                entries.push(make_entry(Q::Failed, point_aabb, 0));
                continue;
            };
            res.chord_error_m = res.chord_error_m.max(ve);
            res.has_unbounded_curvature |= vu;
        }
        let refine_arc = res.refine_source.map(Arc::new);
        let out = run_product_mesh_scope(&rcfg, &mut dedup, &entity, &mut decoder, voids);
        let (csg_f, open_f, unsup_f) = out.flags;
        let csg_ev = usize::from(csg_f || (unsup_f && !has_voids));
        let open_ev = out.opening_events.max(u64::from(unsup_f && has_voids));
        let diag = &mut diagnostics;
        diag.csg_failure_events = diag.csg_failure_events.saturating_add(csg_ev);
        diag.budget_refusal_events = diag.budget_refusal_events.saturating_add(out.budget_total);
        diag.failed_opening_events = diag.failed_opening_events.saturating_add(open_ev);
        let mut failed = out.meshes.is_err() || csg_f || out.budget_total > 0 || open_f || unsup_f;
        let (mut effective_chord, mut elem_parts) = (res.chord_error_m, Vec::new());
        if !failed && let Ok(meshes) = out.meshes {
            if res.has_unbounded_curvature && !meshes.is_empty() {
                let scaled_err = circle_chord_error(0.5 * max_mesh_local_diag(&meshes), 16)
                    .max(COMPLEX_CURVE_CHORD_ERROR_M);
                effective_chord = effective_chord.max(scaled_err);
            }
            let non_empty = |m: &&Mesh| !m.positions.is_empty() && !m.indices.is_empty();
            for mesh in meshes.iter().filter(non_empty) {
                match ingest_mesh_to_part(mesh, rtc, effective_chord, blas_store) {
                    Ok(part) => {
                        elem_parts.push(part);
                        check_parts_limit(parts.len(), elem_parts.len(), c.max_shard_parts)?;
                    }
                    Err(e @ (E::Io(_) | E::CorruptedBlas(_) | E::BudgetExceeded(_))) => {
                        return Err(e);
                    }
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
        }
        if failed || elem_parts.is_empty() {
            if failed {
                own_rep_failed[entry_idx] = true;
            }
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
        let q = if effective_chord > 0.0 {
            Q::Approximate
        } else {
            Q::Exact
        };
        diagnostics.tier_b_count = diagnostics.tier_b_count.saturating_add(1);
        entries.push(make_entry(q, aabb, part_count));
    }

    resolve_aggregates_bottom_up(
        &rel,
        &idx_arc,
        &step_to_entry_idx,
        &sorted_storeys,
        &mut decoder,
        &mut AggregateResolveState {
            entries: &mut entries,
            own_rep_failed: &own_rep_failed,
            parts: &mut parts,
            refine_sources: &mut refine_sources,
            diagnostics: &mut diagnostics,
            max_shard_parts: c.max_shard_parts,
        },
    )?;
    diagnostics.failed_count = entries.iter().filter(|e| e.quality == Q::Failed).count();
    let port_edges = rel
        .port_edges
        .iter()
        .filter_map(|&(a, b)| Some((*s2e.get(&a)?, *s2e.get(&b)?)))
        .collect();
    let aggregate_pairs = build_transitive_aggregate_pairs(&rel.aggregates, &s2e);
    let space_boundaries = rel
        .space_boundaries
        .iter()
        .filter_map(|&(sp, el, is_external)| {
            let (space_id, element_id) = (*s2e.get(&sp)?, *s2e.get(&el)?);
            Some(SpaceBoundaryLink {
                space_id,
                element_id,
                is_external,
            })
        })
        .collect();
    let door_fillings = rel
        .door_fillings
        .iter()
        .filter_map(|&(f, op, h)| {
            let (filling_id, opening_id, host_id) = (*s2e.get(&f)?, *s2e.get(&op)?, *s2e.get(&h)?);
            Some(DoorFillingLink {
                filling_id,
                opening_id,
                host_id,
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
    meshes: ifc_lite_geometry::Result<Vec<Mesh>>, // меши продукта
    budget_total: u64,                            // отказы `kernel::budget`
    opening_events: u64,                          // провалы вырезания проёмов
    flags: (bool, bool, bool),                    // `(csg, opening, unsup)`
}
/// Выполняет тесселяцию одного продукта в изолированном `GeometryRouter` и дренирует диагностики.
fn run_product_mesh_scope(
    router_cfg: &RouterConfig,
    dedup_cache: &mut ItemDedupCache,
    entity: &ifc_lite_core::DecodedEntity,
    decoder: &mut EntityDecoder,
    void_ids: Option<&[u32]>,
) -> ProductMeshOutcome {
    let mut r = GeometryRouter::from_config(router_cfg.clone());
    r.enable_content_dedup_shared(dedup_cache.clone());
    let outcome = r.with_product_csg_scope(|| {
        let _elem_budget = kernel::budget::enter_element();
        let sv: FxHashMap<_, _> = void_ids
            .into_iter()
            .map(|v| (entity.id, v.to_vec()))
            .collect();
        let meshes = r.process_element_with_voids_parts(entity, decoder, &sv);
        let csg_failed = !r
            .finish_product_failures()
            .is_ok_and(|pf| pf.records.is_empty() && pf.items.is_empty());
        let (budget_total, _) = r.take_budget_refusal_report();
        let (host_diag, no_ops) = r.take_host_opening_report();
        let unchecked = r.take_unchecked_opening_volumes();
        let csg_open = host_diag.values().fold(0u64, |acc, d| {
            acc.saturating_add(u64::try_from(d.csg_failure_count).unwrap_or(u64::MAX))
        });
        let opening_events = no_ops.saturating_add(unchecked).saturating_add(csg_open);
        let unsup = !r.take_unsupported_items().is_empty()
            || r.take_content_hash_oversized_ref_drops() > 0
            || !decoder.take_refused_record_ids().is_empty();
        let flags = (csg_failed, opening_events > 0, unsup);
        ProductMeshOutcome {
            meshes,
            budget_total,
            opening_events,
            flags,
        }
    });
    // При любом сбое продукта немедленно сбрасываем `ItemDedupCache`, чтобы не отравить следующие.
    let f = outcome.flags;
    let tainted = outcome.meshes.is_err() || outcome.budget_total > 0 || f.0 || f.1 || f.2;
    if tainted || r.dedup_unique_count() > DEDUP_CACHE_MAX_ENTRIES {
        *dedup_cache = GeometryRouter::new_dedup_cache();
    }
    outcome
}
/// Вычисляет максимальную ошибку хорды и флаг неограниченной кривизны среди проёмов элемента.
/// Ошибку `GeoError::BudgetExceeded` пробрасывает немедленно (защита от OOM-бомбы в проёме).
fn max_voids_chord_error(
    void_ids: &[u32],
    decoder: &mut EntityDecoder,
    base_router: &GeometryRouter,
    base_ctx: &AnalyticExtractContext<'_>,
) -> Result<(f64, bool), GeoError> {
    let ctx = AnalyticExtractContext {
        has_voids: false,
        capture_brep: false,
        max_brep_bytes_remaining: 0,
        ..*base_ctx
    };
    let (mut max_err, mut unbounded) = (0.0_f64, false);
    for &opening_id in void_ids {
        let res = decoder
            .decode_by_id(opening_id)
            .map_err(|_| GeoError::InvalidGeometry("ошибка проёма"))
            .and_then(|ent| try_extract_tier_a_and_meta(&ent, decoder, base_router, &ctx));
        match res {
            Ok(m) => {
                max_err = max_err.max(m.chord_error_m);
                unbounded |= m.has_unbounded_curvature;
            }
            Err(err @ GeoError::BudgetExceeded(_)) => return Err(err),
            Err(_) => (max_err, unbounded) = (max_err.max(COMPLEX_CURVE_CHORD_ERROR_M), true),
        }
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
