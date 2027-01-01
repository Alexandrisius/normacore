# `normacore-api`

Тонкий HTTP Control Plane на Rust (`Axum` + `SQLx` PostgreSQL 18/pgvector + `utoipa` OpenAPI). Отвечает за REST `/api/v1`, ChangeSet → Review → Publish и постановку тяжёлых задач в транзакционную очередь для `normacore-worker`.
