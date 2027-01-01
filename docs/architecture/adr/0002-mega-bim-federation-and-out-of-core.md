# ADR-0002: Архитектура мега-BIM (федерация 5–10 ГБ, 1–3M элементов, 50–100M параметров)

- **Статус:** `ACCEPTED`
- **Затрагивает:** `normacore-core`, `normacore-dsl`, `normacore-geo`, `normacore-engine`, `normacore-formal`, `normacore-ai`, `normacore-mcp`, `normacore-api`, `apps/web`

## Контекст

Типовой реальный объект (30–40-этажный ЖК на 6–10 секций с подземным паркингом или крупный завод) состоит из федерации **15–30 IFC-файлов** (АР, КР, ОВ, ВК, ЭОМ, СС) суммарно **5–10 ГБ**, содержащей **1–3 млн элементов**, **50–100 млн параметров** (разреженность ~99% по тысячам свойств онтологии) и проверяемой против **100 000+ правил** СН/СП РБ и РФ.

Аудит и проверка реальных крейтов (`ifc-lite-*`, `parry3d-f64 0.31`, `rerecast 1.0`, `polyanya 0.18`, `rkyv 0.8`, `Z3`, `IfcConvert`) выявили критические точки отказа наивной реализации:
1. Плоский `TriMesh` + `parry3d-f64::Bvh` без инстансинга на 1M элементов съедает **50–90 ГБ RAM**; при этом `parry3d::TriMesh` — полая оболочка (объект целиком внутри стены даёт `distance > 0` и `intersection = false` без GWN).
2. `#[derive(rkyv::Archive)]` генерирует `unsafe impl Portable` и физически несовместим с workspace-линтом `unsafe_code = "forbid"`, а `ArchivedTriMesh` в `parry3d-f64` не реализует `Shape` (всё равно требуется десериализация в heap `Arc<TriMesh>`).
3. Плотный SoA (1M × 5K свойств) съедает **80 ГБ RAM**; слив 50M параметров в PostgreSQL 18 раздувает БД на **12–15 ГБ/ревизию**.
4. `IfcConvert` — исключительно конвертер файлов (`LGPL-3.0` + `OCCT LGPL-2.1`), не умеющий считать `BRepExtrema_DistShapeShape`; а `ifc-lite` v41 ограничивает круговые профили 36 сегментами (1,9 мм сагитты на Ø 1000 мм), имеет per-element `Mesh::origin (f64)`, требует `process_element_with_voids_parts` для вычитания проёмов и сбрасывает `kernel::budget::tripped()` в `ElementScope::Drop` (деградацию CSG нужно снимать через диагностики роутера `take_csg_failures()` / `take_budget_refusal_report()` / `take_host_opening_diagnostics()`).
5. Глобальный `rerecast::Heightfield` по 40 этажам требует 20+ ГБ RAM, тихо усекает `width as u16`, работает в Y-up `f32`, закрывает вокселями узкие двери 800 мм и не имеет Detour-сшивки тайлов.
6. Длинные вертикальные стояки (120 м) деградируют `rstar` с $O(\log N)$ до $O(N)$; в реальных Revit/Renga IFC сломаны `IfcRelConnectsPorts` и `IfcDoor.OperationType`, а `IfcStair`/`IfcCurtainWall` — контейнеры `IfcRelAggregates` без собственной геометрии.
7. Наивная загрузка 100K правил в Z3 (и неверная формула $\bigwedge(ctx \to target)$ или `Z3 qe` с `UF`) ломает аудитор противоречий; дрейф округления `ScaledI64`/`Decimal` против `Z3 Real` ломает DRT.

## Принятые решения

1. **Федерация, пошардовый ingest и `IDS 1.0` Pre-Check:**
   - Каждый IFC-файл индексируется отдельно в `ModelShard(ShardId(u16))` (`ifc-lite-core`/`ifc-lite-geometry` 41.0, `decode_at_uncached` для атрибутов, `process_element_with_voids_parts` для элементов с `IfcRelVoidsElement` и `process_element_parts` без проёмов, сложение `Mesh::origin (f64) + positions (f32)` к единому `federation_origin: DVec3`, настройка `kernel::budget::set_cap`/`set_element_cap` и дренаж диагностик роутера `take_csg_failures()`/`finish_product_failures()`/`take_budget_refusal_report()`/`take_host_opening_diagnostics()` → `GeometryQuality::Failed` → `Indeterminate`).
   - Внутренние горячие ключи — плотные `u32` (`ClassId`, `RoleId`, `PropId`, `EntityId`).
   - Поддержка реальных грязных IFC: разбор `IfcRelAggregates` (наследование геометрии частей и свойств родителя), гибридный фильтр стыков (`IfcRelConnectsPorts`/`IfcRelNests` + геометрический контакт осей/торцов системы), верификация `IfcDoor.OperationType` по 3D-полотну, допуск на несмоделированную отделку (`finish_allowance_mm`) и **buildingSMART IDS 1.0 Data Readiness Gate** до запуска норм.
2. **Трёхуровневая точная геометрия (0% грубой фасетизации) + 100% Safe `BlasStore`:**
   - **Tier A (`AnalyticPrimitive`, 0,000 мм ошибки хорды):** строго **`Cylinder`** (плоские торцы, НЕ `Capsule`!) и **`Cuboid`/OBB** напрямую из `ifc-lite-geometry::extract_swept_disk` / `extract_analytic_extrusion` — **строго при `has_voids == false && !source_modified && no_boolean_ops`**. Плоскогранные тела с вырезами без дуг в `TriMesh` и так имеют 0,000 мм ошибки хорды.
   - **Tier B (поэлементный `BlasStore` + адаптивный LRU без `rkyv` и `unsafe`):** дедуплицированные шаблоны (`IfcRepresentationMap` + контент-хеш) хранятся в pack-файлах ≤ 256 МБ в **100% safe бинарном формате (`to_le_bytes` + `zstd`)** с таблицей смещений `BlasId → (pack_id, offset_u64, len_u32, xxh3_u64)` и вычисленной верхней границей `chord_error_m`. Позиционный `pread` (на Windows — per-thread хэндлы в `thread_local!`, чтобы `seek_read` не сериализовался ядром) читает **конкретный `BlasEntry` (1–100 КБ)**, проверяет `xxh3`, собирает `Arc<TriMesh>` (`parry3d-f64 0.31`) и кладёт в адаптивный LRU (`MemoryBudget`: до 24–32 ГБ на 64 ГБ хосте или 2–4 ГБ на скромном сервере). `TlasTable` хранит `glamx::DPose3` (`parry3d_f64::math::Pose`) и AABB; `parry3d-f64` считает дистанции напрямую поверх `&*arc_trimesh` + при пересечении AABB **и `distance > 0` (`!intersection`)** обязательная двусторонняя проверка полого `TriMesh` (вкл. пары `TriMesh × Analytic` через `Pose.translation`/`contains_point`, по 1 реальной вершине от каждой связной компоненты, `|GWN|` + полоса `0.25 < |GWN| < 0.75 → Indeterminate`).
   - **Tier C (честная защита «серой зоны» по знаковому расстоянию `signed_d`):** глубокие пересечения (`penetration > chord_error_a + chord_error_b`) сразу подтверждаются без вызова Tier C; при попадании `|signed_d - threshold| ≤ chord_error_a + chord_error_b`: (а) для аналитических профилей/дуг — локальная перетесселяция в Rust до `0.05 мм`; (б) для NURBS/`IfcAdvancedBrep` — опциональный трейт `ExternalBrepFallback` (вырезание минимального STEP-подграфа двух элементов в крошечный `.ifc` → батчевая перетесселяция через `IfcConvert --kernel opencascade --mesher-linear-deflection 5e-5 --model-offset ...` в текстовый `.obj` (`f64`) с жёстким таймаутом и OS-kill); (в) если граница не разрешена или CLI отсутствует — честный Fail-Closed `Indeterminate(ToleranceBoundary)`.
3. **Sparse Typed CSC (хранение) vs `ExactRational` (вычисления) + граница A-Box вне PG18:**
   - В A-Box CSC хранятся `present: RoaringBitmap` + плотные колонки (`ScaledI64` 8B с колоночным `scale: i8` и overflow-колонкой, `u32` интернированные строки, `RoaringBitmap` для `bool`) + Zstd Parquet на диске (**0 строк A-Box в PostgreSQL 18**).
   - Вычисления в Core IR / Rust VM / SMT идут в **точной рациональной арифметике `ExactRational` (`i128/i128` + fallback `BigRational` == нативный `Z3 Real`)** + явный оператор `Round(mode, step)` и защита `den == 0 → Err(DivByZero)` (0 дрейфа в DRT, 0 переполнений `i64`).
4. **Матрица проверок, тайлирование, эвакуация СН/СП и `StreamingResultSink`:**
   - Первоклассная **`ClashMatrix` (`SelectionSet A × SelectionSet B` на `RoaringBitmap`)** + sound **`RuleSelector` Pushdown** (`matches(P) | !present(p)`, без молчаливого отсева отсутствующих атрибутов!).
   - **`StreamingResultSink`:** `COMPLIANT` и `NOT_APPLICABLE` → битовые маски/счётчики; `INSUFFICIENT_INFORMATION` → компактная агрегация `(rule_id, missing_prop_id) → RoaringBitmap` + репрезентативные примеры; полные записи и 3D Evidence → `NON_COMPLIANT`, `INDETERMINATE`, `HUMAN_REQUIRED`.
   - Нарезка длинных (>10 м) 1D-элементов в `rstar::RTree::bulk_load`; поэтажная эвакуация по СН/СП на **точном 2D/2.5D векторном графе проходимости (`i_overlay` + CDT → `polyanya` `default-features = false`)** для дверей 800 мм и вычета дверных полотен + тонкий адаптер для потайлового `rerecast 1.0` (Z-up→Y-up) + **истинная 3D-длина лестничных маршей**, рассредоточенность выходов ($1.5\sqrt{P}$, $0.33D$) и потоки людей в `MacroTopologyGraph`.
5. **2-этапный AE-SMT в Z3 + `ascent` ДО Z3 + `normacore-mcp` State-Machine:**
   - `ascent` Datalog применяет `overrides[]`/`exclude_when`/`alternative_compliance`/`lex superior/posterior/specialis` и `RegulatoryScope` **ДО** Z3, замыкает бакеты по `DerivedProperties` и режет по атомарным контекстным ячейкам.
   - Z3 проверяет истинную формулу противоречия $\exists x_{\text{ctx}}\forall y_{\text{var}}$ (Fast-path `SAT(ctx)` + `UNSAT(target)` + MARCO с бюджетом `max_muses_per_bucket`; Parametric-path без `UF` через `LRA`/`LIA` проекцию / CEGAR; **запрет `Z3 qe` на `UF`**) и выдаёт честные 5 статусов находок (`PROVEN_CONFLICT` vs `CONDITIONAL_SPATIAL_CONFLICT` и др.).
   - MCP вынесен в верхнеуровневый крейт `normacore-mcp` (`rmcp 3.x`) поверх серверной машины состояний `DigitizationJob → WorkUnit`; в браузер (`@ifc-lite/wasm`) отдаётся только серверный chunked LOD.

## Отклонённые альтернативы

- **`rkyv` + `memmap2` в `BlasStore`:** `#[derive(rkyv::Archive)]` несовместим с `unsafe_code = "forbid"`, а `ArchivedTriMesh` не реализует `parry3d::Shape`; 100% safe бинарный pack-формат + `zstd` + поэлементный `pread` проще, быстрее на точечных чтениях и полностью безопасен.
- **Грубая фасетизация как в Navisworks:** искажает зазоры и коллизии на миллиметры/сантиметры.
- **Выдуманный «`IfcConvert` B-Rep distance CLI»:** `IfcConvert` — только конвертер файлов; используется строго как опциональный перетесселятор минимальных NURBS-подграфов.
- **Плоские `TriMesh` / плотный SoA / A-Box в PG18 / `bosk` (не умеет multiclass):** не выдерживают реальный масштаб или производственные требования.

## Последствия

- **Плюсы:** 100% сохранение `unsafe_code = "forbid"`; 0% грубой фасетизации; честная математическая эквивалентность `Rust VM == Z3`; пик RAM 4–8 ГБ на 1M элементов (адаптивно до 32 ГБ кэша на 64 ГБ хосте); покрытие реальных СН/СП РБ и РФ.
- **Цена:** строгие контракты типов на старте (`u32`-ID, `ExactRational`, `SmartTables v3`, `DerivedProperties`, `RegulatoryScope`) и разбивка `normacore-geo` на две чистые волны (`#5A` и `#5B`).
