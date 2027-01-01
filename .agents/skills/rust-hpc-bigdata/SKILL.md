---
name: rust-hpc-bigdata
description: "Высокопроизводительный Rust для мега-BIM (1–3M элементов, 50–100M параметров, 100K правил): Sparse Typed CSC, RoaringBitmap pushdown, чанкованный rkyv 64-bit + safe pread LRU, детерминированный rayon, StreamingResultSink и бенчмарки с контролем RSS."
---

# Rust HPC и Big Data для мега-BIM (`normacore-core`, `normacore-engine`, `normacore-geo`)

Проектируем под реальный 35–40-этажный ЖК / завод (**5–10 ГБ IFC, 1–3M элементов, 50–100M параметров, 100K правил**) при пике **4–8 ГБ RAM** (`docs/architecture/adr/0002-mega-bim-federation-and-out-of-core.md`).

## 1. Железные ограничения хранения и памяти

- **Плотные `u32`-идентификаторы в горячих структурах:** `ClassId(u32)`, `RoleId(u32)`, `PropId(u32)`, `ShardId(u16)`, `EntityId(u32)`. Никаких `Uuid` и `String` внутри циклов оценки и индексов — только интернированные `u32` (совместимость с `RoaringBitmap` + 4–8× меньше RAM).
- **Sparse Typed Column Store (CSC), НЕ плотный SoA:** BIM-свойства разрежены на ~99% (1M × 5K свойств в плотном SoA = 80 ГБ OOM). Для каждого `PropId` храни `present: RoaringBitmap` + плотный типизированный вектор только присутствующих значений:
  - числа СИ: `ScaledI64` (8B фикс. масштаб по `PhysicalQuantity`) + fallback-вектор `Decimal` только для редких переполнений;
  - булевы: сам `RoaringBitmap` (`true_bits` + `present`);
  - строки/enum: `Vec<u32>` интернированных ID;
  - сериализация на диск: Zstd Parquet (~100 МБ на 50M параметров).
- **0 строк A-Box в PostgreSQL:** элементы, 50M параметров, 3D-меши и `COMPLIANT`-вердикты никогда не пишутся в PG18.
- **Безопасный Out-of-Core без `unsafe`:** сохраняй `unsafe_code = "forbid"`.
  - Чанки BLAS ≤ 256 МБ в `rkyv` с **`pointer_width_64`** (по умолчанию `rkyv` паникует на >1,2–2 ГБ!).
  - Подгрузка чанков — через 100% safe позиционное чтение (`FileExt::read_exact_at` / `seek_read` на Windows) в адаптивный LRU-кэш (`MemoryBudget` под железо хоста) с **обязательной `bytecheck`-валидацией (`rkyv::access` / `from_bytes` поверх выровненного `AlignedVec`)** при каждом чтении (т.к. `access_unchecked` запрещён `unsafe_code = "forbid"`).

## 2. Исполнение 1M × 100K правил и детерминизм

- **От правил к битовым картам (`RoaringBitmap` Pushdown):** дедуплицируй `RuleSelector` среди 100K правил, вычисляй пересечение битовых карт `(class_closure & required_roles & !excluded_roles & indexed_preds)` и отсекай пустые правила до обхода элементов.
- **`StreamingResultSink`:** не материализуй 20M объектов `COMPLIANT` в RAM — агрегируй их в счётчики/битовые маски; полные записи и 3D Evidence создавай только для `NON_COMPLIANT`, `INDETERMINATE`, `INSUFFICIENT_INFORMATION`, `HUMAN_REQUIRED`.
- **Строгий детерминизм при `rayon`:**
  - Запрещено полагаться на порядок итерации `HashMap`/`HashSet` в горячих циклах и редукциях — используй сортировку по `EntityId`/`RuleId`, `BTreeMap` или `IndexMap`.
  - Никогда не вызывай `rayon::par_iter()` напрямую на потоках `tokio` — только через выделенный `rayon::ThreadPool` и `spawn_blocking`.
  - Избегай false sharing счётчиков между потоками (используй thread-local редукцию `fold`/`reduce` или `#[repr(align(64))]`).

## 3. Верификация производительности (без оптимизации вслепую)

- Любая оптимизация (SIMD, пулы, кэши) сопровождается:
  1. **Эквивалентностью `serial == parallel`** (`proptest` на случайных входах).
  2. **Criterion-бенчмарком** на синтетическом масштабе **1M элементов × 50M параметров × 100K правил** с проверкой пиковой памяти.

## Gotchas
- **[rkyv]** 32-битные относительные указатели по умолчанию паникуют на архивах > 1,2–2 ГБ → всегда резать BLAS на чанки ≤ 256 МБ и включать `pointer_width_64` (`docs/architecture/adr/0002-mega-bim-federation-and-out-of-core.md`).
- **[Windows]** `FileExt::read_exact_at` — POSIX-трейт (`std::os::unix::fs::FileExt`); на Windows использовать кроссплатформенную обёртку поверх `std::os::windows::fs::FileExt::seek_read` (или крейт `positioned-io`) с циклом до полного чтения буфера.
