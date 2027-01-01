# Карта крейтов и граф зависимостей (DAG, инвариант I3)

Каждый крейт в `crates/` имеет ровно одну зону ответственности. Зависимости строго однонаправленные (сверху вниз):

```text
normacore-api     normacore-worker
      \                 /
       +-------+-------+
               |
   +-----------+-----------+-----------+
   |           |           |           |
normacore-ai  normacore-formal  normacore-engine
   |           |           |     /     |
   |           +-----+-----+    /      |
   |                 |         /       |
   |          normacore-dsl   /   normacore-geo
   |                 |       /         |
   +-----------------+------+----------+
                     |
              normacore-core
```

## Зоны ответственности крейтов

| Крейт | Отвечает за | Зависит от |
|---|---|---|
| `normacore-core` | Идентификаторы, доменные ошибки, физические величины и единицы СИ (`Decimal`), корни Upper Ontology, базовые типы ChangeSet | *(только std / базовые крейты)* |
| `normacore-dsl` | AST и **Typed Core IR** правил, деонтика, SmartTables (диапазоны, 1D/2D интерполяция), парсер, тайпчекер, классификация разрешимости | `normacore-core` |
| `normacore-geo` | Федерация (`ModelFederation`/`ModelShard`), 3-уровневый снапшот (Analytic + chunked BLAS `rkyv` 64-bit `pread` LRU + TLAS, `f64`, `federation_origin`), пошардовый `ifc-lite` + `IfcConvert`, `rstar`, `parry3d-f64`, GWN, поэтажный `rerecast`/`polyanya`, `MacroTopologyGraph` | `normacore-core` |
| `normacore-engine` | Компиляция Core IR в байткод, Sparse Typed CSC (`RoaringBitmap` + `ScaledI64` + Parquet), `RuleSelector` pushdown, `ClashMatrix`, `Tile+Halo` планировщик, детерминированный `rayon`, `StreamingResultSink`, 3D Evidence, BCF | `normacore-core`, `normacore-dsl`, `normacore-geo` |
| `normacore-formal` | Трансляция Core IR → SMT-LIB2, тёплый пул `z3`/`cvc5`, ReMUS/MARCO (MUS/MCS + контрпримеры), геометрический верификатор таблиц, `ascent` Datalog графа ссылок, Differential Testing | `normacore-core`, `normacore-dsl`, `normacore-engine` *(только в dev-dependencies для DRT)* |
| `normacore-ai` | Парсинг DOCX XML и VLM PDF, дерево пунктов и граф ссылок, Staging T-Box + Deduplication Gate, генерация Rule DSL, кросс-модельная верификация, ONNX Decision Models (`ort`/`bosk`) | `normacore-core`, `normacore-dsl`, `normacore-formal` |
| `normacore-api` | HTTP REST API (`Axum`), `SQLx` репозитории PG18/pgvector, `utoipa` OpenAPI, постановка фоновых задач в транзакционную очередь | `normacore-core`, `normacore-dsl` |
| `normacore-worker` | Долгоживущий изолированный исполнитель тяжёлых задач (IFC-ingest, прогон 100K правил, Z3-аудит корпуса норм, пакетная AI-оцифровка) | все библиотечные крейты |
