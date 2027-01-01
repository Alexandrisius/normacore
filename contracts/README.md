# Машиночитаемые контракты NormaCore (`contracts/`, инварианты I2 и I4)

Единственный источник машиночитаемых схем, генерируемых из Rust-типов на этапе сборки/тестов (Compile-time End-to-End контракты):

- `core-ir.schema.json` — JSON Schema для Typed Core IR, `SmartTables v3`, `DerivedProperties` и `RegulatoryScope` (генерируется из `normacore-dsl`, Issue `#4`).
- `openapi.json` — спецификация HTTP REST API `/api/v1` (генерируется через `utoipa` из `normacore-api`, Issue `#9`).
- `mcp-tools.schema.json` — схема инструментов `normacore-mcp` (`rmcp 3.x`, Issue `#8`).
