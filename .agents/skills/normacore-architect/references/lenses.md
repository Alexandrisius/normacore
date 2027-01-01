# 5 инженерных линз закалки техплана NormaCore

Прогоняй только применимые к задаче линзы. «Чисто: что проверено» или «Не применимо» — валидный ответ; выдумывать замечания для объёма запрещено.

## Линза 1. Численная и 3D-геометрическая робастность (I8)
- Есть ли скрытый `f32` (включая входные `Mesh.positions` и per-element `Mesh::origin` в `ifc-lite-geometry`) до сдвига на единый `federation_origin: DVec3`?
- Закрыты ли ловушки грязных IFC (`IfcRelAggregates`, `process_element_with_voids_parts`, гибридный фильтр портов, дренаж `take_csg_failures()`/`take_budget_refusal_report()`, двусторонний `|GWN|` полого `TriMesh`, `Cylinder` вместо `Capsule`, Fail-Closed `Indeterminate`)?
- Запланированы ли `proptest` на SO(3)-вращение, госкоординаты `(500_000, 6_000_000, 150)` и «серую зону» хорды?

## Линза 2. Масштаб мега-BIM и память (ADR-0002)
- Выдержит ли дизайн **1–3M элементов, 50–100M параметров и 100K правил** (поэлементный safe `BlasStore` без `rkyv`/`unsafe`, адаптивный `MemoryBudget` LRU, Sparse Typed CSC + sound `RoaringBitmap` pushdown `matches(P) | !present(p)`, `ClashMatrix`, нарезка длинных AABB в `rstar`, `StreamingResultSink`)?
- Соблюдается ли запрет хранения A-Box (элементы, параметры, `COMPLIANT`) в PostgreSQL 18?
- Сохраняется ли `unsafe_code = "forbid"` во всех крейтах?

## Линза 3. Формальная разрешимость и эквивалентность `Rust VM == Z3` (I6, I9)
- Исключены ли циклы, рекурсия, `f64`, скрытые округления и односторонняя подмена формул 2D-интерполяции в SMT?
- Согласованы ли `ExactRational` == `Z3 Real`, 3-значная логика выражений (`Ok | Missing | Err`) и 6 статусов вердикта (`NOT_APPLICABLE`, `HUMAN_REQUIRED` на уровне правила)?
- Учтены ли `ascent` приоритеты **ДО** Z3, 2-этапная схема $\exists x\forall y$ (без `Z3 qe` на UF) и честная градация `PROVEN_CONFLICT` vs `CONDITIONAL_SPATIAL_CONFLICT`?

## Линза 4. Контракты, DAG крейтов и лицензии (I2, I3, I12)
- Нет ли циклов в `docs/architecture/modules.md` (вкл. `normacore-mcp` на верхнем уровне и отсутствие prod-зависимости `formal → engine`)?
- Совместимы ли все новые крейты с Apache-2.0 (`deny.toml` / `cargo-deny`) и MSRV `1.92`?
- Защищены ли приватные данные (`local-data/`, реальные IFC/PDF) от попадания в тесты и git?

## Линза 5. Eval-First и параллельная исполнимость (I4)
- Заложены ли реальные кейсы СН РБ / СП РФ (со сносками, `Н.Н.`/`–`, грязными IFC) и `proptest`/Criterion-бенчмарки до реализации?
- При параллельных `self`-субагентах: заморожены ли общие типы заранее и строго ли не пересекаются файлы писателей?
