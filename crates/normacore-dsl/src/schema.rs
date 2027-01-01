//! Генерация `JSON Schema` (`schemars 1.x`) для корневого пакета `Core IR` (`RulePackageIr`).

use schemars::Schema;

use crate::ir::RulePackageIr;

/// Генерирует корневую `JSON Schema` для пакета правил `RulePackageIr` (`contracts/core-ir.schema.json`).
#[must_use]
pub fn core_ir_json_schema() -> Schema {
    schemars::schema_for!(RulePackageIr)
}

/// Сериализует `JSON Schema` пакета `RulePackageIr` в форматированную строку JSON с LF и завершающим `\n`.
pub fn core_ir_json_schema_pretty() -> Result<String, serde_json::Error> {
    let mut json = serde_json::to_string_pretty(&core_ir_json_schema())?;
    json.push('\n');
    Ok(json)
}
