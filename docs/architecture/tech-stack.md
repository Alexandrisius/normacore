# Утверждённый технологический стек NormaCore

Добавление новой значимой зависимости или смена компонента стека требует ADR в `docs/architecture/adr/` и прохождения `cargo-deny` (лицензии, совместимые с Apache-2.0).

## 1. Единый Rust-бэкенд и вычислительное ядро (`crates/`)

| Слой | Крейты / Инструменты | Назначение |
|---|---|---|
| **Язык и сборка** | Rust (edition 2024, **MSRV `1.92`**), `cargo`, `clippy -D warnings` (`clippy.toml` разрешает `unwrap`/`expect` в тестах), `cargo-deny` | Максимальная производительность, строгие типы, `unsafe_code = "forbid"` во всех крейтах |
| **HTTP API, MCP и OpenAPI** | `axum`, `tokio`, `tower-http`, `utoipa`, **`rmcp` 3.x** (Apache-2.0, в верхнеуровневом `normacore-mcp`) | REST `/api/v1`, автогенерация `contracts/openapi.json`, MCP-сервер (stdio + Streamable HTTP + async Tasks) |
| **БД и очереди** | **PostgreSQL 18 + `pgvector`**, `sqlx` (compile-time SQL) | T-Box, ChangeSets, нормы, метаданные федераций/шардов, очереди (`FOR UPDATE SKIP LOCKED`), активные нарушения/BCF (**0 строк A-Box**) |
| **Хранилище A-Box и артефактов** | S3-совместимое (**SILO**) + локальный NVMe-кэш воркера | Сырые IFC/PDF, **Parquet CSC** (`ScaledI64` + `RoaringBitmap`) и **100% safe бинарный `BlasStore`** (`le_bytes` + `zstd` + поэлементный `pread` адаптивный LRU, без `rkyv`/`memmap2`) |
| **IFC-ingest** | **`ifc-lite-core` + `ifc-lite-geometry` + `ifc-lite-processing`** (`41.0`, MPL-2.0; `glamx 0.3` с feature `nalgebra`) + опциональный изолированный sidecar/CLI **`IfcConvert`** (`LGPL-3.0` + `OCCT LGPL-2.1`, перетесселяция NURBS в `.obj` `f64` с `--model-offset`) | Пошардовое извлечение федерации 5–10 ГБ (`federation_origin: DVec3`), точная `f64`-аналитика (`Cylinder`/`Cuboid`), `process_element_with_voids_parts`, `IfcRelAggregates`, дренаж диагностик CSG/бюджета |
| **3D-геометрия и эвакуация** | `glam 0.33` (`DVec3`), `glamx 0.3` (`DPose3`), **`parry3d-f64 0.31`**, **`rstar 0.13`**, `geo` + `i_overlay`, свой `GWN (f64)`, 2D/2.5D CDT + **`polyanya 0.18`** (`default-features = false`) + тонкий адаптер **`rerecast 1.0`** (Z-up→Y-up) + **`petgraph`** | 6 Solibri-ядер, `ClashMatrix`, GWN-защита полого `TriMesh`, эвакуация по СН/СП (двери 800 мм, рассредоточенность выходов, 3D-лестницы, людские потоки) |
| **Движок правил и DSL** | `winnow 1.0` (парсер `Rule DSL`), Bytecode VM (`ExactRational` `i128/i128` + `BigRational`), **`roaring` (`RoaringBitmap`)**, Sparse Typed CSC (`ScaledI64`), sound `RuleSelector` pushdown, `rayon`, `StreamingResultSink` | Текстовый `Rule DSL` + CNL + `SmartTables v3`, **IDS 1.0 Pre-Check** и прогон **1M элементов × 50M параметров × 100K правил** (< 2 сек атрибуты, 4–8 ГБ RAM, адаптивно до 32 ГБ кэша) |
| **Формальная верификация** | **`ascent`** (Datalog: ТНПА, ссылки, `overrides`/`lex` **ДО** Z3) + тёплый пул CLI **`z3`** (опционально `cvc5`) + 2-этапный AE-SMT / **MARCO** + проверка монотонности таблиц | Поиск противоречий (5 честных статусов находок), дыр/немонотонности таблиц, отменённых ссылок ТНПА, 2 контура DRT (`Rust VM == Z3`) |
| **AI-оцифровка и маппинг** | `reqwest` + `schemars`, `zip`+`quick-xml` (DOCX + fail-closed MathType/OLE), `pdfium-render` (векторный кросс-чек чисел), изолированный Apache-2.0/MIT PDF-layout sidecar/CLI (**`Docling` + `RapidOCR cyrillic`** или **`PaddleOCR-VL`**), **`ort` (`local-onnx` feature, `load-dynamic`)** + `tokenizers` | Детерминированная машина состояний `WorkUnit`, Staging Gate с Hard-Conflict Guard, 4-уровневый BIM-маппинг (без `bosk`/`catboost-rust`; LightGBM/MLP → ONNX в едином `ort`) |

## 2. Компактный Web UI (`apps/web/`, отложен до `#9`)

- **Стек:** `pnpm`, React 19, Vite, TypeScript strict, Tailwind 4, shadcn/ui, TanStack Query, `@hey-api/openapi-ts`, `@ifc-lite/wasm` (только серверный chunked LOD + instanced поток вокруг этажа/3D Evidence — без загрузки гигабайтных IFC в 4 ГБ WASM heap).

## 3. Оффлайн-обучение моделей (вне боевого бэкенда)

Обучение табличных/нейросетевых классификаторов маппинга (LightGBM / MLP поверх эмбеддингов на ≥ 1 000 размеченных типоразмеров) запускается оффлайн и выгружает стандартный `.onnx` (`zipmap=False`) в `local-data/models/` для инференса в Rust через единый `ort`.
