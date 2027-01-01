---
name: rust-hpc-bigdata
description: "Высокопроизводительный Rust для мега-BIM (1–3M элементов, 50–100M параметров, 100K правил): Sparse Typed CSC, sound RoaringBitmap pushdown, 100% safe BlasStore (le_bytes+zstd+pread LRU без rkyv/unsafe), детерминированный rayon, StreamingResultSink и бенчмарки."
---

# Rust HPC и Big Data для мега-BIM (`normacore-core`, `normacore-engine`, `normacore-geo`)

Проектируем под реальный 35–40-этажный ЖК / завод (**5–10 ГБ IFC, 1–3M элементов, 50–100M параметров, 100K правил**) с адаптивным бюджетом RAM (4–8 ГБ минимум, до 24–32 ГБ кэша на 64 ГБ станции) и строгим `unsafe_code = "forbid"` (`docs/architecture/adr/0002-mega-bim-federation-and-out-of-core.md`).

## 1. Железные ограничения хранения, вычислений и памяти

- **Плотные `u32`-ID в горячих структурах:** `ClassId(u32)`, `RoleId(u32)`, `PropId(u32)`, `ShardId(u16)`, `EntityId(u32)`. Никаких `Uuid`/`String` в горячих циклах — только интернированные `u32` (совместимость с `RoaringBitmap` + 4–8× меньше RAM).
- **Разделение хранения и вычислений (I8):**
  - **Хранение в Sparse Typed CSC (НЕ плотный SoA!):** для каждого `PropId` — `present: RoaringBitmap` + плотный вектор только существующих значений: числа СИ как `ScaledI64` (8B + колоночный `scale: i8` и редкая overflow-колонка), `bool` как `RoaringBitmap`, строки/enum как `Vec<u32>` + Zstd Parquet на диске (**0 строк A-Box в PostgreSQL**).
  - **Вычисления в Bytecode VM / Core IR:** точная рациональная арифметика **`ExactRational` (`i128/i128` + fallback `BigRational`)** + явный узел `Round` (исключает `i64` overflow на объёмах и дрейф округления против `Z3 Real`).
- **100% Safe Out-of-Core `BlasStore` БЕЗ `rkyv` и БЕЗ `memmap2`:**
  - `#[derive(rkyv::Archive)]` генерирует `unsafe impl Portable` и несовместим с `unsafe_code = "forbid"` в `Cargo.toml`, а `ArchivedTriMesh` не реализует `parry3d::Shape`.
  - Храни дедуплицированные шаблоны в pack-файлах ≤ 256 МБ в **100% safe бинарном формате (`to_le_bytes`/`from_le_bytes` + `zstd`)** с индексом `BlasId → (pack_id, offset_u64, len_u32, xxh3_u64)`.
  - Читай через safe `pread` (на Windows — per-thread read-only хэндлы `File` с LRU/сбросом при смене снапшота и проверкой `Ok(0) => UnexpectedEof`) **конкретный `BlasEntry` (1–100 КБ, НЕ весь 256 МБ файл!)**, проверяй `xxh3`, собирай `Arc<TriMesh>` и клади в адаптивный LRU (`MemoryBudget`).

## 2. Исполнение 1M × 100K правил, sound pushdown и детерминизм

- **Sound `RoaringBitmap` Pushdown (КРИТИЧНО для Fail-Closed I8/I9):**
  - Дедуплицируй `RuleSelector` среди 100K правил, отсекая пустые правила до обхода элементов.
  - Для любого разреженного `context`-свойства $p$ отсекать можно **только достоверно ложные** элементы: маска кандидатов **обязана включать `!present(p)` (`matches(P) | !present(p)`)**, чтобы элементы без атрибута дошли до VM и выдали `INSUFFICIENT_INFORMATION`, а не были молча потеряны!
- **`StreamingResultSink` по 6 статусам:**
  - `COMPLIANT` и `NOT_APPLICABLE` → битовые маски/счётчики (0 материализации миллионов объектов);
  - `INSUFFICIENT_INFORMATION` → компактная агрегация `(rule_id, missing_prop_id) → RoaringBitmap` + репрезентативные примеры (защита от OOM при массово незаполненном Pset);
  - `NON_COMPLIANT`, `INDETERMINATE`, `HUMAN_REQUIRED` → полные записи и 3D Evidence.
- **Строгий детерминизм при `rayon`:** никаких `HashMap`/`HashSet` итераций в редукциях (сортировка по `EntityId`/`RuleId` или `BTreeMap`); `rayon::par_iter()` строго в выделенном пуле через `spawn_blocking`, никогда на потоках `tokio`; избегай false sharing (`fold`/`reduce` или `#[repr(align(64))]`).

## 3. Верификация производительности

- Любая оптимизация сопровождается: (1) `proptest` эквивалентностью **`serial == parallel`**; (2) Criterion-бенчмарком на **1M элементов × 50M параметров × 100K правил** с контролем RSS.

## Gotchas
- **[rkyv + forbid(unsafe)]** `#[derive(rkyv::Archive)]` не компилируется при `unsafe_code = "forbid"` → использовать 100% safe `le_bytes` + `zstd` pack-файлы с поэлементным `pread` (`docs/architecture/adr/0002-mega-bim-federation-and-out-of-core.md`).
- **[Windows]** `FileExt::read_exact_at` отсутствует на Windows, а многопоточный `FileExt::seek_read` на одном хэндле `File` сериализуется ядром Windows (`FILE_OBJECT`, ~5× просадка SSD) → открывать read-only хэндлы pack-файлов per-thread (с LRU и сбросом при смене снапшота против `ERROR_SHARING_VIOLATION`) и в цикле `seek_read` обрабатывать `Ok(0) => UnexpectedEof`.
- **[HashDoS + CPU/OOM DoS]** `rustc-hash` (`FxHashMap`) уязвим к коллизиям даже на `u32`-ключах из внешнего JSON/IFC/DSL, а неограниченные кэши и подсчёт бюджета сканов после `.filter()` дают CPU/OOM DoS → на недоверенных ключах использовать `SipHash` (`std::collections::HashMap`), кэши ограничивать потолком записей/битмапов и начислять Fail-Closed лимиты по сырым просмотренным рёбрам (якорь: `crates/normacore-core/tests/validator_export_test.rs`).
- **[roaring 0.12]** Метод отсортированной вставки в конец — `try_push` (не `push`); частые `.iter()` по сжатым run-контейнерам распаковывают десятки тысяч битов → предпочитать битмап-операции (`is_disjoint`, `intersection_len`, предвычисленные запрещённые маски) вместо `.iter()` (якорь: `crates/normacore-core/src/ontology/closure.rs`).
- **[serde + Fail-Closed]** `#[derive(Deserialize)]` на типах с инвариантами обходит валидирующие конструкторы, а `serde_json::from_value(v.clone())` клонирует узел → использовать `#[serde(try_from = "Raw...")]` / кастомный `Deserialize` и `T::deserialize(v)` (якорь: `crates/normacore-core/tests/context_security_test.rs`).
