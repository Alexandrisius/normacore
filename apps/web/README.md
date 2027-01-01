# `apps/web` — Компактный Web UI NormaCore

Инициализируется на Фазе 4 после стабилизации ядра и генерации `contracts/openapi.json` (инварианты I2 и I4):
- Стек: React 19, Vite, TypeScript strict, Tailwind 4, shadcn/ui, TanStack Query, `@hey-api/openapi-ts`, `@ifc-lite/wasm`.
- 4 целевых экрана: (1) Конвейер оцифровки и Review ~15%, (2) Аудитор противоречий норм (MUS + контрпримеры), (3) Онтология и Staging, (4) Проверка BIM-проекта + 3D-подсветка нарушений и экспорт BCF.
