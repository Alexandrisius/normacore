//! Изолированный compute/geo/formal/AI воркер `normacore-worker`.
//! Выполняет тяжёлые фоновые задачи (IFC-ingest, прогон 100K правил, Z3-аудит, AI-оцифровка),
//! не нагружая HTTP API.

use normacore_ai::classify_dedup_score;

/// Точка входа фонового воркера `normacore-worker`.
fn main() {
    let gate_sample = classify_dedup_score(0.90);
    println!("normacore-worker готов (каркас Фазы 0, проверка Staging Gate: {gate_sample:?})");
}
