# Спецификация Rule DSL, Typed Core IR и SmartTables v3

> Единственный SSOT для исполнения правил (`normacore-engine`) и формального поиска противоречий (`normacore-formal`). Спроектирован под реальные нормы **Беларуси (СН, ТКП, СТБ)** и **России (СП, ГОСТ, ФЗ-123, ФЗ-384/ФЗ-653)**.

## 1. Принципы дизайна (Dual-Target: Rust VM == Z3)

1. **Тотальность и завершаемость:** в языке запрещены циклы `while` и рекурсия (как в AWS Cedar и Catala).
2. **Точная рациональная арифметика без `f64` и без дрейфа округления (I8, I9):**
   - В CSC A-Box хранятся компактные `ScaledI64` (8B + колоночный масштаб), но **вычислительная семантика Core IR / Rust VM / SMT — точная рациональная $\mathbb{Q}$ (`ExactRational`: быстрый `i128/i128` + fallback `BigRational` в VM == нативный `Real` в Z3)** + `Int` строго для счётных дискретных величин (этаж, количество).
   - Любое деление защищено от нуля (`den == 0 → Err(DivByZero)` — в SMT через `ite`, исключая недоопределённость `(/ x 0)`).
   - Округление выполняется **только явным узлом `Round(expr, step, Floor | Ceil | HalfUp | HalfEven)`** с тождественным линейным SMT-кодированием (и явной оговоркой о Евклидовом `div` в SMT-LIB2 vs truncating `/` в Rust).
3. **Иерархия области применения (`Scope Inheritance`) и `RegulatoryScope`:**
   - `DocumentScope` (`jurisdiction: BY|RU|EAEU`, `mandatory_level`, `lifecycle_scope: NewBuild|Reconstruction|Overhaul`, `effective_window`, `applies_to`) → `ChapterScope` → `ClauseScope` → `Rule`. Компилятор автоматически сливает область применения в `RuleSelector`.
4. **Разделение `RuleSelector`, `context`, `target`, `DerivedProperties` и `AlternativeCompliance`:**
   - `RuleSelector` — нормализованный `OntologyScope` + `required/excluded_roles` + `RegulatoryScope` + индексируемые `context`-конъюнкты. **Правило sound `RoaringBitmap` pushdown:** для разреженного свойства $p$ отсекать можно только достоверно ложные элементы (`matches(P) | !present(p)`), чтобы объекты без атрибута доходили до VM и давали `INSUFFICIENT_INFORMATION`.
   - `context` ($x_{\text{ctx}}$) — классификационные и средовые параметры; `target` ($y_{\text{var}}$) — нормируемые проектные параметры.
   - **Стратифицированный DAG `DerivedProperties`:** явные слои вычисляемых свойств (`Layer 0: IFC/Geo` → `Layer 1: роли, степень огнестойкости, объединённые отсеки` → `Layer 2: вместимость и плотность людских потоков` → `Layer 3: нормативные проверки`).
   - Вместо плоского `except` — **`exclude_when`** (→ `NOT_APPLICABLE`) и **`alternative_compliance`** (`MUST A ∨ (B ∧ C)` + допустимые `SubstantiationKind` по ФЗ-384/ФЗ-653).
   - Каждый квантор (`all`/`any`/`count`/`sum`/`min`/`max`/`group_by`) обязан указывать `AggregationScope` (`PerSpace | PerStorey | PerFireCompartment | PerSection | PerFederation`).
5. **Трёхуровневая семантика (3-значные выражения → 6 статусов вердикта):**
   - Выражения возвращают **`EvalVal<T> = Ok(T) | Missing | Err(EvalError)`** (строгий Kleene $K_3$ для `Ok`/`Missing` + фиксированное доминирование `Err` и ленивый `if`, тождественные в VM и SMT).
   - Вердикт правила — **6 статусов**: `COMPLIANT`, `NON_COMPLIANT`, `NOT_APPLICABLE` (`when == false`), `INSUFFICIENT_INFORMATION`, `HUMAN_REQUIRED` (только уровень правила `RuleBody::ManualCheck`, не булево!), `INDETERMINATE` (отказ геометрии/оракула по I8) + опциональный флаг `WaivedBySubstantiation(artifact_id)`.
6. **Деонтика и классификация проверяемости (`ClauseVerifiability`):**
   - `modality`: `MUST | MUST_NOT | MAY | RECOMMENDED`, приоритеты `authority_rank` (`lex superior`), `effective_date` (`lex posterior`), `overrides[]` (`lex specialis`), `source_span`.
   - Каждый пункт нормы классифицируется по `ClauseVerifiability`: `EXECUTABLE_NATIVE | REQUIRES_CALC_ARTIFACT | DOCUMENT_ONLY | DEFINITION_OR_SCOPE` (цель AI-оцифровки: 100% классификация + ≥ 90% формализации `EXECUTABLE_NATIVE`, без выдумывания фейковых булевых полей для ПЗ).

## 2. SmartTables v3 (под реальные таблицы СН/СП)

- **Алгебраические ячейки (`CellValue`):** `Value(T) | Range(Lo, Hi) | NotRegulated ("Н.Н.") | Prohibited ("–") | Formula(Expr) | CrossRef(ClauseId)`.
- **Обязательный `TableDomain` на каждую ось** (допустимый диапазон или `OntologyScope` домена) — исключает ложные «бесконечные дыры» при верификации.
- **Первоклассные сноски-модификаторы (`modifiers[]`):** поправки поверх ячеек (`scale(k)` вроде АУПТ `×2` или СН 2.02.05 `−30%`, `add(d)`, `override_cell`, `clamp`, политика `cumulative` vs `max_bonus`) — без комбинаторного взрыва $2^k$ строк.
- **Интерполяция с идентичной семантикой в VM и Z3:** `EXACT_MATCH`, `INTERPOLATE_1D`, **`INTERPOLATE_2D_SIMPLICIAL`** (кусочно-линейная триангуляция с фиксированной диагональю, `DECIDABLE_TABLE` / `QF_LRA`, **идентична** в VM и Z3) и **`INTERPOLATE_2D_BILINEAR`** (`NONLINEAR_BEST_EFFORT` / `QF_NRA`, **идентична** в VM и Z3). Односторонняя подмена формулы только в SMT запрещена (I9)!
- **Верификация таблиц:** поиск `gaps`, `overlaps` (с учётом DAG `RoaringBitmap` + `DisjointWith`), `dead rows` и **проверка монотонности** (ловит реальные опечатки вроде `120 → 95 → 80 → 85` в Табл. 16 СП 1.13130.2020).

## 3. Профили разрешимости (`DecidabilityProfile`)

- `DECIDABLE_TABLE` — табличное правило (вкл. `INTERPOLATE_1D` и `INTERPOLATE_2D_SIMPLICIAL`, полная доказательность в `QF_LRA`/`QF_LIRA`);
- `DECIDABLE_LINEAR` — линейная арифметика без UF (`QF_LRA`/`QF_LIRA`, полная доказательность в Z3);
- `AGGREGATE_BOUNDED` — кванторы/агрегации переменной арности по `AggregationScope` (проверка на ограниченных доменах $N \le K$ или через монотонные UF-агрегаты);
- `NONLINEAR_BEST_EFFORT` — `INTERPOLATE_2D_BILINEAR` и нелинейные формулы (`QF_NRA` с жёстким таймаутом);
- `SPATIAL_ORACLE` — 3D-предикаты (`normacore-geo`), каждый декларирует **`SpatialLocality`** (`LocalTile { halo_mm: u32 } | SameStorey | AdjacentStorey | GlobalGraph`); в SMT моделируются как UF с линейными границами и при конфликте дают честный статус `CONDITIONAL_SPATIAL_CONFLICT`.

## 4. Реальные пилотные кейсы (`golden-datasets/`, СН РБ и СП РФ)

1. **Радиатор под окном (реальные нормы!):** **СН 4.02.03-2019 п. 6.4.5** и **СП 60.13330.2020 п. 6.4.4** — длина отопительного прибора ≥ **75%** ширины проёма для больниц/ДДУ/школ и ≥ **50%** для жилых/общественных зданий (в СП 60 при высоте окна > 1,5 м).
2. **Таблицы со сносками и «Н.Н.»/«–»:** **СН 2.02.05-2020 Табл. 1 и Табл. Е.1** (степень огнестойкости `DerivedProperty`, сноска `1)`, объединение площадей), **СП 2.13130.2020 Табл. 6.8 + п. 6.7.2** (модификатор АУПТ `×2`) и **СП 1.13130.2020 Табл. 16** (реальная ошибка немонотонности `120 → 95 → 80 → 85`).
3. **Пространственный запрет и зазоры:** регулирующая арматура вне 3D-объёма электрощитовой; минимальные зазоры инженерных сетей с гибридным фильтром стыков и запретом транзита.
4. **Безбарьерная среда и эвакуация:** **СН 3.02.12-2020 / СП 59.13330** (разворот Ø 1,5 м, пандусы), **СП 1.13130 п. 4.2.16 и п. 4.3.3** (рассредоточенность выходов $1.5\sqrt{P}$ и вычет открытого дверного полотна).
5. **Формальные конфликты и битые ТНПА:** 2-этапный AE-SMT конфликт `MUST` vs `MUST`/`MUST_NOT` с `PROVEN_CONFLICT` и контрпримером + реальный цикл отменённых ссылок РБ (`СН 2.02.05 → СТБ 1961 → отменённый ТКП 45-2.02-142`).
