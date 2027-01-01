---
name: geo-3d-robustness
description: "Робастная 3D-геометрия Solibri-класса в normacore-geo (f64, federation_origin, Fail-Closed): TLAS/BLAS + AnalyticPrimitives, пошардовый ifc-lite ingest, GWN на дырявых мешах, нарезка длинных AABB в rstar, поэтажный rerecast + MacroTopologyGraph и SO(3) proptest."
---

# Робастная 3D-геометрия Solibri-класса (`normacore-geo`)

Вся математика опирается на `docs/specs/geo-algebra-solibri.md` и `docs/architecture/adr/0002-mega-bim-federation-and-out-of-core.md`. Главные враги — потеря точности на госкоординатах, OOM на 1M элементов, дырявые IFC-меши и тихий ложный `PASS`.

## 1. Точность `f64`, федерация и Fail-Closed (I8)

- **Единый `federation_origin: DVec3`:** все 15–30 IFC-шардов сдвигаются к одному origin федерации ДО построения геометрии. Запрещено хранить разные `model_origin` у шардов одной федерации без приведения.
- **Скрытый `f32` в `ifc-lite`:** `ifc-lite` выдаёт `Mesh.positions` в `f32` с локальным RTC-origin. Обязательно переводи вершины в `f64` со сдвигом к `federation_origin`, а для `IfcExtrudedAreaSolid` / `IfcSweptDiskSolid` извлекай аналитику напрямую в `f64`.
- **Fail-Closed:** `NaN`, `Inf`, вырожденный треугольник (`area < ε`), сингулярная матрица (`|det| < ε`), невалидный NURBS без успешного `IfcConvert` → `GeometryQuality::Failed` → вердикт **`Indeterminate`** (никогда `PASS` и никогда `unwrap()`).
- **Предикаты без хрупких `eps`-хаков:** используй адаптивные предикаты (`robust` / Shewchuk) для 2D/3D ориентации и явный `enum` состояний (`Inside | PartialOverlap | Boundary | Outside`), а не разбросанные `d < 1e-6`.

## 2. Масштаб 1–3M элементов: TLAS/BLAS, R-tree, `rerecast`

- **Трёхуровневое представление геометрии без потери точности (0% «фасетизации как в Navisworks»):**
  1. `AnalyticPrimitive` (`Capsule`/`Cylinder`, `OBB`, `ExtrudedPoly2D` в `f64`) напрямую из STEP-параметров IFC — 0,000 мм ошибки хорды (в отличие от дефолтных 24 сегментов в `ifc-lite`, дающих до 4 мм ошибки на трубе Ø 1000 мм).
  2. `BlasStore` — субмиллиметровые (`chord_deflection ≤ 0.5 мм` через `ifc-lite` High/Highest или `IfcConvert --kernel opencascade --mesher-linear-deflection 5e-4`) дедуплицированные шаблоны без потери треугольников, чанки ≤ 256 МБ, **адаптивный `MemoryBudget` LRU-кэш** `parry3d-f64::TriMesh` (на 64 ГБ хосте держит модель горячей в RAM; на 16 ГБ — свопит с NVMe).
  3. `TlasTable` — плотный массив инстансов (~128B/шт.); дистанции считаются `parry3d_f64::query::distance(&iso1, &*blas1, &iso2, &*blas2)`. При попадании криволинейного `TriMesh` в «серую зону» `|d - threshold| ≤ 2 * chord_deflection` — уточнение (высокая тесселяция / OCCT B-Rep) без ложного вердикта.
- **Матрица проверок (`ClashMatrix` / `SelectionSet A × SelectionSet B`):** коллизии и расстояния всегда фильтруются по `RoaringBitmap`-наборам дисциплин/разделов/этажей (как в Solibri/Navisworks), а не перебором «все × все».
- **Длинные 1D-элементы в `rstar`:** стояки/магистрали длиной > 10 м **нарезай на сегменты AABB** при загрузке через `RTree::bulk_load` (все сегменты ссылаются на один `EntityId`), иначе гигантский AABB разрушит дерево с $O(\log N)$ до $O(N)$.
- **Топологический фильтр стыков:** в проверках расстояний и коллизий автоматически исключай штатные соединения одной ветки (`IfcRelConnectsPorts` / общие узлы в `MacroTopologyGraph`).
- **Поэтажный и потайловый `rerecast`:**
  - Никогда не строй единый `Heightfield` на 40 этажей целиком (OOM 20+ ГБ) и всегда проверяй, что размер сетки тайла `< u16::MAX` (в `rerecast` есть молчаливое усечение `width as u16`!).
  - Подавай в `rerecast` **только архитектурные проходимые/преграждающие классы** (полы, стены, двери, лестницы, колонны — 0 труб/кабелей).
  - Сшивай этажи через порталы лестниц/лифтов/дверей в резидентный **`MacroTopologyGraph` (`petgraph`)**.

## 3. Грязные меши (GWN) и обязательные `proptest`-инварианты

- **Containment без `contains_point` на дырявых мешах:** применяй 2.5D-призму (где применимо) + **Generalized Winding Number (`f64`, формула Van Oosterom–Strackee)** с защитой от вырожденных треугольников и точкой на грани (`Boundary`).
- **Обязательные свойства в тестах (`proptest`):**
  1. **SO(3)-инвариантность:** случайный поворот всей сцены даёт те же расстояния и вердикты (`|Δ| < 1e-6` м).
  2. **Госкоординаты:** перенос на `(500_000.0, 6_000_000.0, 150.0)` сохраняет точность.
  3. **Грязная геометрия:** вывернутые нормали и микрощели не ломают GWN; сломанный меш даёт `Indeterminate`.
  4. **Масштаб:** тест 40-этажной синтетической башни в `rerecast` (пик < 512 МБ RAM) + бенчмарк на 1 000 000 инстансов.

## Gotchas
- **[rerecast]** `Heightfield` использует `width: u16` / `height: u16` с молчаливым кастом при переполнении → обязательный тайлинг и assert `tile_cells < u16::MAX` до сборки.
- **[ifc-lite]** `DenseEntityIndex` ограничен `u32` (файлы > 4 ГБ) → инжестить федерацию строго по 1 `ModelShard` за раз.
