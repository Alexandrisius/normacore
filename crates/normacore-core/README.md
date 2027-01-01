# `normacore-core`

Базовый крейт нижнего уровня (корень DAG инварианта I3, 0 внутренних зависимостей, без `ascent` и DL-ризонеров).

## Модули

- **`ids`:** плотные `u32`/`u16` идентификаторы мега-BIM (`ClassId`, `RoleId`, `PropId`, `RelationId`, `ShardId`, `EntityId`, `StringId`, `GlobalEntityKey`) и федерация моделей `ModelFederation`/`ModelShard` с единым `federation_origin: glam::DVec3` (`f64`, Fail-Closed).
- **`status` и `date`:** 6 канонических статусов `ComplianceStatus`, `ComplianceVerdict` с `SubstantiationRef` (ФЗ-384/ФЗ-653), `DeonticModality`, `GeometryQuality` (Fail-Closed) и валидированная календарная дата `NormDate` (без `chrono`).
- **`math` (`ExactRational`, `RoundMode`, `ScaledI64`, `ColumnScale`):** точная рациональная арифметика (`i128/NonZeroI128` + автоматический fallback `BigRational`, 0 `f64`, 0 паник на `i128::MIN`, канонический SMT-LIB2 `Real`), 4 режима явного округления и 8-байтное компактное хранение `ScaledI64` (`value = raw * 10^scale`) + `ScaledColumnValue::Overflow`.
- **`units`:** 24 физические размерности СИ (`PhysicalQuantity`), строительные единицы (`UnitOfMeasure`) и точная рациональная аффинная конвертация (`convert_exact`, вкл. `°C ↔ K ↔ °F` и линейный `TemperatureDelta`).
- **`context`:** контекст проекта (`ProjectContextData`) и площадки (`SiteContextData`) строго без `f64`.
- **`ontology`:**
  - `roots`, `seed` — замороженный каркас Upper Ontology (42 корня классов, 10 базовых ролей `RegulatoryRole`, 42 пары `DisjointWith`, `11 + 1` стандартных свойств с `MeasurementMethod` и `JurisdictionProfile`);
  - `types`, `relation`, `graph`, `error`, `closure`, `inheritance` — полииерархия DAG, `PropertyType::FireRating` и покомпонентное сравнение `FireResistanceRating::meets`, типизированные связи `Cardinality`/`RelationDefinition`, защита от циклов и `FrozenRoot`, non-cascading `soft_delete_class` (`Orphan` + переназначение `is_primary`), детерминированное diamond-наследование с монотонным `required` (LSP) и `OntologyClosure` на `RoaringBitmap`;
  - `tarjan`, `disjoint_checks`, `validator`, `pitfalls`, `local_checks`, `diamond_checks`, `value_checks` — **Closed-World T-Box Structural & Disjointness Validator (< 200 мс на 100 000 классов)**: итеративный Tarjan SCC, конденсация `equivalent_to`, `DisjointWith` через zero-alloc `is_disjoint` + корневые точки с минимальным BFS-трассом, `Transitive Reduction`, линейный Fail-Closed поиск ромбовидных конфликтов свойств, кэшированная проверка типов и значений, омонимы `MeasurementMethod`, модальность в именах свойств, «классы-обёртки», симметрия `inverse`;
  - `export_turtle`, `export_jsonld`, `jsonld_schema` — детерминированный экспорт **OWL 2 (Turtle / JSON-LD 1.1)** и **SKOS (Turtle)** + lossless round-trip импорт OWL 2 JSON-LD.
- **`axioms`:** двухслойная библиотека аксиом $C_{\text{hard}}(x)$ и $C_{\text{plausible}}(x)$ (`AxiomLibrary`) со строгой логикой `K_3 + Err` (`Satisfied | Violated | MissingProperty | TypeError`, Fail-Closed) для фильтрации вырожденных контрпримеров Z3.
