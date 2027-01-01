# `normacore-geo`

Геометрическое ядро на `f64` с `federation_origin: DVec3` (инвариант I8, ADR-0002): пошардовый ingest (`ifc-lite-core`/`geometry`, `IfcRelAggregates`, контроль `budget::tripped()`), Tier A (`Cylinder`/`Cuboid` без вырезов) + 100% safe поэлементный `BlasStore` (`le_bytes`+`zstd`+`pread` адаптивный LRU) + `TLAS` (`glamx::DPose3`), `rstar`, `parry3d-f64`, GWN полого `TriMesh`, `ClashMatrix`, 6 Solibri-ядер и эвакуация СН/СП (2.5D CDT + `polyanya` + адаптер `rerecast 1.0` + `MacroTopologyGraph`).
