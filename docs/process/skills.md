# Навыки (Skills) и механизм «Зеркало» NormaCore

Навыки хранятся в одном каноническом месте — `.agents/skills/<name>/SKILL.md` — и проектируются строго под **сильные frontier-модели (`model: inherit`)**: минимум «рельсовой» бюрократии, максимум контр-интуитивных ограничений, decision-таблиц и живых `## Gotchas`.

## 1. Иерархия памяти (4 этажа, ноль дублирования)

| Этаж | Где живёт | Что хранит | Цена в контексте |
|---|---|---|---|
| **Этаж 0 (высший)** | `clippy`, `deny.toml`, `scripts/*.mjs`, `proptest`, типы Rust | Всё машино-проверяемое (запрет `f32`/`unsafe`, DAG, бюджеты, ссылки) | **0 токенов**, 100% соблюдение |
| **Этаж 1** | `AGENTS.md` (≤ 18 КБ) | Инварианты I1–I14, команды, **индекс навыков и доков** | Всегда в контексте |
| **Этаж 2** | `.agents/skills/<name>/SKILL.md` (цель 5–8 КБ, макс. 15 КБ) | Сложные процедуры, инженерные ограничения, `## Gotchas` | ~90 токенов метаданных до триггера |
| **Этаж 3** | `docs/gotchas/<area>.md` (≤ 25 КБ) | Атомарные ловушки ОС/инструментов (1–3 строки + якорь) | Только в своей области |

**Закон затвердевания (Code-First Promotion):** если правило из навыка/gotcha сработало ≥ 2 раз и проверяемо машиной (`clippy`/тип/`proptest`/скрипт) — оно **переносится на Этаж 0 и удаляется из прозы**.

## 2. Жёсткие стражи (проверяются `pnpm docs:budget` в pre-commit и CI)

- Не более **8** проектных навыков в `.agents/skills/`.
- `SKILL.md` **≤ 15 КБ** (ориентир 5–8 КБ), YAML `description` **≤ 400 символов**.
- Глубина `references/` строго **1 уровень** (без цепочек ссылок между файлами `references/`).
- Все упомянутые в backticks пути (`crates/...`, `docs/...`, `scripts/...`) обязаны существовать в репозитории.

## 3. Актуальный реестр навыков NormaCore

| Навык | Статус | Назначение |
|---|---|---|
| `normacore-architect` | Активен | Компактный техплан сложных кросс-крейтовых задач + вызов критиков `nc-plan-critic-across`/`along` |
| `mirror-skill-evolution` | Активен | Рекурсивное самосовершенствование навыков, `gotchas`, CI и инвариантов без раздувания контекста |
| `rust-hpc-bigdata` | Активен | Мега-BIM (1–3M эл., 50M парам.): Sparse CSC, sound `RoaringBitmap` pushdown, 100% safe `BlasStore` (`le_bytes`+`zstd`+`pread` LRU), `rayon` |
| `geo-3d-robustness` | Активен | `f64` + `federation_origin`, `Cylinder`/`Cuboid`, `glamx::DPose3`, GWN полого `TriMesh`, `IfcRelAggregates`, 2.5D CDT + `polyanya` + адаптер `rerecast 1.0`, SO(3) `proptest` |
| `formal-smt-dsl` | Активен | `ExactRational` (`Rust VM == Z3 Real`), 6 вердиктов, `SmartTables v3`, `ascent` ДО Z3, 2-этапный AE-SMT + MARCO, монотонность таблиц, ТНПА, 2 контура DRT |
| `ai-ontology-evals` | Создаётся на `#8` | `normacore-mcp` (`rmcp 3.x`) + State-Machine `WorkUnit`, Staging Hard-Conflict Guard, 4-уровневый маппинг + `ort` (`local-onnx`), Golden Evals |
| `normacore-web-3d` | Создаётся на `#9` | Тонкий React 19 + `@hey-api/openapi-ts` + серверный chunked LOD в `@ifc-lite/wasm` |
