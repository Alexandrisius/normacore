---
name: formal-smt-dsl
description: "Формальная верификация и Core IR в normacore-dsl / normacore-formal: ExactRational (Rust VM == Z3 Real), 6 статусов вердикта, SmartTables v3, ascent приоритеты ДО Z3, 2-этапный AE-SMT (∃x∀y) + MARCO, монотонность таблиц, реестр ТНПА и 2 контура DRT."
---

# Формальная верификация и Typed Core IR (`normacore-dsl`, `normacore-formal`)

Опора: `docs/specs/rule-dsl-v2.md` и инварианты I6, I8, I9 (`docs/architecture/invariants.md`). Главная гарантия: **честная математическая разрешимость, 0 расхождений `Rust VM == Z3` и 0 цунами ложных конфликтов**.

## 1. Контракт Core IR: арифметика, 6 вердиктов и SmartTables v3

- **Запрещено в Core IR:** циклы `while`, рекурсия, `f64`, скрытое округление.
- **Точная рациональная арифметика `ExactRational` (I8, I9):**
  - В VM — быстрый `i128/i128` (перекрёстное сравнение без деления) с fallback на `BigRational`; в SMT — нативный `Real` (и `Int` строго для дискретных счётчиков).
  - Деление на ноль защищено явно (`den == 0 → Err(DivByZero)` через `ite` в SMT, чтобы Z3 не подставлял произвольное значение).
  - Округление — **только явный узел `Round(expr, step, Floor | Ceil | HalfUp | HalfEven)`**, одинаковый в VM и SMT (помни: SMT-LIB2 `div` — Евклидово деление `-7 div 2 = -4`, в отличие от Rust `-7 / 2 = -3`!).
- **Трёхуровневая семантика:**
  - Выражения возвращают 3-значный `EvalVal<T> = Ok(T) | Missing | Err(EvalError)` (строгий Kleene $K_3$ + фиксированное доминирование `Err` + ленивый `if`, идентичные в VM и SMT).
  - Вердикт правила — **6 статусов**: `COMPLIANT`, `NON_COMPLIANT`, `NOT_APPLICABLE` (`when == false`), `INSUFFICIENT_INFORMATION`, `HUMAN_REQUIRED` (`RuleBody::ManualCheck`, НЕ булево!), `INDETERMINATE` (+ флаг `WaivedBySubstantiation`).
- **SmartTables v3 и запрет подмены 2D-интерполяции:**
  - Алгебраические `CellValue` (`Value | Range | NotRegulated | Prohibited | Formula | CrossRef`), обязательный `TableDomain` на каждую ось и первоклассные `modifiers[]` (сноски-поправки).
  - Два явных режима 2D-интерполяции с **идентичной формулой в VM и Z3**: **`INTERPOLATE_2D_SIMPLICIAL`** (`DECIDABLE_TABLE` / `QF_LRA`) и **`INTERPOLATE_2D_BILINEAR`** (`NONLINEAR_BEST_EFFORT` / `QF_NRA`). Односторонняя подмена формулы только в SMT **строго запрещена** (нарушает I9!).
- **Профили разрешимости:** `DECIDABLE_TABLE`, `DECIDABLE_LINEAR`, `AGGREGATE_BOUNDED` (для кванторов переменной арности `all`/`any`/`count`/`group_by` с `AggregationScope`), `NONLINEAR_BEST_EFFORT`, `SPATIAL_ORACLE` (с точным `LocalTile { halo_mm: u32 }` без `f64`).

## 2. Истинная постановка поиска противоречий ($\exists x_{\text{ctx}} \forall y_{\text{var}}$) и `ascent` ДО Z3

- **Никогда не корми $\bigwedge(ctx \to target)$ (всегда `SAT` = 0 конфликтов) или $\bigwedge(ctx \land target)$ (миллионы фейков) напрямую в ReMUS!**
- **Шаг 1 — Defeasible предфильтрация и партиционирование в `ascent` Datalog ДО Z3:**
  - Группировка внутри совместимого `RegulatoryScope` (`BY|RU`, `effective_window`, `LifecycleScope`) и атомарных контекстных ячеек (защита от Giant Component).
  - Применение `overrides[]`, `exclude_when`, `alternative_compliance`, `lex superior/posterior/specialis` и деонтической стратификации (`RECOMMENDED` не конфликтует с `MUST`; `MAY` без `overrides` даёт `DEONTIC_AMBIGUITY`).
  - Граф смежности бакетов обязан включать: пересечение `OntologyScope` (с `DisjointWith`), перекрёстную связь `target_1 ∩ vars_2`, замыкание по `DerivedProperties` и аксиомам $C_{\text{hard}}(x, y)$, а компоненты `> 200` правил делятся только soundness-preserving case-split'ом.
- **Шаг 2 — 2-этапная проверка в пуле Z3 (с `rlimit`, таймаутом и OS-kill):**
  - **Fast-path (~80% непараметрических норм):** `SAT` контекста $C_{\text{ctx}}(x) \land \bigwedge ctx_i(x)$ (контрпример $x^*$ через `get-model`) + `UNSAT` целей $C_{\text{tgt}}(y) \land \bigwedge target_i(y)$ (тут работает MARCO с бюджетом `max_muses_per_bucket` и приоритетом малых MUS кардинальности 2–3).
  - **Parametric-path (`target(x, y)`):** `LRA`/`LIA` проекция (Z3 `qe` **строго без `UF`!**) или CEGAR/EF-SMT.
- **Честная градация 5 статусов находок:** `PROVEN_CONFLICT` (0 UF, проходит $C_{\text{hard}} \land C_{\text{plausible}}$, подтверждён оценщиком), `DEGENERATE_BOUNDARY_CONFLICT`, `CONDITIONAL_SPATIAL_CONFLICT` (участвует UF), `DEONTIC_AMBIGUITY`, `UNVERIFIED_TIMEOUT`.

## 3. Матрица верификации и киллер-проверки (I9)

1. **2 контура DRT (type-directed генератор по образцу `cedar-drt`):** `DRT-Full` (3-tag `Ok|Missing|Err`) и `DRT-Total` (2-значный аудитор), батчевый прогон в пуле Z3 (`push`/`pop` внутри одной логики + `reset` между пачками); 0 расхождений.
2. **Обратная валидация контрпримеров без нарушения DAG (I3):** выполняется через трейт-оценщик в `normacore-dsl` (без зависимости на `normacore-geo`) или оркестрацию `normacore-worker`; прямая зависимость `normacore-formal → normacore-engine` допустима только в `dev-dependencies` для DRT (`docs/architecture/modules.md`).
3. **Аудит таблиц и ТНПА:** геометрические `gaps`/`overlaps` (в пределах `TableDomain` + DAG `RoaringBitmap`), **проверка монотонности SmartTables** и **реестр жизненного цикла ТНПА (`Active | SupersededBy | Revoked`)** в `ascent`.

## Gotchas
- **[Z3 qe]** Тактика `qe` в Z3 **не поддерживает Uninterpreted Functions (`UF`)** → применять `qe` только на чистом `LRA`/`LIA` без `SPATIAL_ORACLE`; для параметрических конфликтов с UF использовать CEGAR и статус `CONDITIONAL_SPATIAL_CONFLICT`.
- **[SMT div]** Целочисленный `div` в SMT-LIB2 — Евклидов (`-7 div 2 = -4`), а `/` в Rust усекает к нулю (`-7 / 2 = -3`) → использовать `ExactRational` / `Real` и явный узел `Round`.
- **[Pratt + DoS]** Учёт только глубины рекурсии или `chain_d` обходится вложенными скобками с левыми цепочками `((...(1+1)+1+1)...)` → возвращать из парсера реальную высоту AST `(Expr, usize)` с контролем `<= MAX_EXPR_DEPTH` при сборке каждого узла, отдельно ограничивая `open_parens <= MAX_EXPR_DEPTH` и глубину стека `<= MAX_EXPR_DEPTH * 2` (якорь: `crates/normacore-dsl/tests/parser_roundtrip_test.rs`).
- **[ProfileCache + Pushdown]** Поштучный `infer_rule_profile` пропускает `CellValue::CrossRef`, а раздельная фильтрация предикатов `when` не гарантирует звучность в `K_3 + Err` → выводить профили глобально через `ProfileCache::build` и сбрасывать `context_predicates` при `!rule.is_pushdown_safe_with_set(...)` (якорь: `crates/normacore-dsl/src/syntax/lower.rs`).
- **[group_by + I9]** В агрегатах с `group_by` разнородные числовые ключи (`Int`/`Rational`/`Dimensionless`/`Slope`/`Count`) расходятся с `Z3 Real` → канонизировать числовые ключи группировки к единому `Rv::Rational` (якорь: `crates/normacore-dsl/tests/core_ir_eval_test.rs`).
