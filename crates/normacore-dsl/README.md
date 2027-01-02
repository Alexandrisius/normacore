# `normacore-dsl`

Единственный SSOT для формальных нормативных правил и `SmartTables v3` (инварианты I6, I8, I9; спецификация [`docs/specs/rule-dsl-v2.md`](../../docs/specs/rule-dsl-v2.md)). Зависит строго от `normacore-core` (0 `unsafe`, 0 `f64`, 0 циклов/рекурсии в `Core IR`).

## Модули

- **`ir` (`limits`, `types`, `scope`, `selector`, `expr`, `expr_raw`, `table`, `table_checks`, `table_validate`, `rule`):**
  - Типизированный `Core IR` (`RulePackageIr`, `RuleIr`, `RuleHeader`, `DerivedPropertyDef`, `Expr`, `SmartTable`, `AlternativeCompliance`, `RegulatoryScope`, `RuleSelector`, `SelectorPredicate`);
  - Линейная $O(N)$ однопроходная валидирующая Fail-Closed десериализация для всех корневых и составных типов IR (`RulePackageIr`, `RuleIr`, `RuleHeader`, `RuleSelector`, `SelectorPredicate`, `Expr`, `SmartTable`, `LiteralValue` и слоёв областей — без утечки `Raw*` в JSON Schema), итеративный `Drop` без stack overflow, ограниченный приём JSON (`from_json_slice_bounded`), проверка идентификаторов/текстовых полей и строгие `DoS`-лимиты (`limits.rs`);
  - Soundness-проверка `RuleSelector::is_pushdown_safe` и `RuleIr::is_pushdown_safe` / `is_pushdown_safe_with_set` для безопасного `RoaringBitmap` pushdown в `normacore-engine`.
- **`scope` (`inherit`, `stratify`):**
  - 4-уровневое иерархическое наследование `Scope Inheritance` (`Document → Chapter → Clause → Rule`, раздельное сужение `facility_scope` / `subject_scope` / `RegulatoryScope`, zero-unpacking `validate_roles`), итеративное извлечение предикатов `extract_selector_predicates` и стратификация Кана `stratify_derived` (слои `1..=64` с ленивым `TableDepCache` на Tarjan SCC).
- **`typecheck` (`checker`, `expr_check`, `profile`):**
  - Статический тайпчекер пакета `typecheck_package`: единая алгебра размерностей СИ (`SI_MUL_RULES` 12 пар, аффинная `Temperature`, `Count`, `Slope`, `Round`, `Sum`, `FireRating`), проверка `OntologyClosure`/`SmartTable`/`DerivedProperties`/`RuleIr`/`document_scope`, поиск циклов таблиц `find_table_cycle` и транзитивный вывод `DecidabilityProfile` через линейный `ProfileCache` с промежуточными вершинами `clause_node` (`infer_rule_profile`).
- **`eval` (`value`, `context`, `ops`, `cmp`, `agg`, `evaluator`, `rule_eval`, `map_context`):**
  - Трёхзначная алгебра `K_3 + Err` (`EvalVal<T>`, `eval_not`, `eval_and`, `eval_or`, `eval_implies`), тождественная `DRT-Full` (`Rust VM == Z3`);
  - Сквозной `EvalBudget` и контроль битности `BigRational`, трейт `EvalContext` (вкл. 6-статусный `eval_cross_ref`), оценщик выражений `evaluate_expr` / `evaluate_expr_with_budget` (вкл. `Aggregate` + `group_by`), 6-шаговый оценщик правил `evaluate_rule` / `evaluate_rule_with_budget` (все 6 `ComplianceStatus`, `AlternativeCompliance`, `WaivedBySubstantiation`) и in-memory `MapEvalContext` (вкл. послойный `evaluate_derived_layers`).
- **`schema` (`schema.rs`):**
  - Детерминированная генерация корневой `JSON Schema` (`schemars 1.x`) для `RulePackageIr` (`core_ir_json_schema`, `core_ir_json_schema_pretty`), синхронизированная с [`contracts/core-ir.schema.json`](../../contracts/core-ir.schema.json) без утечек внутренних `Raw*` DTO.
- **`syntax` (`ast`, `units`, `lexer`, `expr_parser`, `parser`, `lower`, `formatter`, `cnl`):**
  - Текстовый `Rule DSL` (`.ncdsl`) на `winnow 1.0`: Fail-Closed парсер (`parse_dsl`, DoS-лимиты глубины/узлов/размера), компилятор `lower_package` / `compile_dsl` (резолвинг `OntologyGraph`, 4-уровневый `Scope Inheritance`, sound `RuleSelector`, `stratify_derived`, `infer_rule_profile`, `typecheck_package`), идемпотентный канонический форматировщик (`format_dsl`) и детерминированный перевод в контролируемый русский язык (`to_cnl_ru`, `rule_to_cnl_ru`, `expr_to_cnl_ru`).
- **`tables` (`eval`, `cell_eval`, `interp`, `modifiers`, `axis_ops`):**
  - Движок `SmartTables v3` (`evaluate_table`, `evaluate_table_with_budget`): проверка 5 видов `TableDomain` (вкл. zero-alloc `[u64; 8]` для `OntologyScope`), `ExactMatch`, 1D и 2D интерполяция (`Simplicial(Main | Anti)` в `QF_LRA`, `Bilinear` в `QF_NRA`), 6 `CellValue` и модификаторы (`Cumulative`, ленивый `FirstMatch`, `BestOf` с транзитивным `DimGroup`).
