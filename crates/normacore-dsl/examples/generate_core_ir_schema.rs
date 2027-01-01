//! Утилита воспроизводимой генерации `contracts/core-ir.schema.json` из `RulePackageIr`.

use std::fs;
use std::path::PathBuf;

/// Точка входа генератора `contracts/core-ir.schema.json` (запись строго с LF).
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out_path = manifest_dir
        .join("..")
        .join("..")
        .join("contracts")
        .join("core-ir.schema.json");
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = normacore_dsl::core_ir_json_schema_pretty()?;
    fs::write(&out_path, json.as_bytes())?;
    Ok(())
}
