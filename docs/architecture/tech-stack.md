# Утверждённый технологический стек NormaCore

Добавление новой значимой зависимости или смена компонента стека требует ADR в `docs/architecture/adr/` и прохождения `cargo-deny` (лицензии, совместимые с Apache-2.0).

## 1. Единый Rust-бэкенд и вычислительное ядро (`crates/`)

| Слой | Крейты / Инструменты | Назначение |
|---|---|---|
| **Язык и сборка** | Rust (edition 2024), `cargo`, `clippy -D warnings`, `cargo-deny` | Максимальная производительность, строгие типы, безопасность памяти и потоков (`unsafe_code = "forbid"` в прикладных крейтах) |
| **HTTP API и OpenAPI** | `axum`, `tokio`, `tower-http`, `utoipa` | REST `/api/v1`, автогенерация `contracts/openapi.json` из Rust-кода |
| **БД и фоновые очереди** | **PostgreSQL 18 + `pgvector`**, `sqlx` (compile-time checked SQL) | Хранение онтологии, ChangeSets, норм, векторного индекса и транзакционных очередей (`FOR UPDATE SKIP LOCKED`, без лишнего Redis на старте) |
| **Хранилище артефактов и A-Box** | S3-совместимое (**SILO** — поддерживаемый форк MinIO) + локальный NVMe-кэш воркера | Сырые IFC/PDF и иммутабельные шардированные снапшоты A-Box (`Parquet` CSC + чанкованный `rkyv` `pointer_width_64` BLAS с safe `pread` + LRU; 0 строк A-Box в PostgreSQL) |
| **IFC-ingest** | **`ifc-lite`** (pure Rust, MPL-2.0, пошардовый потоковый ingest + `f64`-промоушн) + fallback **`IfcConvert`** (C++ CLI в изолированном процессе для NURBS) | Пошардовое извлечение федерации 5–10 ГБ с единым `federation_origin: DVec3`, аналитикой `f64` и дедупликацией BLAS |
| **3D-геометрия и эвакуация** | `glam` (`DVec3`), **`parry3d-f64`** (zero-copy TLAS/BLAS), **`rstar`** (нарезка длинных AABB), `geo` + `i_overlay` + `cavalier_contours`, свой `GWN (f64)`, поэтажный/потайловый **`rerecast` + `polyanya` + `petgraph`** (`MacroTopologyGraph`) | 6 Solibri-ядер, потайловые проходы с `Halo`, инвертированные R-tree джойны, containment, точные 3D пути эвакуации на 35–40 этажах |
| **Движок правил** | Собственная Bytecode VM + **`roaring` (`RoaringBitmap`)** + Sparse Typed CSC (`ScaledI64`) + `RuleSelector` pushdown + `rayon` + `StreamingResultSink` | Прогон **1M элементов × 50M параметров × 100K правил** (< 2 сек атрибуты, 4–8 ГБ RAM) и инкрементальный пересчёт по `ModelDiff` |
| **Формальная верификация и противоречия** | Граф интерференции (бакеты по 5–200 правил) + пул процессов **`z3` / `cvc5`** (SMT-LIB2) + **ReMUS/MARCO** + **`ascent`** (Datalog) | Масштабируемый поиск противоречий (MUS/MCS) на 100K правил с кэшем бакетов, виртуальные контрпримеры, проверка таблиц и графа ссылок |
| **AI-оцифровка и Decision Models** | `reqwest` + `schemars` (Strict JSON Schema к LLM/VLM), `zip`+`quick-xml` (DOCX), `pdfium-render` (PDF→PNG), **`ort` v2.0 (ONNX Runtime)** + `tokenizers` + **`bosk`** (LightGBM/CatBoost) | Вызов LLM/VLM без Python; сверхбыстрый локальный инференс эмбеддингов, кросс-энкодеров и GBDT-классификаторов маппинга |

## 2. Компактный Web UI (`apps/web/`)

- **Стек:** `pnpm`, React 19, Vite, TypeScript strict, Tailwind 4, shadcn/ui, TanStack Query, `@hey-api/openapi-ts` (автогенерация клиента из `contracts/openapi.json`), `@ifc-lite/wasm` (только серверный chunked LOD + instanced поток вокруг этажа/3D Evidence — без загрузки многогигабайтных IFC в 4 ГБ WASM heap).
- **Принцип:** 4 сфокусированных экрана (Конвейер оцифровки и Review ~15% · Аудитор противоречий норм · Онтология и Staging · Проверка BIM-проекта + 3D/BCF), без тяжёлого ручного конструктора графов.

## 3. Оффлайн-обучение моделей (вне боевого бэкенда)

Если на Фазе 3–4 потребуется GPU-дообучение нейросетей (`ModernBERT` / `SetFit` LoRA) на локальном датасете маппингов, оно запускается как изолированная разовая оффлайн-утилита, выгружающая стандартный `.onnx` артефакт в `local-data/models/` для инференса в Rust (`ort`).
