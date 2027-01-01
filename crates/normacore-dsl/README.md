# `normacore-dsl`

Единственный SSOT для формальных нормативных правил и `SmartTables v3` (инварианты I6, I8, I9; спецификация [`docs/specs/rule-dsl-v2.md`](../../docs/specs/rule-dsl-v2.md)). Зависит строго от `normacore-core` (0 `unsafe`, 0 `f64`, 0 циклов/рекурсии в `Core IR`).

## Модули

- **`ir` (`limits`, `types`, `expr`, `expr_raw`, `table`, `table_checks`, `table_validate`):**
  - Типизированный базовый `Core IR` (`Expr`, `SmartTable`, `TableAxis`, `TableDomain`, `CellValue`, `TableModifier`, `RuleHeader`, `DecidabilityProfile`, `LiteralValue`);
  - Линейная $O(N)$ однопроходная валидирующая десериализация (`RawExpr`, `RawSmartTable`), итеративный `Drop` без stack overflow, ограниченный приём JSON (`Expr::from_json_slice_bounded`, `SmartTable::from_json_slice_bounded`), проверка идентификаторов/текстовых полей и строгие `DoS`-лимиты (`limits.rs`).
- **`eval` (`value`, `context`):**
  - Трёхзначная алгебра `K_3 + Err` (`EvalVal<T>`, `eval_not`, `eval_and`, `eval_or`, `eval_implies`), тождественная `DRT-Full` (`Rust VM == Z3`);
  - Скалярные значения рантайма `RuntimeValue` (включая `ExactRational`, `Quantity` СИ и `FireResistanceRating`), бюджет шагов `EvalBudget` против экспоненциального DAG CPU DoS и трейт `EvalContext` для независимой оценки без зависимости на `normacore-engine`/`normacore-geo`.
- **`tables` (`eval`, `cell_eval`, `interp`, `modifiers`, `axis_ops`):**
  - Движок `SmartTables v3` (`evaluate_table` для корневых вызовов, `evaluate_table_with_budget` для рекурсивных): проверка 5 видов `TableDomain` (`RationalRange`, `IntRange`, `EnumSet`, `BoolDomain`, `Ontology` без тихого игнорирования ролей), точный поиск за один проход с пропорциональным `EvalBudget` и детектом `TableGap`/`TableOverlap`, 1D и 2D интерполяция (`Interpolate1D`, `Interpolate2DSimplicial(Main | Anti)` в `QF_LRA`, `Interpolate2DBilinear` в `QF_NRA`) с 1D-вырождением на гранях и диагоналях;
  - Алгебраические ячейки (`Value`, `Range`, `NotRegulated`, `Prohibited`, `Formula`, `CrossRef`) и первоклассные модификаторы-сноски (`Cumulative` строго по `ite_3val`, ленивый `FirstMatch`, `BestOf(Maximize | Minimize)` с запретом `Scale` на аффинной температуре и лимитом битности `BigRational`).
