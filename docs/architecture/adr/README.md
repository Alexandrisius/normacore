# Архитектурные решения (ADR)

Значимые технические решения фиксируются в файлах `NNNN-short-title.md` (нумерация с `0001`).

## Шаблон ADR
1. **Статус:** `ACCEPTED` / `PROPOSED` / `SUPERSEDED`
2. **Контекст:** какая проблема решается и какие ограничения действуют.
3. **Решение:** что именно выбрано.
4. **Альтернативы:** что рассматривалось и почему отклонено.
5. **Последствия:** плюсы, риски и что требует дисциплины.

## Индекс
- [0001-rust-monolith-and-clean-slate.md](0001-rust-monolith-and-clean-slate.md) — Чистый старт NormaCore на едином Rust-бэкенде, Typed Core IR (Rust VM + Z3) и открытой модели Apache-2.0.
- [0002-mega-bim-federation-and-out-of-core.md](0002-mega-bim-federation-and-out-of-core.md) — Федерация мега-BIM (1–3M элементов, 50–100M параметров), 3-уровневая точная геометрия без грубой фасетизации, safe `pread` + адаптивный LRU, Sparse Typed CSC, ClashMatrix и граница A-Box вне PG18.
