# Контракты NormaCore (`contracts/`)

Единая точка обмена между Rust-бэкендом, воркером и React-фронтендом (инвариант I2):
- `openapi.json` — генерируется автоматически из Rust (`normacore-api` + `utoipa`), вручную не редактируется.
- `core-ir.schema.json` — JSON Schema типизированного Rule Core IR (экспортируется из `normacore-dsl`).
- `snapshot-format.md` — версия и схема канонического бинарного снапшота (`Arrow/Parquet` + `rkyv`).
