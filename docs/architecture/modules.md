# Карта крейтов и граф зависимостей (DAG, инвариант I3)

Каждый крейт в `crates/` имеет ровно одну зону ответственности. Зависимости строго однонаправленные (сверху вниз):

```text
normacore-api     normacore-worker     normacore-mcp (Волна 6)
      \                  |                  /
       +-----------------+-----------------+
                         |
   +-----------+---------+---------+-----------+
   |           |                   |           |
normacore-ai  normacore-formal  normacore-engine
   |           |                   |     /     |
   |           +---------+---------+    /      |
   |                     |             /       |
   |              normacore-dsl       /   normacore-geo
   |                     |           /         |
   +---------------------+----------+----------+
                         |
                  normacore-core
```

## Зоны ответственности крейтов

| Крейт | Отвечает за | Зависит от |
|---|---|---|
| `normacore-core` | Плотные `u32`-ID, `ModelFederation`/`ModelShard`, `ExactRational` + `ScaledI64` единицы СИ, корни Upper Ontology (`ProjectContext`, `SiteContext`, `MeasurementMethod`), полииерархия DAG + `RoaringBitmap` замыкания, **Closed-World T-Box Validator (< 200 мс)**, экспорт OWL 2 / JSON-LD / SKOS, аксиомы $C_{\text{hard}}/C_{\text{plausible}}$ | *(минимальный корень: без `ascent` и DL-ризонеров)* |
| `normacore-dsl` | AST, **Typed Core IR** (`RuleSelector`, `RegulatoryScope`, `Scope Inheritance`, `DerivedProperties`, `AlternativeCompliance`, `SpatialLocality`, `AggregationScope`), **SmartTables v3** (`CellValue`, `TableDomain`, `modifiers[]`, 1D/2D интерполяция), тайпчекер, профили разрешимости, трейт-оценщик (для проверки контрпримеров без `normacore-geo`) | `normacore-core` |
| `normacore-geo` | Пошардовый `ifc-lite-core`/`geometry` ingest (`f64`, `federation_origin`, `IfcRelAggregates`), 3-уровневый снапшот (Tier A `Cylinder`/`Cuboid`, Tier B safe `le_bytes+zstd` `BlasStore` + адаптивный LRU, `TLAS` `glamx::DPose3`), `rstar` (нарезка >10 м), `parry3d-f64` + GWN, `ClashMatrix`, 2D/2.5D CDT + `polyanya` + адаптер `rerecast 1.0`, `MacroTopologyGraph`, `ModelDiff` | `normacore-core` |
| `normacore-engine` | **IDS 1.0 Pre-Check & Data Readiness Gate**, Sparse Typed CSC (`RoaringBitmap` + `ScaledI64` + Parquet), Bytecode VM (`ExactRational`), sound `RuleSelector` pushdown, стратифицированный `DerivedProperties`, `Tile+Halo` планировщик, детерминированный `rayon`, `StreamingResultSink`, 3D Evidence, BCF 2.1 | `normacore-core`, `normacore-dsl`, `normacore-geo` |
| `normacore-formal` | `ascent` Datalog (реестр ТНПА, ссылки, `overrides`/`lex` **ДО** Z3), 2-этапный AE-SMT ($\exists x\forall y$) + MARCO с бюджетом, тёплый пул `z3`, проверка **монотонности/дыр SmartTables**, 2 контура DRT (`Rust VM == Z3`), 5 статусов находок | `normacore-core`, `normacore-dsl`, `normacore-engine` *(только `dev-dependencies` для DRT)* |
| `normacore-ai` | Детерминированная машина состояний `DigitizationJob → WorkUnit`, DOCX XML (fail-closed MathType/OLE), адаптер PDF layout CLI (`Docling+RapidOCR` / `PaddleOCR-VL`) + цифровой кросс-чек, Staging Gate с **Hard-Conflict Guard**, 4-уровневый каскад BIM-маппинга (`IDS/bSDD` → topo → Schema-LLM → `ort` ONNX) | `normacore-core`, `normacore-dsl`, `normacore-formal` |
| `normacore-mcp` *(Волна 6)* | Верхнеуровневый MCP-сервер + CLI на **`rmcp 3.x`** (stdio + Streamable HTTP + async MCP Tasks): `claim_next_work_unit`, `submit_work_unit_draft`, асинхронные запуски IFC-ingest, проверок и Z3-аудита | все библиотечные крейты |
| `normacore-api` | HTTP REST API (`Axum`), `SQLx` репозитории PG18/pgvector (без A-Box строк), `utoipa` OpenAPI, постановка фоновых задач | `normacore-core`, `normacore-dsl` |
| `normacore-worker` | Долгоживущий изолированный исполнитель тяжёлых задач (пошардовый ingest, прогон мега-BIM, Z3-аудит, пакетная оцифровка и Nightly Golden Evals) | все библиотечные крейты |
