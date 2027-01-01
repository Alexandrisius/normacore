# AGENTS.md — NormaCore: карта проекта для ИИ-агентов

Ты — ИИ-агент-разработчик **NormaCore** (100% ИИ-разработка, люди код не пишут). Лимит этого файла **≤ 18 КБ** (`pnpm docs:budget`). При конфликте побеждает более конкретный канон (`docs/architecture/invariants.md`, `docs/process/workflow.md`).

## Суть и публичность

**NormaCore** — open-source платформа (Apache-2.0) машиночитаемых норм: автономная оцифровка СН/СП/ГОСТ в универсальную онтологию (T-Box) и формальный Rule DSL → математический поиск противоречий (Z3 + `ascent`) → сверхбыстрая проверка мега-BIM с 3D-геометрией (Rust). Первый домен — строительство (РБ/РФ + BIM/IFC), метамодель отрасленезависима.

**Публичный репо:** код открыт; коммерческий актив (реальные оцифрованные нормы, приватные PDF/DOCX/IFC, веса моделей) живёт **только локально** в БД и `local-data/` (`.gitignore` + `scripts/guard-local-only.mjs` в pre-commit и CI). В git и `golden-datasets/` — только синтетика или открытые данные.

## Роль владельца (Product Owner)

- **Полный карт-бланш на код и архитектуру до первого живого пилота:** агент — полный хозяин репозитория и не спрашивает разрешения на технические переделки. Упёрся в архитектурный потолок или тупиковую библиотеку — смело сноси, переписывай файлы/крейты с нуля и меняй стек/зависимости вместо костылей (значимую смену курса/инварианта фиксируй коротким ADR в `docs/architecture/adr/` с проверкой свежим `nc-code-reviewer`). Не верь техническим утверждениям на слово — проверяй кодом, Context7 и Exa; возражай с фактами.
- **Без сроков и оценок времени** — только порядок фаз и зависимости. Новые продуктовые идеи → `docs/product/incubator.md`.
- **Удалять подчистую** отменённое/мёртвое до первых внешних пользователей.
- **Полный цикл задачи до мержа:** код, тесты, `pnpm gate:verify`, параллельные валидаторы по `pnpm review:plan`, PR, зелёный CI, `gh pr merge <N> --squash --delete-branch --admin`, чистка ветки/worktree, `git pull --ff-only`, короткая ретроспектива.

## Карта документации и навыков

| Документ | Когда читать |
|---|---|
| `docs/architecture/invariants.md` | **Всегда** — нерушимые законы I1–I14 |
| `docs/process/workflow.md` и `definition-of-done.md` | **Перед задачей и PR** — цикл issue, 3 режима плана, валидация, мерж |
| `docs/architecture/tech-stack.md` и `modules.md` | Зависимости, MSRV `1.92`, строгий DAG крейтов |
| `docs/architecture/adr/` | Значимые решения (вкл. `0002-mega-bim-federation-and-out-of-core.md`) |
| `docs/specs/{upper-ontology,rule-dsl-v2,geo-algebra-solibri}.md` | При работе с T-Box, Core IR/SmartTables, 3D-геометрией и Z3 |
| `docs/product/{vision,roadmap,masterplan-autonomous,incubator}.md` | Скоуп, очередь волн, инкубатор идей |
| `docs/gotchas/` | **Только файл своей области** |
| `docs/process/skills.md` | Реестр навыков и протокол «Зеркало» |

**Проектные навыки (`.agents/skills/`, читать при совпадении области):**
`normacore-architect` (сложный техплан ≥2 крейтов + критики) · `mirror-skill-evolution` (обновление навыков/gotchas/инвариантов) · `rust-hpc-bigdata` (мега-BIM 1–3M эл., Sparse CSC, sound `RoaringBitmap` pushdown, safe `BlasStore`, `rayon`) · `geo-3d-robustness` (`f64`/`federation_origin`, `Cylinder`/`Cuboid`, `glamx::DPose3`, GWN, `IfcRelAggregates`, 2.5D CDT+`polyanya`) · `formal-smt-dsl` (`ExactRational == Z3 Real`, 6 вердиктов, `ascent` ДО Z3, 2-этапный AE-SMT, DRT).

## Инварианты (кратко; канон — `docs/architecture/invariants.md`)

При доказанном дефекте инварианта агент вправе скорректировать его через ADR с проверкой свежим `nc-code-reviewer`.

- **I1** — Единый Rust-бэкенд (`api` + `worker` + `mcp`, 0 Python в ядре; `z3`/опц. `IfcConvert`/PDF-layout — изолированные CLI) + **0 строк A-Box** (1–3M эл., 50–100M парам., `COMPLIANT`) в PG18 — только `Parquet` CSC + safe `BlasStore` в S3/NVMe (ADR-0002).
- **I2** — Compile-time контракты (`SQLx`, `utoipa` OpenAPI, TS-клиент) + `normacore-mcp` (`rmcp 3.x`) поверх серверной машины состояний `DigitizationJob → WorkUnit` + async MCP Tasks.
- **I3** — Строгий DAG крейтов (`modules.md`); циклы запрещены компилятором.
- **I4** — **Contract & Eval First:** сначала контракты (`contracts/`) и реальные кейсы СН/СП + грязные IFC (`golden-datasets/`), затем ядро, затем UI.
- **I5** — Запрет god-файлов: ориентир ≤ 300 строк, лимит ≤ 500 строк (кроме тестов и таблиц данных).
- **I6** — Typed Core IR + `SmartTables v3` + `DerivedProperties` как единственный SSOT (0 node-JSON), компилируемый в Rust VM и SMT-LIB2.
- **I7** — Защита T-Box от «КСИ №2»: замороженные корни, *Физика* vs *Роль*, `MeasurementMethod`, Closed-World T-Box Validator, запись агента только через Staging + Hard-Conflict Guard.
- **I8** — Численная/3D строгость и масштаб мега-BIM: 3D в `f64` с `federation_origin`, Tier A (`Cylinder`/`Cuboid` без вырезов) → safe `BlasStore` LRU → `TLAS` (`glamx::DPose3`) + GWN полого `TriMesh`, Fail-Closed (`INDETERMINATE`), `unsafe_code = "forbid"`; вычисления в `ExactRational == Z3 Real` + явный `Round`, 0 `f64` в Z3.
- **I9** — Измеряемое качество: 2 контура DRT (`Rust VM == Z3`), честная градация конфликтов, VCR в PR CI + живые Golden Evals в Nightly.
- **I10** — Изменения через Git-модель **ChangeSet → Review → Publish** (0 реалтайм-коллаборации / OCC / Yjs).
- **I11** — Self-hosted Docker с префиксом `normacore_` и портами `84xx`/`15xxx`/`19xxx`.
- **I12** — Apache-2.0 совместимые лицензии (`cargo-deny`); приватные данные/секреты блокируются (`guard-local-only.mjs` + `gitleaks`).
- **I13** — Актуальная документация без истории изменений + соблюдение бюджетов (`pnpm docs:budget`).
- **I14** — Комментарии, доки, коммиты и общение — строго на **русском языке**, обновляются атомарно.

## Стек и команды

- **Backend:** Rust (edition 2024, MSRV `1.92`), `axum`, `sqlx` (PG18 + `pgvector`), `utoipa`, `rmcp`, `ifc-lite-{core,geometry,processing}`, `parry3d-f64`, `glam`/`glamx`, `rstar`, `geo`/`i_overlay`, `polyanya`/`rerecast`/`petgraph`, `roaring`, `rayon`, `ascent`, `ort` (`local-onnx`), `z3` CLI.
- **Frontend (отложен до `#9`):** `pnpm`, React 19, Vite, TS strict, Tailwind 4, shadcn/ui, TanStack Query, `@hey-api/openapi-ts`, `@ifc-lite/wasm` (chunked LOD).
- **Команды:** `pnpm docs:budget` (бюджеты + тесты стража) · `pnpm guard:local` · `pnpm gate:verify` (`--check`, `--full`, `--plan`) · `pnpm review:plan` · `cargo fmt --all -- --check` · `cargo clippy --workspace --all-targets -- -D warnings` · `cargo test --workspace` · `cargo deny check licenses bans sources` · `docker compose up -d`.

## Процесс работы (кратко; детали — `workflow.md`, `definition-of-done.md`)

1. **Трекер:** GitHub Issues (`gh` CLI, на Windows `--body-file`/`@'...'@`, `"@me"` в кавычках).
2. **Планирование:** лёгкий режим по умолчанию (мини-спека / 4–8 строк в issue); `normacore-architect` + критики `nc-plan-critic-across`/`along` — только при ≥2 крейтов или смене Core IR/T-Box/снапшота/БД.
3. **Разведка:** незнакомый API крейта → **Context7** / **Exa** ДО кода. Стоп-кран: баг не ясен за 2–3 шага → СТОП и диагностика.
4. **Параллельная работа:** все субагенты на `model: inherit`. Независимые модули/крейты веди параллельными `self`-субагентами (1 файл = 1 писатель; сборку, гейты и git ведёт родитель).
5. **Гейт и валидация до push/PR:** 1 логическая подсистема (AI-бюджет ≤ 60 прод-файлов / ≤ 5 000 прод-строк) → `pnpm gate:verify` → `pnpm review:plan` → параллельный запуск всех назначенных `nc-*` валидаторов с заданием-минимум (`issue + ветка + база`). Волна 2+ — **ТОЛЬКО** при блокерах/security и **строго новой чистой сессией** (стоп-кран на 3-й волне).
6. **Мерж и «Зеркало»:** кодовые PR (включая `scripts/` и `ci.yml`) → `gh pr create` (`Closes #N`) → зелёный CI → `gh pr merge <N> --squash --delete-branch --admin` → чистка ветки/worktree → `git pull --ff-only`. Строго docs-only правки пушатся напрямую в `main`. После каждой волны применяй `mirror-skill-evolution`.

## STOP & ASK — спроси владельца перед:

- удалением реальных не-тестовых локальных данных/БД/томов, `force-push`, перезаписью истории `main`;
- сменой видимости или лицензии репозитория (`Apache-2.0`).

## Ловушки хоста Windows (`docs/gotchas/windows-host.md`)

- **PowerShell (`pwsh`):** никакого bash-синтаксиса; EOL строго LF.
- **Соседний `nodus`:** порты `3000–3100, 4173, 5173, 5432, 6379, 9000–9001` заняты; используй только `84xx`/`15xxx`/`19xxx` и `normacore_`.
- **Worktree:** после `git worktree remove` и `prune` проверяй `Test-Path`; зависшие NTFS-junctions сноси через `cmd /c rmdir /s /q "<путь>"`.
