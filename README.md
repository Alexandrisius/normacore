# NormaCore

Open-source платформа (Apache-2.0) для автоматизированной оцифровки нормативной документации, формального поиска противоречий внутри нормативных баз и высокопроизводительной проверки проектов (включая 3D-геометрию BIM/IFC).

> **Принцип разделения:** сам движок `normacore` открыт под Apache-2.0; коммерческие наборы оцифрованных норм, корпоративные онтологии, приватные BIM-модели и обученные веса моделей маппинга хранятся исключительно в локальной БД и `local-data/` (защищено `.gitignore` + `scripts/guard-local-only.mjs`).

## Ключевые подсистемы

1. **Единое Rust-ядро (`crates/`)** — максимальная производительность, строгая статическая типизация и отсутствие рассинхрона слоёв:
   - `normacore-core` — базовые типы, единицы измерения (SI), ошибки, корни Upper Ontology.
   - `normacore-dsl` — типизированный **Rule Core IR** и **SmartTables** (с диапазонами и 1D/2D интерполяцией).
   - `normacore-geo` — быстрый IFC-ingest (`ifc-lite` + fallback `IfcConvert`) в канонический снапшот (`Arrow/rkyv`, `f64`), 3D-геометрия (`parry3d-f64`, `rstar`, `i_overlay`, GWN) и пути эвакуации (`rerecast` + `polyanya`).
   - `normacore-engine` — компилируемая Rule VM (Witness Inverted Index + SoA + `rayon`).
   - `normacore-formal` — формальный аудит противоречий, дублей и пробелов таблиц (пул **Z3/CVC5** + ReMUS/MARCO + `ascent` Datalog + генерация контрпримеров).
   - `normacore-ai` — автономный конвейер оцифровки норм (DOCX XML + VLM PDF), Staging T-Box с Deduplication Gate и не-генеративные Decision Models (`ort` ONNX Runtime + GBDT).
   - `normacore-api` + `normacore-worker` — REST API (`Axum` + `SQLx` PostgreSQL 18/pgvector + `utoipa` OpenAPI) и изолированный compute-воркер.
2. **Компактный Web UI (`apps/web/`)** — React 19 + Vite + TypeScript + Tailwind + автогенерируемый OpenAPI-клиент + 3D-вьювер (`@ifc-lite/wasm`).

## Быстрый старт (локально)

```powershell
Copy-Item .env.example .env
docker compose up -d
cargo test --workspace
node scripts/docs-budget.mjs
```

Документация и правила разработки для ИИ-агентов: [AGENTS.md](AGENTS.md).
