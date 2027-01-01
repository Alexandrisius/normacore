//! HTTP Control Plane API (`Axum` + `SQLx` PG18 + `utoipa` `OpenAPI`).
//! Стартовый каркас Фазы 0 — расширяется в Фазе 4 после фиксации ядра.

use normacore_core::ComplianceStatus;

/// Точка входа сервера `normacore-api`.
fn main() {
    let default_status = ComplianceStatus::Compliant;
    println!("normacore-api готов (каркас Фазы 0, базовый статус: {default_status:?})");
}
