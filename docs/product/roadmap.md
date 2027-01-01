# Мастер-план NormaCore (Roadmap)

> Оценки в днях и сроках не ведутся — только последовательность фаз, зависимости и чёткие критерии готовности (DoD). Детальная очередь автономного рывка и реальный масштаб мега-BIM зафиксированы в [masterplan-autonomous.md](masterplan-autonomous.md) и [ADR-0002](../architecture/adr/0002-mega-bim-federation-and-out-of-core.md).

## Фаза 0 — Фундамент и спецификация (завершена)
- [x] Чистый каркас репозитория (`Cargo.toml` MSRV `1.92`, `clippy.toml`, `deny.toml`), инварианты I1–I14, 7 ролей субагентов `nc-*` (`model: inherit`), 5 проектных навыков (`.agents/skills/`), скрипты гейтов (`gate:verify`, `review:plan`, `guard-local-only`, `docs-budget` с тестами), Docker Compose, параллельный CI.
- [x] Утверждены спецификации `Upper Ontology`, `Rule DSL / SmartTables v3`, `Geo Algebra Solibri` и `ADR-0002` (мега-BIM 1–3M элементов без потери точности).
- [ ] Наполнение `golden-datasets/` реальными кейсами СН РБ / СП РФ и грязными синтетическими IFC (стартует на `#4`/`#5`).

## Фаза 1 — Вечное Rust-ядро и 3D-геометрия (`#3` → `#4` → `#5` → `#6` → `#10`)
- [ ] `normacore-core` (`#3`): плотные `u32`-ID, `ModelFederation`, `ExactRational`/`ScaledI64`, корни Upper Ontology (`ProjectContext`/`SiteContext`/`MeasurementMethod`), Closed-World T-Box Validator (< 200 мс на 100K классов), экспорт OWL 2 / JSON-LD / SKOS.
- [ ] `normacore-dsl` (`#4`): Typed Core IR (`RuleSelector`, `RegulatoryScope`, `DerivedProperties`, `AlternativeCompliance`), SmartTables v3 (`CellValue` `Н.Н.`/`–`, `TableDomain`, `modifiers[]`, 1D/2D интерполяция), `ExactRational` + `Round`, трейт-оценщик.
- [ ] `normacore-geo` (`#5` Волна 3A + `#10` Волна 3B): пошардовый `ifc-lite-core`/`geometry` ingest (`f64`, `federation_origin`, `IfcRelAggregates`), Tier A (`Cylinder`/`Cuboid`) + safe `BlasStore` LRU + `TLAS` (`glamx::DPose3`), `parry3d-f64`, `rstar`, GWN полого `TriMesh`, `ClashMatrix`, 6 Solibri-ядер, эвакуация СН/СП (2.5D CDT + `polyanya` + адаптер `rerecast 1.0` + 3D-лестницы в `MacroTopologyGraph`), `ModelDiff`.
- [ ] `normacore-engine` (`#6`): **IDS 1.0 Pre-Check**, Sparse Typed CSC (`RoaringBitmap` + `ScaledI64` + Parquet), Bytecode VM (`ExactRational`), sound `RuleSelector` pushdown, `rayon`, `StreamingResultSink`, 3D Evidence, BCF 2.1.
- **DoD Фазы 1:** сквозной прогон реальных пилотных норм СН РБ и СП РФ на синтетических и грязных IFC с 3D Evidence/BCF + бенчмарк **1M элементов × 50M параметров × 100K правил** (атрибуты < 2 сек).

## Фаза 2 — Формальный аудитор норм (`#7`: `ascent` + Z3 + MARCO + DRT)
- [ ] `normacore-formal`: `ascent` Datalog (реестр статусов ТНПА, ссылки, `overrides`/`lex` **ДО** Z3), 2-этапный AE-SMT ($\exists x\forall y$) + MARCO с бюджетом, тёплый пул `z3`, проверка **монотонности и дыр SmartTables**, 5 статусов находок (`PROVEN_CONFLICT` vs `CONDITIONAL_SPATIAL_CONFLICT`).
- [ ] 2 контура DRT (`DRT-Full` и `DRT-Total`, `Rust VM == Z3`, 10K в release CI).
- **DoD Фазы 2:** бакетизация 100K правил < 2 сек, 0 расхождений DRT, автоматическая ловля противоречий, реальной опечатки Табл. 16 СП 1.13130 и отменённых ссылок ТНПА.

## Фаза 3 — Детерминированный AI-конвейер, `normacore-mcp` и BIM-маппинг (`#8`)
- [ ] Верхнеуровневый `crates/normacore-mcp` (`rmcp 3.x`, async Tasks) + серверная машина состояний `DigitizationJob → WorkUnit` (≤ 16 КБ).
- [ ] DOCX XML (fail-closed MathType/OLE) + адаптер Apache-2.0/MIT PDF-layout CLI (`Docling+RapidOCR` / `PaddleOCR-VL`) + векторный кросс-чек чисел.
- [ ] Staging Gate с **Hard-Conflict Guard** (против антонимов и разных `MeasurementMethod`) + 4-уровневый каскад BIM-маппинга (`IDS 1.0/bSDD` → `normacore-geo` топология → Schema-Level LLM → `ort` ONNX).
- **DoD Фазы 3:** 100% классификация пунктов (`ClauseVerifiability`), ≥ 90% корректной формализации класса `EXECUTABLE_NATIVE` на Golden Evals (PR VCR + Nightly live).

## Фаза 4 — API, компактный Web UI и обкатка в компании (`#9`, `waiting-trigger`)
- [ ] `normacore-api` + `normacore-worker`: Axum + SQLx (PG18/pgvector, **0 строк A-Box**) + `utoipa` OpenAPI + ChangeSet → Review → Publish.
- [ ] `apps/web`: 4 экрана + серверный chunked LOD в `@ifc-lite/wasm` + BCF.
