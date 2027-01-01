# `normacore-core`

Базовый крейт нижнего уровня (корень DAG инварианта I3, 0 внутренних зависимостей, без `ascent` и DL-ризонеров).

## Модули

- **`ids`:** плотные `u32`/`u16` идентификаторы мега-BIM (`ClassId`, `RoleId`, `PropId`, `RelationId`, `ShardId`, `EntityId`, `StringId`, `GlobalEntityKey`) и федерация моделей `ModelFederation`/`ModelShard` с единым `federation_origin: glam::DVec3` (`f64`, Fail-Closed).
- **`status` и `date`:** 6 канонических статусов `ComplianceStatus`, `ComplianceVerdict` с `SubstantiationRef` (ФЗ-384/ФЗ-653), `DeonticModality`, `GeometryQuality` (Fail-Closed) и валидированная календарная дата `NormDate` (без `chrono`).
- **`math` (`ExactRational`, `RoundMode`, `ScaledI64`, `ColumnScale`):** точная рациональная арифметика (`i128/NonZeroI128` + автоматический fallback `BigRational`, 0 `f64`, 0 паник на `i128::MIN`, канонический SMT-LIB2 `Real`), 4 режима явного округления и 8-байтное компактное хранение `ScaledI64` (`value = raw * 10^scale`) + `ScaledColumnValue::Overflow`.
- **`units`:** 24 физические размерности СИ (`PhysicalQuantity`), строительные единицы (`UnitOfMeasure`) и точная рациональная аффинная конвертация (`convert_exact`, вкл. `°C ↔ K ↔ °F` и линейный `TemperatureDelta`).
- **`context`:** контекст проекта (`ProjectContextData`) и площадки (`SiteContextData`) строго без `f64`.
- **`ontology`:** замороженная Upper Ontology (42 корня классов, 10 базовых ролей, встроенные `DisjointWith`, 11 стандартных `StandardProps`), полииерархия DAG, `MeasurementMethod` против омонимов, non-cascading `soft_delete_class` (`Orphan` + переназначение `is_primary`), детерминированное diamond-наследование с детекцией конфликтов и предвычисленное `OntologyClosure` на `RoaringBitmap`.
- **`axioms`:** двухслойная библиотека аксиом $C_{\text{hard}}(x)$ и $C_{\text{plausible}}(x)$ (`AxiomLibrary`) со строгой логикой `K_3 + Err` (`Satisfied | Violated | MissingProperty | TypeError`, Fail-Closed) для фильтрации вырожденных контрпримеров Z3.
