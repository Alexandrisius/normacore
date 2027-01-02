# `normacore-geo`

Геометрическое и пространственное ядро `NormaCore` для мега-BIM федераций на `f64` с единым `federation_origin: DVec3` (инварианты I1, I3, I8, `ADR-0002`, спецификация [`docs/specs/geo-algebra-solibri.md`](../../docs/specs/geo-algebra-solibri.md)). Зависит строго от `normacore-core` (`unsafe_code = "forbid"`, 0 `rkyv`/`memmap2`, 0 `unwrap`/`expect`/`panic!`, Fail-Closed).

## Реализованные модули

- **`types` и `primitives`:**
  - Базовые идентификаторы (`BlasId`, `SystemId`, `StoreyId`, `TileCoord`), `GeoElementKind`, `ShardCoordMode`, расчёт RTC-сдвига шарда `compute_shard_rtc` (поддержка госкоординат `~10^7` м без потери точности), предикат валидности позы `is_valid_pose` (`is_finite` + нормированный кватернион), `GeoError`, `GeoResult<T>` / `IndeterminateReason`, `MemoryBudget` и защитные `DoS`-лимиты;
  - `Aabb3` (валидирующий `Deserialize`, `split_long_axis` с точными границами без 1 ULP зазора) и аналитические примитивы Tier A `AnalyticPrimitive` (`Cylinder` с плоскими торцами вдоль локальной оси `Y`, `Cuboid`) с точным `world_aabb`, проверкой принадлежности и расстоянием до поверхности в `f64`.
- **`model` и `ingest_types`:**
  - Геометрические контракты `BlasMesh` (`try_from_parts`, `parry3d_f64::shape::TriMesh`), `TlasPartKind` / `TlasPart` / `TlasEntry` (валидирующий `Deserialize` и `validate()`), источники доуточнения Tier C (`AnalyticRefineSource`, `RefinedPart`, `BrepRefineRequest`, `ExternalBrepFallback`);
  - Таблица этажей `StoreyTable` (сшивка шардов по ближайшей отметке `±0.15 м`, разбиение оси Z на смежные полуинтервалы, валидирующий `Deserialize`), `PortEndpoint`, `SpaceBoundaryLink`, `DoorFillingLink`, `MacroNode`, `MacroEdge`, `ShardMeta`, `IngestConfig`, `IngestDiagnostics` и `ShardIngestOutput`.
- **`footprint`:**
  - Невыпуклый `2D`-контур `Footprint2D` (приватные поля, автонормализация `outer` CCW / `holes` CW, валидирующий `Deserialize`, лимит `MAX_FOOTPRINT_VERTICES`), проекция треугольного меша `project_trimesh_footprint`, площадь пересечения `overlay_intersection_area` (`FillRule::NonZero`) и `horizontal_footprint_distance` на `i_overlay 9` (`i64`-движок).
- **`gwn`:**
  - Робастный 3D `Generalized Winding Number` по формуле Van Oosterom–Strackee с нормированными векторами, `GwnEval::OnSurface` (`<= 1e-9 м` с BVH-ускорением для `BlasMesh`), квантованная сварка и Union-Find компонент `extract_component_samples`, двусторонняя проверка вложенности `check_hollow_containment` и неотрицательная нижняя оценка объёмной глубины проникновения `volumetric_penetration_lower_bound` для полых `TriMesh` и сквозных коллизий.
- **`blas_codec` и `blas_store`:**
  - 100% safe бинарный little-endian кодек `NCBL`/`NCIX` (нормализация `-0.0 -> +0.0`, `XxHash3_64` / `XxHash3_128`, потоковая защита от `zstd`-бомб с `window_log_max(26)` и ограниченным буфером, лимиты индекса `MAX_INDEX_BYTES` / `MAX_INDEX_ENTRIES`);
  - 100% safe `BlasStore: Send + Sync` (`InMemory` и `Disk` с ротацией pack-файлов `<= 256 МБ`, ленивым `flush`, атомарной записью `index.ncidx.tmp -> index.ncidx`, проверкой `symlink_metadata` на обычные файлы, адаптивным LRU-кэшем вне замка на I/O и детерминированным освобождением файловых дескрипторов в `Drop` на Unix и Windows).
- **`tlas` и `clash_matrix`:**
  - Плоский `CSR`-буфер `TlasTable` (`append_shard`, `push_entry`, валидация поз и `chord_error_m`) и пространственный индекс `SpatialIndex` на `rstar 0.13::RTree::bulk_load` (нарезка вытянутых элементов `> 10 м`, переиспользуемый `query_aabb_into`, 3D-запросы `query_tile_with_halo` без потери межэтажных элементов);
  - `SelectionSet(RoaringBitmap)` и `ClashMatrix` с симметричным расширением `0.5 * (expansion_m + finish_allowance_m)` для канонического владельца тайла `canonical_owner_tile` и бесдублевого обхода пар.
- **`topology` и `macro_topology`:**
  - `PortTopology` (явные порты, `IfcRelAggregates`, батчевый `push_shard_topology` + `finalize_endpoint_index`, `rstar::RTree` fallback-стыковка с защитой от клик `MAX_PORT_NEIGHBORS_PER_ENDPOINT` и лимитом `MAX_PORT_ENDPOINTS`, `BFS` `is_connected_to_any`);
  - `MacroTopologyGraph` (`petgraph::StableGraph`, `O(1)` дедупликация рёбер, пространственно-фильтрованное `populate_from_boundaries` через локальный `RTree`, полувеса на полурёбрах `StairConnection` и ориентационно-корректный расчёт `door_width_m`).
