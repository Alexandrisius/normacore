# NormaCore — Продуктовый канон и Мастер-план автономного рывка (Вечное Rust-ядро)

> **Стратегический принцип 48-часового рывка:** **100% усилий и лимитов направляются в изолированное вечное Rust-ядро (`#3 → #4 → #5A → #6 → #7`, затем `#5B` и при запасе `#8`)** — сначала доводим **сквозной вертикальный срез** от реальных норм СН РБ / СП РФ и грязных IFC до BCF и Z3-доказательства противоречий, исключая бутафорские заглушки. UI (`apps/web`) и CRUD API (`#9`) отложены (`status:waiting-trigger`).

## 1. Политика работы с архивом (`D:\Project\AI\Архив\normacore-legacy-2026`)

Агентам **запрещено** автономно открывать архивную папку legacy (только по прямому запросу владельца).
- **Переносим (10 решений):** полииерархия DAG (`isPrimary`, non-cascading soft-delete), детерминированное наследование атрибутов, `OntologyScope`, аффинная конвертация единиц СИ, `SmartTables` (расширены до v3 с `CellValue`/`modifiers[]`), трассировка до пункта нормы, разделение T-Box и маппинга A-Box, иммутабельные релизы, `inverse`-связи, двухуровневые права инструментов ИИ.
- **Запрещено копировать:** ReactFlow `GraphJson` как SSOT, раздвоение `Classifier`/`Category`, Repository Pattern, реалтайм-коллаборацию (OCC/SSE/Yjs), ручной TipTap с лимитом `1 блок = 1 правило`, глобальную уникальность `name`, преждевременный enterprise (22-типовый ABAC, PgBouncer, Jaeger).

## 2. Ключевой акцент AI-конвейера: Deterministic State-Machine Core + MCP (`#8` + I2)

- Вместо хрупкой одиночной чат-сессии (которая развалится от Context Rot на 500-страничном СП) и вместо дорогого встроенного чат-харнесса строим **детерминированную серверную машину состояний `DigitizationJob → WorkUnit` (≤ 16 КБ на единицу с lease и чекпоинтами)** + верхнеуровневый MCP-сервер **`crates/normacore-mcp` (`rmcp 3.x`, async MCP Tasks)**.
- Подписочный внешний агент (Antigravity, Claude Code, Codex) и Nightly CI headless-раннер работают как взаимозаменяемые воркеры одной очереди (`claim_next_work_unit → submit_work_unit_draft`), не нарушая CI Golden Evals (I9).
- **4-уровневый каскад BIM-маппинга (без `bosk`):** `L0 IDS 1.0/bSDD` → `L1 normacore-geo топология/оболочка + Datalog роли` → `L2 Schema-Level LLM/MCP по 150–400 ElementSignature` (работает с 1-го проекта!) → `L3 Local ONNX (ort за feature local-onnx)` на ≥ 1 000 подтверждённых сигнатур.

## 3. Честная валидация онтологии вместо «фейкового OWL 2 EL» (`#3`)

По стандарту W3C OWL 2 EL запрещает `inverse`, кардинальности и единицы СИ. В `normacore-core` реализуется быстрый **Closed-World T-Box Structural & Disjointness Validator (< 200 мс на 100 000 классов)**: циклы (Tarjan SCC), `unsatisfiable classes` по `DisjointWith` (`RoaringBitmap` предков), `transitive reduction`, `domain`/`range`, `inverse`, кардинальности, размерности СИ, `MeasurementMethod` + экспорт OWL 2 (Turtle/JSON-LD) и SKOS.

## 4. Универсальная 3D-геометрия и мега-BIM без потери точности (`ADR-0002`, `geo-algebra-solibri.md`)

- **Федерация + Tier A/B/C + 0% `unsafe`:** пошардовый `ifc-lite-core`/`geometry` ingest (`f64`, `federation_origin: DVec3`, `process_element_with_voids_parts`, `IfcRelAggregates`, дренаж диагностик CSG/бюджета роутера), Tier A строго `Cylinder`/`Cuboid` (при `!has_voids && !source_modified`), Tier B поэлементный **100% safe бинарный `BlasStore` (`le_bytes`+`zstd`+`pread` адаптивный LRU без `rkyv`/`memmap2`)** + `TLAS` (`glamx::DPose3`) + двусторонний `|GWN|` полого `TriMesh`, Tier C по знаковому `signed_d` (локальная перетесселяция до 0,05 мм / опциональный `ExternalBrepFallback` в `.obj` `f64` с `--model-offset` / `Indeterminate(ToleranceBoundary)`).
- **Реальный BIM и СН/СП РБ/РФ:** **IDS 1.0 Pre-Check**, `ClashMatrix`, гибридный фильтр портов, `finish_allowance_mm`, 2D/2.5D CDT + `polyanya` для эвакуации через двери 800 мм + вычет дверных полотен + рассредоточенность выходов ($1.5\sqrt{P}$, $0.33D$) + 3D-лестницы в `MacroTopologyGraph`.

## 5. Сквозная очередь автономного рывка (сначала вертикальный срез `#3 → #4 → #5A → #6 → #7`, затем `#5B`)

| Порядок | Issue | Крейты | Фокус и измеримый DoD |
|---|---|---|---|
| **1 (P0)** | **#3 — Волна 1** | `normacore-core` | Плотные `u32`-ID, `ModelFederation`, `ExactRational` + `ScaledI64`, корни Upper Ontology (`ProjectContext`/`SiteContext`/`MeasurementMethod`), DAG + `RoaringBitmap` замыкания, **Closed-World T-Box Validator**, экспорт OWL 2/JSON-LD/SKOS, $C_{\text{hard}}/C_{\text{plausible}}$. **DoD:** 150+ тестов + валидация **100K классов < 200 мс**. |
| **2 (P0)** | **#4 — Волна 2** | `normacore-dsl`, `contracts/`, `golden-datasets/` | Rule DSL + парсер + Typed Core IR (`RuleSelector`, `RegulatoryScope`, `Scope Inheritance`, `DerivedProperties`, `AlternativeCompliance`, `SpatialLocality`, `AggregationScope`, 3-значный `EvalVal` → 6 вердиктов, `ExactRational` + `Round`), **SmartTables v3** (`CellValue` `Н.Н.`/`–`, `TableDomain`, `modifiers[]`, `SIMPLICIAL`/`BILINEAR`), трейт-оценщик, JSON Schema, **реальные пилотные нормы СН РБ и СП РФ**. **DoD:** 150+ тестов. |
| **3 (P0)** | **#5 — Волна 3A** | `normacore-geo`, `golden-datasets/` | **Фундамент мега-BIM + Ядра 1, 2, 3:** `ModelFederation`/`ModelShard` (`ifc-lite-core`/`geometry`), Tier A (`Cylinder`/`Cuboid`), поэлементный safe `BlasStore` + адаптивный LRU, `TLAS` (`glamx::DPose3`), `IfcRelAggregates`, `rstar` (нарезка >10 м), `ClashMatrix`, GWN (полый/дырявый `TriMesh`), **Ядра 1–3** (`ComponentDistance` 8 режимов + `SiteContext`, `Intersection & Transit`, `Containment & Envelope` + `Clear Headroom` + `i_overlay`). **DoD:** 200+ 3D/`proptest` тестов + бенчмарк **1M инстансов**. |
| **4 (P0)** | **#6 — Волна 4** | `normacore-engine` | **IDS 1.0 Pre-Check & Readiness Gate**, Sparse Typed CSC (`RoaringBitmap` + `ScaledI64` + Parquet), Bytecode VM (`ExactRational`), sound `RuleSelector` pushdown (`matches(P) \| !present(p)`), `DerivedProperties`, `Tile+Halo`, детерминированный `rayon`, `StreamingResultSink`, 3D Evidence, **BCF 2.1 (`.bcfzip`)**. **DoD:** сквозной прогон реальных норм СН/СП на синтетических и грязных IFC + бенчмарк **1M × 50M × 100K** (атрибуты < 2 сек). |
| **5 (P0)** | **#7 — Волна 5** | `normacore-formal` | `ascent` Datalog (реестр ТНПА `Active/Revoked`, `overrides`/`lex` **ДО** Z3), 2-этапный AE-SMT ($\exists x\forall y$) + MARCO с бюджетом, тёплый пул `z3`, проверка **монотонности и дыр SmartTables**, 5 статусов находок (`PROVEN_CONFLICT` vs `CONDITIONAL_SPATIAL_CONFLICT`), **2 контура DRT (`DRT-Full` + `DRT-Total`, 10K в release CI)**. **DoD:** бакетизация 100K правил < 2 сек, 0 расхождений DRT, ловля реальных конфликтов, опечатки Табл. 16 СП 1.13130 и отменённых ТНПА. |
| **6 (P0)** | **#10 — Волна 3B** | `normacore-geo` | **Ядра 4, 5, 6 (расширение геометрии):** `FreeSpace & Access` (Ø 1,5 м, 3D-верификация дверей, пандусы/ступени), эвакуация СН/СП (2D/2.5D CDT + `polyanya` + адаптер `rerecast 1.0` Z-up→Y-up + 3D-лестницы в `MacroTopologyGraph` + рассредоточенность $1.5\sqrt{P}$ + вычет дверного полотна + людские потоки), `ModelDiff` (`dirty_tiles`) + тест 40-этажной башни. **DoD:** 120+ 3D/`proptest` тестов. |
| **7 (P1, при запасе)** | **#8 — Волна 6** | `normacore-ai`, `normacore-mcp` | Верхнеуровневый `crates/normacore-mcp` (`rmcp 3.x`) + State-Machine `WorkUnit`, DOCX fail-closed MathType/OLE, адаптер PDF-layout CLI (`Docling+RapidOCR`/`PaddleOCR-VL`) + цифровой кросс-чек, Staging Gate с Hard-Conflict Guard, 4-уровневый BIM-маппинг (`ort` `local-onnx`). |
| **Отложено** | **#9 — Волна 7** | `api`, `worker`, `apps/web` | PostgreSQL 18 (0 A-Box строк) + Axum + 4-экранный React UI + серверный chunked LOD. **Не трогать в 48-часовом рывке.** |

## 6. Правила автономной скорости и самосовершенствования

- **AI-бюджет PR:** до **≤ 60 прод-файлов / ≤ 5 000 прод-строк** (тесты и бенчмарки без лимита), без дробления под «человеческий ревью».
- **Параллельная разработка:** запускай `self`-субагентов (`model: inherit`) в параллель по непересекающимся файлам; валидацию веди всеми назначенными `nc-*` субагентами (`model: inherit`).
- **Скорость гейтов:** `pnpm gate:verify` гоняет `cargo check --workspace` + scoped `clippy`/`test` и `cargo-deny`; `[profile.test.package."*"] opt-level = 2` и `clippy.toml` ускоряют и чистят тесты; docs-only пушатся напрямую в `main` (правки `scripts/` и `ci.yml` — только через PR).
- **Принцип зеркала (`mirror-skill-evolution`):** после каждой волны фиксируй подтверждённые шишки в Gotchas/коде, сжимай/удаляй лишнее (правки инвариантов — через ADR + свежего `nc-code-reviewer`).
