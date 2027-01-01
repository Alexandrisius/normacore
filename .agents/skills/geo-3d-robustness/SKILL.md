---
name: geo-3d-robustness
description: "Робастная 3D-геометрия Solibri-класса в normacore-geo (f64, federation_origin, Fail-Closed): Cylinder/Cuboid Tier A, safe BlasStore+TLAS (glamx::DPose3), пошардовый ifc-lite-core/geometry, GWN на полых/дырявых мешах, ClashMatrix, 2.5D CDT+polyanya и SO(3) proptest."
---

# Робастная 3D-геометрия Solibri-класса (`normacore-geo`)

Опора: `docs/specs/geo-algebra-solibri.md` и `docs/architecture/adr/0002-mega-bim-federation-and-out-of-core.md`. Главные враги — потеря точности на госкоординатах, ложный `PASS` на полых/дырявых IFC-мешах, OOM на 1M элементов и грязные выгрузки Revit/Renga.

## 1. Точность `f64`, реальный `ifc-lite` v41 и Fail-Closed (I8)

- **Реальные крейты и типы:** `ifc-lite-core`, `ifc-lite-geometry`, `ifc-lite-processing` (`41.0`, `MPL-2.0`, используют `nalgebra 0.35`); `parry3d-f64 0.31` использует **`glamx 0.3::DPose3` (`parry3d_f64::math::Pose`)** и `glam 0.33::DVec3` (устаревший `Isometry3<f64>` удалён с 0.26!; `glamx 0.3` имеет встроенную feature `nalgebra` под `nalgebra ^0.35`).
- **Единый `federation_origin: DVec3` и скрытые ловушки `ifc-lite-geometry 41.0`:**
  - Инжести строго по 1 `ModelShard` за раз (`decode_at_uncached` для атрибутов).
  - Для элементов с проёмами (`IfcRelVoidsElement`) **обязательно вызывай `process_element_with_voids_parts(element, decoder, void_index)`** (`process_element_parts` не вычитает проёмы и замурует двери/окна!).
  - Складывай per-element `Mesh::origin (f64) + positions (f32)` в `f64` и переводи к единому `federation_origin: DVec3`.
  - **НЕ полагайся на `kernel::budget::tripped()` после возврата из `process_element*`** (`ElementScope::Drop` сбрасывает thread-local счётчики → вернёт `false` даже при деградации CSG!). Задавай лимиты через `kernel::budget::set_cap` / `set_element_cap` и дренируй диагностики роутера: **`GeometryRouter::take_csg_failures()` / `finish_product_failures()`, `take_budget_refusal_report()`, `take_host_opening_report()`** (`(FxHashMap<u32, HostOpeningDiagnostic>, u64)` / `tris_before == tris_after && rect_boxes_processed > 0`) → `GeometryQuality::Failed` → `Indeterminate`!
- **Грязные IFC (Revit/Renga/Archicad):**
  - Разбирай **`IfcRelAggregates`** (наследование геометрии дочерних `IfcStairFlight`/`IfcMember` к контейнеру и свойств родителя к частям).
  - Топологический фильтр стыков: гибрид `IfcRelConnectsPorts` (IFC2x3 `IfcRelConnectsPortToElement`, IFC4 `IfcRelNests`) + **геометрический fallback** по совпадению торцов/осей одной системы.
  - Проверяй сторону открывания двери по фактической 3D-геометрии полотна (в Revit `IfcDoor.OperationType` часто инвертирован); учитывай параметр `finish_allowance_mm`.

## 2. Tier A/B/C без потери точности и защита полого `TriMesh`

- **Tier A (`AnalyticPrimitive`, 0,000 мм ошибки хорды):** строго **`Cylinder`** (плоские торцы — **НИКОГДА `Capsule`** с полусферами!) и **`Cuboid`/OBB** из `extract_swept_disk` / `extract_analytic_extrusion` — **строго при `has_voids == false && !source_modified && no_boolean_ops`**. Плоскогранные тела с вырезами без дуг в `TriMesh` и так имеют 0,000 мм ошибки.
- **Tier B (поэлементный safe `BlasStore` + адаптивный LRU):** pack-файлы ≤ 256 МБ (`le_bytes` + `zstd` + индекс `BlasId → (pack_id, offset, len, xxh3)`, 0 `rkyv`/`unsafe`). Для каждого криволинейного меша храни вычисленную границу `chord_error_m` (`ifc-lite` ограничивает круговые профили 36 сегментами → 1,9 мм на Ø 1000 мм!). `TlasTable` хранит `DPose3` + AABB; `parry3d-f64` считает дистанции поверх `&*arc_trimesh`.
- **КРИТИЧНО — полый `TriMesh` в `parry3d-f64`:** `distance()` и `intersection_test()` рассматривают `TriMesh` как полую оболочку! Если объект B целиком внутри замкнутой стены A, `parry3d` вернёт `distance > 0` и `intersection = false`. **Строго при пересечении AABB И `distance > 0` (`!intersection`)** для любой пары с хотя бы одним `TriMesh` (вкл. `TriMesh × Analytic`) проверяй **двустороннюю вложенность**: для `TriMesh` — по **1 реальной вершине меша (не `AABB.center`!) от каждой связной компоненты** через **`|GWN| (f64)`** (для `Analytic` внутри `TriMesh` опорная точка — `Pose.translation`, а вершины `TriMesh` внутри `Analytic` проверяются точным `contains_point` выпуклого solid в `parry3d-f64`): при `|GWN| ≥ 0.75` → `distance = 0.0` и `intersection = true`; в неопределённой полосе на дырявом меше (`0.25 < |GWN| < 0.75`) → Fail-Closed **`Indeterminate`** (при `distance == 0` GWN НЕ вызывается, чтобы граничные касания не давали ложный `|GWN| ≈ 0.5`).
- **Честный Tier C («серая зона» по знаковому расстоянию `signed_d`):** глубокие пересечения (`penetration > chord_error_a + chord_error_b`) подтверждаются сразу (НЕ вызывают Tier C!). При `|signed_d - threshold| ≤ chord_error_a + chord_error_b`: (1) локальная перетесселяция в Rust до `0.05 мм` из `extract_analytic_*`; (2) для NURBS/`IfcAdvancedBrep` — опциональный трейт `ExternalBrepFallback` (минимальный STEP-подграф → `IfcConvert --kernel opencascade --mesher-linear-deflection 5e-5 --model-offset ...` в текстовый `.obj` (`f64`), строго через `Command::new` без shell, с таймаутом/лимитом памяти и OS-kill, валидированными путями кэша; `IfcConvert` НЕ считает `BRepExtrema`!); (3) иначе честный Fail-Closed `Indeterminate(ToleranceBoundary)`.

## 3. Пространственные индексы, `ClashMatrix` и эвакуация СН/СП

- **`ClashMatrix` (`SelectionSet A × SelectionSet B`)** на `RoaringBitmap` + **нарезка длинных (>10 м) 1D-элементов** на сегменты AABB для `rstar 0.13::RTree::bulk_load`.
- **Эвакуация по СН/СП (Ядро 5):**
  - Базовый поэтажный слой — **точный 2D/2.5D векторный граф проходимости (`i_overlay` + CDT → `polyanya 0.18` с `default-features = false`)**: не закрывает вокселями двери 800 мм и поддерживает вычет открытого дверного полотна (СП 1.13130 п. 4.3.3).
  - При использовании `rerecast 1.0` для сложной 3D-топографии: пиши тонкий адаптер к `polyanya` (избегая конфликта с `rerecast 0.5`), делай преобразование **`Z-up (f64) → локальный origin тайла → Y-up (f32)`** с сохранением CCW, проверяй `tile_cells < u16::MAX`, фильтруй строго АР-слои и сшивай границы тайлов вручную.
  - Лестничные марши в `MacroTopologyGraph` считай по **истинной 3D-длине уклона** (2D `polyanya` занижает на 15–25%), добавляй рассредоточенность выходов ($1.5\sqrt{P}$, $0.33D$) и потоки людей.

## 4. Обязательные `proptest`-инварианты
- SO(3)-вращение (`|Δ| < 1e-6` м), сдвиг `(500_000, 6_000_000, 150)`, GWN на дырявых мешах + полый `TriMesh`, `IfcRelAggregates`, серая зона цилиндра, 40-этажная башня и бенчмарк 1M инстансов.

## Gotchas
- **[parry3d-f64]** `TriMesh` полый при `distance()`/`intersection_test()` → строго при пересечении AABB **и `distance > 0` (`!intersection`)** проверять двустороннюю вложенность реальной вершины каждой связной компоненты через `|GWN| (f64)` (для `TriMesh × Analytic`: `Pose.translation` в GWN / `contains_point` solid) с Fail-Closed полосой `0.25..0.75`.
- **[ifc-lite 41.0]** `ElementScope::Drop` сбрасывает `kernel::budget::tripped()`, а `process_element_parts` не вычитает проёмы → использовать `process_element_with_voids_parts` и дренировать `take_csg_failures()`/`take_budget_refusal_report()`/`take_host_opening_report()`.
- **[rerecast 1.0]** Жёстко работает в **Y-up `f32`** с тихим кастом `width as u16` и не сшивает тайлы сам → преобразовывать `Z-up → Y-up`, проверять `< u16::MAX` и сшивать порталы явно.
