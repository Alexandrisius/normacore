# NormaCore

Open-source платформа (Apache-2.0) для автоматизированной оцифровки нормативной документации (СН/СП/ГОСТ), формального поиска противоречий внутри нормативных баз и высокопроизводительной проверки мега-BIM проектов с 3D-геометрией (IFC).

> **Принцип разделения:** сам движок `normacore` открыт под Apache-2.0; коммерческие наборы оцифрованных норм, корпоративные онтологии, приватные BIM-модели и обученные веса моделей хранятся исключительно в локальной БД и `local-data/` (защищено `.gitignore` + `scripts/guard-local-only.mjs`).

## Ключевые подсистемы

1. **Единое Rust-ядро (`crates/`, edition 2024, MSRV `1.92`, `unsafe_code = "forbid"`):**
   - `normacore-core` — плотные `u32`-ID, `ModelFederation`, `ExactRational` + `ScaledI64` единицы СИ, корни Upper Ontology (`ProjectContext`/`SiteContext`/`MeasurementMethod`), Closed-World T-Box Validator (< 200 мс на 100K классов) и экспорт OWL 2 / JSON-LD / SKOS.
   - `normacore-dsl` — Typed **Core IR** (`RuleSelector`, `RegulatoryScope`, `DerivedProperties`, `AlternativeCompliance`) и **SmartTables v3** (`CellValue`, `TableDomain`, `modifiers[]`, 1D/2D интерполяция).
   - `normacore-geo` — пошардовый IFC-ingest (`ifc-lite-core`/`geometry`, `f64`, `federation_origin`, `IfcRelAggregates`), Tier A (`Cylinder`/`Cuboid`) + 100% safe `BlasStore` (`le_bytes`+`zstd`+`pread` адаптивный LRU) + `TLAS` (`glamx::DPose3`), `parry3d-f64`, `rstar`, GWN, `ClashMatrix`, 2.5D CDT + `polyanya` + адаптер `rerecast 1.0`, `MacroTopologyGraph`.
   - `normacore-engine` — **IDS 1.0 Pre-Check**, Sparse Typed CSC (`RoaringBitmap` + `ScaledI64` + Parquet), Bytecode VM (`ExactRational`), sound `RuleSelector` pushdown, `rayon`, `StreamingResultSink`, 3D Evidence и BCF 2.1.
   - `normacore-formal` — `ascent` Datalog (реестр ТНПА, ссылки, `overrides`/`lex` ДО Z3), 2-этапный AE-SMT ($\exists x\forall y$) + MARCO, тёплый пул `z3`, проверка монотонности таблиц и 2 контура DRT (`Rust VM == Z3`).
   - `normacore-ai` — детерминированная машина состояний `DigitizationJob → WorkUnit`, DOCX/PDF парсинг с fail-closed контролем цифр, Staging Gate с Hard-Conflict Guard, 4-уровневый каскад BIM-маппинга (`IDS/bSDD` → topo → Schema-LLM → `ort` ONNX).
   - `normacore-mcp` *(Волна 6)*, `normacore-api`, `normacore-worker` — MCP-сервер (`rmcp 3.x`), REST API (`Axum`/`SQLx`/`utoipa`, 0 строк A-Box в PG18) и изолированный compute-воркер.
2. **Компактный Web UI (`apps/web/`, отложен до `#9`)** — React 19 + Vite + TypeScript + Tailwind + OpenAPI-клиент + серверный chunked LOD в `@ifc-lite/wasm`.

## Быстрый старт (локально)

```powershell
Copy-Item .env.example .env
docker compose up -d
cargo test --workspace
pnpm docs:budget
```

Документация и правила разработки для ИИ-агентов: [AGENTS.md](AGENTS.md).
