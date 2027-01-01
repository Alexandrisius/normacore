# NormaCore — Продуктовый канон и Мастер-план автономного рывка (Фокус: Вечное Rust-ядро)

> **Стратегический принцип 48-часового рывка:** **100% усилий и лимитов направляются в 5 полностью изолированных от UI и БД крейтов Rust-ядра (`#3`–`#7`)** — фундамент, который никогда не придётся переписывать при смене экранов, папок или схемы БД. UI (`apps/web`) и CRUD API (`#9`) сознательно отложены (`status:waiting-trigger`) до готовности ядра.

## 1. Политика работы с архивом (`D:\Project\AI\Архив\normacore-legacy-2026`)

Агентам **запрещено** автономно открывать архивную папку legacy (только по прямому точечному запросу владельца).
- **Переносим (10 решений):** полииерархия DAG (множественные родители + `isPrimary` + non-cascading soft-delete), детерминированное наследование атрибутов, `OntologyScope` (`include_descendants`, `include_root`), аффинная конвертация единиц СИ, `SmartTables` (с диапазонами и 1D/2D интерполяцией), блоковая привязка норм с трассировкой до пункта, разделение T-Box и маппинга A-Box, иммутабельные релизы, `inverse`-связи + O(1) индексы, двухуровневые права инструментов ИИ.
- **Запрещено копировать:** ReactFlow `GraphJson` как SSOT, раздвоение `Classifier`/`Category`, Repository Pattern поверх ORM, реалтайм-коллаборацию (OCC/SSE/Yjs), ручной TipTap с лимитом `1 блок = 1 правило`, догму «без внешних URI» и глобальную уникальность `name`, преждевременный enterprise (22-типовый ABAC, инвайты без почты, партиционирование аудита, PgBouncer, Jaeger).

## 2. Формальная валидация самой онтологии (урок Protégé для 100 000+ классов)

Из Protégé берём **сильную математическую сторону без его тяжеловесного UI и экспоненциальных тормозов OWL 2 DL**:
- Реализуем в Rust профиль **OWL 2 EL** (полиномиальный алгоритм **ELK** / `ascent` Datalog — валидирует и классифицирует **100 000+ классов за секунды**):
  - поиск невыполнимых классов (*unsatisfiable classes*, когда два родителя взаимоисключающие `DisjointWith`);
  - поиск циклов наследования/эквивалентности и избыточных рёбер (**transitive reduction**);
  - проверка `domain`/`range`, кардинальности и совместимости единиц СИ;
  - импорт/экспорт в открытый стандарт **OWL 2 EL / JSON-LD / SKOS** (совместимость с Protégé и bSDD).

## 3. Универсальная 3D-геометрия на Rust (`normacore-geo`, Solibri-класс)

Полная спецификация 6 ортогональных параметрических ядер (вкл. 8 режимов расстояний `SOL/222`: `Shortest3D`, `Centerline3D`, `AxisAligned(X|Y|Z)`, `VerticalAbove/Below`, `FootprintOffset`, `HorizontalAlongside/Facing`, `LocalHostBasis`, а также `SOL/1` clashes/openings/transit, `SOL/202/212` GWN containment/envelope, `SOL/207–211` maneuvering zones/stairs/ramps/doors, `SOL/179/190` 3D egress `rerecast`+`polyanya`, `SOL/206` model diff) — в **[docs/specs/geo-algebra-solibri.md](../specs/geo-algebra-solibri.md)**.

## 4. Очередь автономного рывка (Приоритет P0: Rust-ядро `#3` → `#7`)

| Приоритет | Issue | Крейты | Фокус и измеримый DoD |
|---|---|---|---|
| **P0 (Старт)** | **#3 — Волна 1** | `normacore-core` | Полииерархия DAG, Физика vs Роль, наследование атрибутов, `OntologyScope`, `Decimal` единицы СИ, `Struct`/`Range`/`Array`, 40 корней Upper Ontology, аксиомы $C(x)$, **OWL 2 EL / ELK Reasoner** + JSON-LD/OWL экспорт. **DoD:** 150+ unit/`proptest` тестов + бенчмарк валидации **100 000 классов < 2 сек**. |
| **P0** | **#4 — Волна 2** | `normacore-dsl`, `contracts/` | Текстовый Rule DSL + парсер + Typed Core IR без циклов (`context`/`target`, `when`/`except`, `and`/`or`/`not`, ленивый `if`, кванторы, `group_by`, деонтика, приоритеты), **SmartTables v2** (диапазоны, `IN`, 1D/2D интерполяция), тайпчекер размерностей и разрешимости, `contracts/core-ir.schema.json`. **DoD:** 150+ тестов round-trip/edge-cases. |
| **P0 (Главный упор)** | **#5 — Волна 3** | `normacore-geo`, `golden-datasets/` | Канонический снапшот (`rkyv` + `f64` + `model_origin` + Fail-Closed), `ifc-lite` + `IfcConvert` fallback, генератор сложных синтетических 3D-зданий, **все 6 Solibri-ядер** (`docs/specs/geo-algebra-solibri.md`). **DoD:** **300+ 3D и `proptest` тестов** (SO(3)-вращение, сдвиг `+500 км`, дырявые меши, транзит, 8 режимов расстояний, эвакуация) + Criterion-бенчмарки на 50K–200K элементов. |
| **P0** | **#6 — Волна 4** | `normacore-engine` | Bytecode VM, Witness Inverted Index, SoA, детерминированный `rayon`, инверсия пространственных джойнов, **3D Evidence**, экспорт **BCF 2.1/3.0 (`.bcfzip`)** и отчётов. **DoD:** сквозной прогон реальных строительных кейсов + стресс-бенчмарк **200K элементов × 100K правил < 4 сек**. |
| **P0** | **#7 — Волна 5** | `normacore-formal` | Транслятор `Core IR → SMT-LIB2` (`QF_UFLIRA`), тёплый пул `z3`, **ReMUS/MARCO** (MUS/MCS), `qe` генератор виртуальных контрпримеров, геометрический верификатор SmartTables, `ascent` Datalog ссылок/циклов, diff редакций СП, **Differential Random Testing (`Rust VM == Z3`, 10 000 кейсов в CI)**. **DoD:** 0 расхождений DRT + 10+ доказанных конфликтов с контрпримерами. |
| **P1 (Если останется запас)** | **#8 — Волна 6** | `normacore-ai` | Headless-конвейер на Rust: DOCX XML парсер, VLM PDF адаптер, Clause Tree, Staging & Deduplication Gate, кросс-модельная верификация, `ort`/`bosk` Decision Models (0 UI). |
| **Отложено (`waiting-trigger`)** | **#9 — Волна 7** | `normacore-api`, `worker`, `apps/web` | PostgreSQL 18 + Axum + OpenAPI + 4-экранный React UI. **Не трогать в 48-часовом рывке** — стартует после приёмки Rust-ядра владельцем. |
