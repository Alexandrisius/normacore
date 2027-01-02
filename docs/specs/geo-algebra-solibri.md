# Спецификация универсальной 3D-геометрической алгебры (`normacore-geo`, Solibri-класс)

> **Принцип:** вместо хардкода частных строительных проверок `normacore-geo` реализует **6 ортогональных параметрических геометрических ядер**, из которых Rule DSL собирает любые нормы СН/СП/ГОСТ. Вся математика строго в **`f64`** с единым `federation_origin: DVec3`, в архитектуре **Federation + Tier A/B/C + ClashMatrix + Tile/Halo** (`ADR-0002`), с сохранением `unsafe_code = "forbid"` и по принципу **Fail-Closed** (`GeometryQuality::Failed` → `Indeterminate`).

## 0. Архитектура мега-BIM и реальных IFC (Revit/Renga/Archicad)

- **Федерация (`ModelFederation` + `ModelShard`):** 15–30 IFC-файлов (АР/КР/ОВ/ВК/ЭОМ) индексируются пошардово (`ifc-lite-core`/`ifc-lite-geometry` 41.1, `decode_at_uncached`, `process_element_with_voids_parts` для элементов с `IfcRelVoidsElement` и `process_element_parts` без проёмов, сложение `Mesh::origin (f64) + positions (f32)` к `federation_origin: DVec3`, настройка `kernel::budget::set_cap`/`set_element_cap` и дренаж диагностик роутера `take_csg_failures()` / `finish_product_failures()` / `take_budget_refusal_report()` / `take_host_opening_report()` / `take_unchecked_opening_volumes()` / `take_unsupported_items()` / `take_content_hash_oversized_ref_drops()` → `GeometryQuality::Failed`).
- **Реальные грязные IFC:**
  - полноценный разбор **`IfcRelAggregates`** (агрегация геометрии частей `IfcStairFlight`/`IfcMember` к контейнеру и свойств родителя к частям);
  - **гибридный топологический фильтр стыков:** `IfcRelConnectsPorts` (IFC2x3 `IfcRelConnectsPortToElement`, IFC4 `IfcRelNests`) + геометрический fallback по совпадению торцов/осей одной инженерной системы;
  - верификация стороны открывания двери по фактической 3D-геометрии полотна (страховка от сломанного `IfcDoor.OperationType` в Revit);
  - настраиваемый допуск на несмоделированную отделку стадии «П» (`finish_allowance_mm`);
  - **buildingSMART IDS 1.0 Data Readiness Gate** перед запуском проверок (аудит `% proxy`, `IfcSpace`, наборов `Pset_`/`RusSet_`/кириллицы).
- **Трёхуровневая геометрия без потери точности (0% грубой фасетизации, 0 `unsafe`):**
  1. **Tier A (`AnalyticPrimitive`, 0,000 мм ошибки хорды):** **`Cylinder`** (плоские торцы, НЕ `Capsule`!) и **`Cuboid`/OBB** напрямую из `ifc-lite-geometry::extract_swept_disk` / `extract_analytic_extrusion` — строго при `has_voids == false && !source_modified && no_boolean_ops`. Плоскогранные `TriMesh` без дуг и так имеют 0,000 мм ошибки.
  2. **Tier B (поэлементный `BlasStore` + адаптивный LRU):** дедуплицированные шаблоны (`IfcRepresentationMap` + хеш) в pack-файлах ≤ 256 МБ в **100% safe бинарном формате (`to_le_bytes` + `zstd`)** с индексом `BlasId → (pack_id, offset, len, xxh3)` и вычисленной верхней границей `chord_error_m`. Safe `pread` (per-thread хэндлы на Windows) читает отдельный `BlasEntry` (1–100 КБ) в `Arc<TriMesh>` (`parry3d-f64 0.31`) под `MemoryBudget` (до 32 ГБ на 64 ГБ станции / 2–4 ГБ на малом хосте). `TlasTable` хранит `glamx::DPose3` (`parry3d_f64::math::Pose`) и AABB; `parry3d-f64` считает дистанции поверх `&*arc_trimesh` с **обязательной двусторонней проверкой полого `TriMesh` при пересечении AABB и `distance > 0` (`!intersection`)** через `|GWN| (f64)` (вкл. `TriMesh × Analytic`, по 1 реальной вершине на связную компоненту, полоса `0.25 < |GWN| < 0.75 → Indeterminate`).
  3. **Tier C (честная защита «серой зоны» по знаковому расстоянию `signed_d`):** глубокие пересечения (`penetration > chord_error_a + chord_error_b`) подтверждаются сразу без Tier C; при `|signed_d - threshold| ≤ chord_error_a + chord_error_b` — локальная перетесселяция в Rust до `0.05 мм` из `extract_analytic_*`; для NURBS/`IfcAdvancedBrep` — опциональный трейт `ExternalBrepFallback` (минимальный STEP-подграф двух сущностей → `IfcConvert --kernel opencascade --mesher-linear-deflection 5e-5 --model-offset ...` в текстовый `.obj` (`f64`) с таймаутом/OS-kill); при неразрешимости или отсутствии CLI — `Indeterminate(ToleranceBoundary)`.
- **Матрица проверок (`ClashMatrix`), тайлирование и `MacroTopologyGraph`:** `SelectionSet A × SelectionSet B` на `RoaringBitmap`, `(storey_id, tile_xy) + Halo`, нарезка длинных (>10 м) 1D-элементов в `rstar::RTree::bulk_load`, резидентный `MacroTopologyGraph` (`petgraph`).

## Ядро 1 — Универсальные расстояния и генплан (`ComponentDistance`, аналог `SOL/222`)

Параметризуется типом измерения, режимом (`Min`, `Max`, `Range`), порогом, `finish_allowance_mm` и квантификатором (`count >= K` / `count == 0`):
- `Shortest3D` (наружная поверхность ↔ поверхность + GWN-защита вложенности), `Centerline3D`, `AxisAligned(X | Y | Z)`, `VerticalDirectlyAbove/Below`, `VerticalWithinOffset(r)`, `HorizontalBetweenFootprints` (`i_overlay`/`geo`), `HorizontalAlongside/FacingWithin(dist)`, `LocalHostBasis(u, v, w)` (поиск пары «радиатор ↔ окно» без явной связи в IFC), а также межзданиевые разрывы и пожарные проезды (`SiteContext`, СН 2.02.05 Табл. 7–8) + гибридный фильтр стыков.

## Ядро 2 — Пересечения, проёмы и транзит (`Intersection & Transit`, `SOL/1, 172, 216, 218`)

- Жёсткие и мягкие коллизии с минимальной глубиной/объёмом проникновения `> ε` (с проверкой полной вложенности через GWN) и 3D AABB конфликта.
- Валидация проёмов/отверстий в балках/стенах и противопожарных преградах (наличие ОЗК/муфты в точке проходки).
- **Транзит (`Transit / Pass-Through`):** инженерная трасса пересекает объём помещения, входит/выходит через границы и не обслуживает терминалы внутри.

## Ядро 3 — Контейнмент, помещения и оболочка (`Containment & Envelope`, `SOL/202, 212`)

- Точное определение `Inside | PartialOverlap | Boundary | Outside` через 2.5D-призму + **Generalized Winding Number (`f64`, Van Oosterom–Strackee)** + пересечение оболочки (без `contains_point` на дырявых мешах).
- Валидация помещений: замкнутость, наложения `IfcSpace`, высота в свету (`Clear Headroom`), наружный контур здания (`SOL/212` → вывод роли `External`), смежность помещений (→ вывод роли `FireBarrier`), вертикальное наложение этажей (`i_overlay`: «мокрое над жилым»).

## Ядро 4 — Свободные зоны, двери, окна, лестницы, пандусы (`FreeSpace & Access`, `SOL/207–211`)

- Виртуальные 3D-зоны свободного пространства: круг разворота коляски Ø 1,5 м (СН 3.02.12 / СП 59), зоны перед/за/сбоку двери (с 3D-верификацией стороны открывания), площадки лестниц и пандусов, зоны обслуживания щитов.
- Уклоны, ступени (`2h + b`), пороги, подоконники и ориентация по `TrueNorth`.

## Ядро 5 — 3D-пути эвакуации по СН/СП и связность сетей (`Egress & Network`, `SOL/179, 190`)

- **Точный поэтажный 2D/2.5D векторный граф проходимости** (`i_overlay` полигоны полов/преград + CDT → **`polyanya 0.18`** с `default-features = false`): гарантированно не «закрывает» вокселями узкие двери 800 мм и поддерживает **вычет открытого дверного полотна из ширины коридора** (СП 1.13130 п. 4.3.3).
- Опциональный потайловый адаптер **`rerecast 1.0`** (явное преобразование `Z-up (f64) → локальный origin тайла → Y-up (f32)` с сохранением CCW, строго по АР-слоям, assert `tile_cells < u16::MAX` и собственная сшивка границ тайлов) для сложной 3D-топографии/пандусов.
- Сшивка этажей через **`MacroTopologyGraph` (`petgraph`)** с **истинной 3D-длиной наклонных лестничных маршей**, расчётом пути от наиболее удалённой точки помещения, **формулами рассредоточенности выходов** ($L \ge 1.5\sqrt{P}$ или $0.33D$, СП 1.13130 п. 4.2.16) и модулем **накопления людских потоков (Occupant Load & Flow Density)**.

## Ядро 6 — Сравнение ревизий и аудит качества геометрии (`ModelDiff`, `SOL/206`)

- Дифф двух ревизий шардов с выдачей `dirty_tiles` / `dirty_systems` для инкрементальной перепроверки + аудит `GeometryQuality`.

## Обязательные инварианты тестирования (`proptest` + бенчмарки)

- **SO(3)-инвариантность** (`|Δ| < 1e-6` м), **сдвиг на госкоординаты** `(500_000.0, 6_000_000.0, 150.0)` за счёт `federation_origin`, **грязные меши** (вывернутые нормали, микрощели, полый `TriMesh`, диагностики сбоев CSG/бюджета `ifc-lite`, `IfcRelAggregates`), **защита «серой зоны» хорды на цилиндре**, **40-этажная башня** и **1 000 000 инстансов (35-эт. ЖК, 8 секций)** с контролем `MemoryBudget` и `ClashMatrix`.
