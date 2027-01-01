# Утверждённый технологический стек NormaCore

Добавление новой значимой зависимости или смена компонента стека требует ADR в `docs/architecture/adr/` и прохождения `cargo-deny` (лицензии, совместимые с Apache-2.0).

## 1. Единый Rust-бэкенд и вычислительное ядро (`crates/`)

| Слой | Крейты / Инструменты | Назначение |
|---|---|---|
| **Язык и сборка** | Rust (edition 2024), `cargo`, `clippy -D warnings`, `cargo-deny` | Максимальная производительность, строгие типы, безопасность памяти и потоков (`unsafe_code = "forbid"` в прикладных крейтах) |
| **HTTP API и OpenAPI** | `axum`, `tokio`, `tower-http`, `utoipa` | REST `/api/v1`, автогенерация `contracts/openapi.json` из Rust-кода |
| **БД и фоновые очереди** | **PostgreSQL 18 + `pgvector`**, `sqlx` (compile-time checked SQL) | Хранение онтологии, ChangeSets, норм, векторного индекса и транзакционных очередей (`FOR UPDATE SKIP LOCKED`, без лишнего Redis на старте) |
| **Хранилище артефактов** | S3-совместимое (**SILO** — поддерживаемый форк MinIO) | Сырые IFC/PDF и канонические бинарные снапшоты (`Arrow/Parquet` + `rkyv`) |
| **IFC-ingest** | **`ifc-lite`** (pure Rust, MPL-2.0, exact CSG) + fallback **`IfcConvert`** (C++ CLI в изолированном процессе для NURBS) | Быстрое извлечение атрибутов и 3D-мешей в канонический снапшот (`Arrow` + `rkyv`, `f64` + `model_origin`) |
| **3D-геометрия и эвакуация** | `glam` (`DVec3`), **`parry3d-f64`**, **`rstar`**, `geo` + `i_overlay` + `cavalier_contours`, свой `GWN (f64)`, **`rerecast` + `polyanya` + `petgraph`** | Расстояния (`Capsule`/OBB/`TriMesh`), инвертированные R-tree джойны, containment, проекции, точные 3D пути эвакуации |
| **Движок правил** | Собственная Bytecode VM + Witness Inverted Index + SoA + `rayon` | Прогон 200K элементов × 100K правил за 0,5–4 сек |
| **Формальная верификация и противоречия** | Пул процессов **`z3` / `cvc5`** (SMT-LIB2) + **ReMUS/MARCO** + **`ascent`** (Datalog) | Поиск противоречий (MUS/MCS), генерация виртуальных контрпримеров, проверка таблиц и графа ссылок |
| **AI-оцифровка и Decision Models** | `reqwest` + `schemars` (Strict JSON Schema к LLM/VLM), `zip`+`quick-xml` (DOCX), `pdfium-render` (PDF→PNG), **`ort` v2.0 (ONNX Runtime)** + `tokenizers` + **`bosk`** (LightGBM/CatBoost) | Вызов LLM/VLM без Python; сверхбыстрый локальный инференс эмбеддингов, кросс-энкодеров и GBDT-классификаторов маппинга |

## 2. Компактный Web UI (`apps/web/`)

- **Стек:** `pnpm`, React 19, Vite, TypeScript strict, Tailwind 4, shadcn/ui, TanStack Query, `@hey-api/openapi-ts` (автогенерация клиента из `contracts/openapi.json`), `@ifc-lite/wasm` (3D-подсветка нарушений в браузере).
- **Принцип:** 4 сфокусированных экрана (Конвейер оцифровки и Review ~15% · Аудитор противоречий норм · Онтология и Staging · Проверка BIM-проекта + 3D/BCF), без тяжёлого ручного конструктора графов.

## 3. Оффлайн-обучение моделей (вне боевого бэкенда)

Если на Фазе 3–4 потребуется GPU-дообучение нейросетей (`ModernBERT` / `SetFit` LoRA) на локальном датасете маппингов, оно запускается как изолированная разовая оффлайн-утилита, выгружающая стандартный `.onnx` артефакт в `local-data/models/` для инференса в Rust (`ort`).
