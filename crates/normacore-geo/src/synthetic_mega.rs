//! Генератор синтетической мега-BIM федерации многосекционного ЖК для тестов и бенчмарков
//! (до 1M+ инстансов, 12 дедуплицированных `BLAS`, аналитика Tier A и стояки, инварианты `I4`/`I8`).

use std::f64::consts::FRAC_PI_2;

use glam::{DQuat, DVec3};
use glamx::DPose3;
use normacore_core::{EntityId, GeometryQuality as Q};

use crate::{
    blas_store::BlasStore,
    ingest_types::PortEndpoint,
    model::{TlasEntry, TlasPart, TlasPartKind},
    primitives::{Aabb3, AnalyticPrimitive as Ap},
    tlas::TlasTable,
    topology::PortTopology,
    types::{
        BlasId, GeoElementKind as K, GeoError, MAX_PORT_ENDPOINTS, MAX_STOREYS, MemoryBudget,
        StoreyId, SystemId,
    },
};

/// Ширина секции ЖК (`30 м`), высота этажа (`3 м`) и число вертикальных стояков на ячейку.
const SECTION_W_M: f64 = 30.0;
const STOREY_H_M: f64 = 3.0;
const RISERS_PER_CELL: u32 = 4;
/// Индексы 6 квад-граней CCW-бокса (вершины по 3-битной маске знаков, нормали строго наружу).
const BOX_QUADS: [u32; 24] = [
    0, 2, 3, 1, 4, 5, 7, 6, 0, 1, 5, 4, 2, 6, 7, 3, 0, 4, 6, 2, 1, 3, 7, 5,
];
/// Спецификация 12 семейств `BLAS`: `(полуразмеры_м, chord_error_m, kind, system_id_or_0)`.
const MEGA_BLAS_SPECS: [([f64; 3], f64, K, u32); 12] = [
    ([1.50, 0.12, 1.45], 0.0, K::Wall, 0),
    ([1.20, 0.08, 1.40], 0.0, K::Wall, 0),
    ([0.45, 0.04, 1.05], 0.0, K::Door, 0),
    ([0.40, 0.03, 1.00], 0.0, K::Door, 0),
    ([0.75, 0.06, 0.75], 0.0, K::Window, 0),
    ([0.60, 0.06, 1.05], 0.0, K::Window, 0),
    ([0.35, 0.05, 0.28], 0.001, K::Terminal, 2),
    ([0.55, 0.05, 0.28], 0.001, K::Terminal, 2),
    ([0.10, 0.07, 0.08], 0.002, K::Pipe, 1),
    ([0.12, 0.09, 0.10], 0.002, K::Pipe, 3),
    ([1.35, 0.60, 0.75], 0.0, K::StairFlight, 0),
    ([0.18, 0.14, 0.14], 0.001, K::FireSeal, 4),
];

/// Дедуплицированный шаблон `BLAS`: `(BlasId, half_extents, chord_error_m, kind, system)`.
#[derive(Clone, Copy)]
struct BlasTpl(BlasId, DVec3, f64, K, Option<SystemId>);

/// Регистрирует 12 уникальных замкнутых CCW-шаблонов `BLAS` в `BlasStore`.
fn build_mega_blas(store: &mut BlasStore) -> Result<[BlasTpl; 12], GeoError> {
    let mut tris = Vec::with_capacity(12);
    for &[q0, q1, q2, q3] in BOX_QUADS.as_chunks::<4>().0 {
        tris.extend([[q0, q1, q2], [q0, q2, q3]]);
    }
    let mut out = Vec::with_capacity(MEGA_BLAS_SPECS.len());
    for (raw_he, chord, kind, sys) in MEGA_BLAS_SPECS {
        let he = DVec3::from_array(raw_he);
        let verts: [DVec3; 8] = std::array::from_fn(|bits| {
            let s = |m: usize| if bits & m == 0 { -1.0 } else { 1.0 };
            he * DVec3::new(s(1), s(2), s(4))
        });
        let bid = store.insert_mesh(&verts, &tris, chord, &[verts[0]])?;
        let sid = (sys > 0).then_some(SystemId(sys));
        out.push(BlasTpl(bid, he, chord, kind, sid));
    }
    out.try_into()
        .map_err(|_| GeoError::InvalidGeometry("12 BLAS"))
}

/// Создаёт `TlasPart` и вставляет `TlasEntry` элемента ячейки `(секция, этаж, local)` в `tlas`.
fn push_mega_elem(
    tlas: &mut TlasTable,
    endpoints: &mut Vec<PortEndpoint>,
    tpls: &[BlasTpl; 12],
    tier_a: &[(K, u32, Ap, DQuat); 6],
    meta: (u32, StoreyId, u32, f64, f64),
) -> Result<(), GeoError> {
    let (eid, storey, local, sec_x, z0) = meta;
    let entity_id = EntityId(eid);
    let (kind, quality, system_id, pkind, world_pose, world_aabb) = if local < RISERS_PER_CELL {
        // Вертикальный стояк системы `1..=4` с нижним и верхним `PortEndpoint`.
        let (system_id, fl) = (Some(SystemId(local + 1)), f64::from(local));
        let pos = DVec3::new(sec_x + 2.0 + 6.0 * fl, 2.0, z0 + 1.5);
        let prim = Ap::try_cylinder(1.5, 0.05 + 0.01 * fl)?;
        let pose = DPose3::from_parts(pos, tier_a[0].3);
        for (zv, s) in [(z0, -1.0), (z0 + STOREY_H_M, 1.0)] {
            let (position, axis) = (DVec3::new(pos.x, pos.y, zv), Some(DVec3::Z * s));
            endpoints.push(PortEndpoint {
                entity_id,
                position,
                axis,
                system_id,
            });
        }
        let aabb = prim.world_aabb(&pose)?;
        (
            K::Pipe,
            Q::Exact,
            system_id,
            TlasPartKind::Analytic(prim),
            pose,
            aabb,
        )
    } else {
        let slot = local - RISERS_PER_CELL;
        let (col, row, lay) = (
            f64::from(slot % 60),
            f64::from((slot / 60) % 60),
            f64::from((slot / 3_600) % 4),
        );
        let pos = DVec3::new(
            sec_x + 0.6 + col * 0.48,
            0.6 + row * 0.30,
            z0 + 0.25 + lay * 0.65,
        );
        let var = usize::try_from(slot % 18).map_err(|_| GeoError::BudgetExceeded("вариант"))?;
        if let Some(&BlasTpl(blas_id, he, chord_error_m, k, sys)) = tpls.get(var) {
            let q = if chord_error_m > 0.0 {
                Q::Approximate
            } else {
                Q::Exact
            };
            let pk = TlasPartKind::Mesh {
                blas_id,
                chord_error_m,
            };
            (
                k,
                q,
                sys,
                pk,
                DPose3::from_translation(pos),
                Aabb3::try_new(pos - he, pos + he)?,
            )
        } else {
            let &(k, s, prim, rot) = tier_a.get(var - 12).ok_or(GeoError::InvalidGeometry("A"))?;
            let (pose, sys) = (DPose3::from_parts(pos, rot), (s > 0).then_some(SystemId(s)));
            (
                k,
                Q::Exact,
                sys,
                TlasPartKind::Analytic(prim),
                pose,
                prim.world_aabb(&pose)?,
            )
        }
    };
    let part = TlasPart {
        kind: pkind,
        world_pose,
        world_aabb,
    };
    let entry = TlasEntry {
        entity_id,
        quality,
        kind,
        pose: world_pose,
        aabb: world_aabb,
        storey,
        class_id: None,
        system_id,
        step_id: eid,
        part_offset: 0,
        part_count: 0,
    };
    tlas.push_entry(entry, &[part], &[])
}

/// Генерирует синтетическую мега-BIM федерацию многосекционного ЖК (`sections × storeys × elements_per_cell`
/// инстансов, например `8 × 35 × 3_572 = 1_000_160`) с 12 шаблонами `BLAS`, аналитикой Tier A и стояками.
pub fn generate_mega_bim_federation(
    sections: u32,
    storeys: u32,
    elements_per_cell: u32,
    budget: MemoryBudget,
) -> Result<(TlasTable, BlasStore, PortTopology), GeoError> {
    if sections == 0 || storeys == 0 || elements_per_cell == 0 {
        return Err(GeoError::InvalidGeometry("размеры должны быть > 0"));
    }
    let ovf = GeoError::BudgetExceeded;
    let st_cap = usize::try_from(storeys)
        .ok()
        .filter(|&n| n <= MAX_STOREYS)
        .ok_or(ovf("число этажей > MAX_STOREYS"))?;
    let cells = sections.checked_mul(storeys).ok_or(ovf("ячейки"))?;
    cells
        .checked_mul(elements_per_cell)
        .ok_or(ovf("элементы"))?;
    let ep_n = cells
        .checked_mul(RISERS_PER_CELL.min(elements_per_cell))
        .and_then(|n| n.checked_mul(2));
    let ep_cap = ep_n
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n <= MAX_PORT_ENDPOINTS)
        .ok_or(ovf("число торцов > MAX_PORT_ENDPOINTS"))?;
    let (mut blas_store, mut tlas) = (BlasStore::in_memory(budget), TlasTable::new());
    let tpls = build_mega_blas(&mut blas_store)?;
    let mut storey_ids = Vec::with_capacity(st_cap);
    for st in 0..storeys {
        storey_ids.push(
            tlas.storeys_mut()
                .register_or_merge(format!("Этаж {}", st + 1), f64::from(st) * STOREY_H_M)?,
        );
    }
    // Повороты оси `Y` цилиндра `parry3d` на `+Z` (вертикаль) и `+X` (магистрали) + 6 пресетов Tier A.
    let (rz, rx, id) = (
        DQuat::from_rotation_x(FRAC_PI_2).normalize(),
        DQuat::from_rotation_z(-FRAC_PI_2).normalize(),
        DQuat::IDENTITY,
    );
    let tier_a = [
        (K::Column, 0, Ap::try_cylinder(1.5, 0.25)?, rz),
        (K::Pipe, 1, Ap::try_cylinder(0.9, 0.04)?, rx),
        (K::Wall, 0, Ap::try_cuboid(DVec3::new(1.2, 0.1, 1.5))?, id),
        (K::Beam, 0, Ap::try_cuboid(DVec3::new(1.5, 0.15, 0.2))?, id),
        (K::Slab, 0, Ap::try_cuboid(DVec3::new(1.5, 1.0, 0.1))?, id),
        (K::Duct, 4, Ap::try_cuboid(DVec3::new(0.8, 0.2, 0.15))?, id),
    ];
    let (mut endpoints, mut eid) = (Vec::with_capacity(ep_cap), 0u32);
    for sec in 0..sections {
        let sec_x = f64::from(sec) * SECTION_W_M;
        for (st_i, &storey) in storey_ids.iter().enumerate() {
            let st_u = u32::try_from(st_i).map_err(|_| ovf("этаж"))?;
            let z0 = f64::from(st_u) * STOREY_H_M;
            for local in 0..elements_per_cell {
                eid = eid.checked_add(1).ok_or(ovf("EntityId"))?;
                push_mega_elem(
                    &mut tlas,
                    &mut endpoints,
                    &tpls,
                    &tier_a,
                    (eid, storey, local, sec_x, z0),
                )?;
            }
        }
    }
    let mut topology = PortTopology::default();
    topology.build_endpoint_index(endpoints)?;
    Ok((tlas, blas_store, topology))
}
