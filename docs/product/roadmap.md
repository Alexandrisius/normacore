# Мастер-план NormaCore (Roadmap)

> Оценки в днях и сроках не ведутся — только последовательность фаз, зависимости и чёткие критерии готовности (DoD). Нет feature-issue вне этого документа. Детальная разбивка на 7 автономных волн, каталог 12 геометрических предикатов и перенесённые решения из архива зафиксированы в [masterplan-autonomous.md](masterplan-autonomous.md).

## Фаза 0 — Фундамент и спецификация (текущая)
- [x] Чистый каркас репозитория, инварианты I1–I14, 5 профильных валидаторов, скрипты гейтов (`gate:verify`, `review:plan`, `guard-local-only`, `docs-budget`), Docker Compose, CI.
- [ ] Утверждение спецификаций `Rule DSL / Core IR` (`docs/specs/rule-dsl-v2.md`) и `Upper Ontology` (`docs/specs/upper-ontology.md`).
- [ ] Сбор первого синтетического Golden Dataset (3 пилотных кейса + трубы + 2 тестовых конфликта норм).

## Фаза 1 — Rust Engine + 3D-геометрия (живой прогон пилотных норм)
- [ ] `normacore-core` + `normacore-dsl`: AST, Typed Core IR, единицы СИ, SmartTables (диапазоны + 1D/2D интерполяция), тайпчекер.
- [ ] `normacore-geo`: пошардовый `ifc-lite` ingest (+ `IfcConvert` fallback) → 3-уровневый снапшот мега-BIM (Analytic + chunked BLAS `rkyv` 64-bit `pread` LRU + TLAS, `f64` + `federation_origin`); `parry3d-f64`, `rstar`, `i_overlay`, GWN, поэтажный `rerecast`, `MacroTopologyGraph` (ADR-0002).
- [ ] `normacore-engine`: Sparse Typed CSC (`RoaringBitmap` + `ScaledI64` + Parquet), `RuleSelector` pushdown, `ClashMatrix`, Bytecode VM, `rayon`, `Tile+Halo`, `StreamingResultSink`, 3D Evidence.
- **DoD Фазы 1:** 3 пилотные нормы (воздухообмен, радиатор ≥ 70% окна, арматура вне электрощитовой) + зазоры труб проходят на реальных IFC за < 3 сек с 3D Evidence и экспортом BCF.

## Фаза 2 — Движок противоречий (Z3/CVC5 + Datalog + DRT)
- [ ] `normacore-formal`: транслятор `Core IR → SMT-LIB2`, тёплый пул Z3/CVC5, ReMUS/MARCO (все MUS/MCS + генерация виртуальных контрпримеров), геометрический верификатор SmartTables, `ascent` Datalog графа ссылок.
- [ ] Differential Random Testing (`Rust VM == Z3`) в обязательном CI.
- **DoD Фазы 2:** на корпусе из 2–3 пересекающихся норм движок автоматически находит противоречия, дыры в таблицах, битые ссылки и выдаёт конкретный контрпример помещения.

## Фаза 3 — Автономный AI-конвейер оцифровки и Decision Models маппинга
- [ ] `normacore-ai`: парсинг DOCX XML и VLM PDF (`pdfium-render` + VLM кропы таблиц/сносок) → Clause Tree + Reference Graph.
- [ ] Staging T-Box + Deduplication Gate (Bi-Encoder + Cross-Encoder через `ort` ONNX Runtime) + Pitfall Gate.
- [ ] Многопроходная генерация Rule DSL + кросс-модельная верификация (Adversarial Tester + Z3) + Decision Models маппинга BIM (`CatBoost`/`bosk` + `ort`) по уникальным типоразмерам.
- **DoD Фазы 3:** ≥ 80% пунктов пилотной главы СН/СП оцифровываются автономно и проходят Golden Evals; маппинг нового IFC требует ≤ 20–30 кликов по уникальным типоразмерам.

## Фаза 4 — API, компактный Web UI и обкатка в компании
- [ ] `normacore-api` + `normacore-worker`: Axum + SQLx (PG18/pgvector) + `utoipa` OpenAPI + транзакционная очередь + ChangeSet → Review → Publish.
- [ ] `apps/web`: 4 экрана (Оцифровка и Review ~15% · Аудитор противоречий · Онтология/Staging · Проверка BIM + 3D `@ifc-lite/wasm` + BCF).
- [ ] Пакетная оцифровка 5–10 базовых СН/СП в локальной БД компании, вычистка противоречий, обкатка на реальных проектах.
