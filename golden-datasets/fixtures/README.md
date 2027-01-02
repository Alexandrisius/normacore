# Синтетические `IFC4`-фикстуры (`golden-datasets/fixtures/`)

Публичный каталог минимальных синтетических моделей `IFC4` (`ISO-10303-21`) для открытых тестов инжеста, 3D-геометрии и топологии `normacore-geo` (инварианты `I4`, `I8`, `I12`).

> **Лицензионный инвариант (I12):** все `.ifc`-файлы в этом каталоге на **100% синтетические** и детерминированно сгенерированы модулем `crates/normacore-geo/src/synthetic.rs` (`normacore-geo::synthetic`). Реальные приватные IFC-проекты заказчиков запрещены в публичном git, хранятся строго в `local-data/` и блокируются стражем `scripts/guard-local-only.mjs`.

## Состав фикстур

| Файл | Генератор | Единицы | Что проверяет |
|---|---|---|---|
| [clean-office-floor.ifc](clean-office-floor.ifc) | `generate_clean_office_floor_ifc(DVec3::ZERO)` | `METRE` + `RADIAN` | Чистый офисный этаж (2 этажа, перегородка с проёмом `IfcRelVoidsElement` и дверью `IfcRelFillsElement`, глухая стена/балка/плита Tier A `Cuboid`, круглая колонна Tier A `Cylinder` высотой `2.9 м` под балкой `Z ∈ [2.9, 3.3]` без коллизии, 2 помещения `IfcSpace` с `INTERNAL`/`EXTERNAL` границами `IfcRelSpaceBoundary`, прямая труба Tier A `Cylinder`, дуговой отвод Tier B + `AnalyticRefineSource::SweptArc`, система `'В1'` и явная стыковка `IfcDistributionPort` (`.PIPE.`, `.DOMESTICCOLDWATER.`) через `IfcRelNests` + `IfcRelConnectsPorts`). |
| [dirty-revit-aggregates.ifc](dirty-revit-aggregates.ifc) | `generate_dirty_revit_aggregates_ifc()` | `MILLI` + `METRE` (`unit_scale = 0.001`) | «Грязные» особенности выгрузок Revit/Renga в миллиметрах: `IfcStair` и `IfcCurtainWall` с `Representation = $` и агрегацией геометрии из `IfcStairFlight`/`IfcMember` (`IfcRelAggregates`), стена `4000 × 200 × 3000 мм` с проёмом `1000 × 400 × 2100 мм` (`IfcRelVoidsElement`), две трубы одной системы `'Т1'` без `IfcRelConnectsPorts` с зазором `5 мм` (`0.005 м`) для геометрического fallback `PortTopology`. |

## Граница покрытия относительно 6 пилотных норм СН/СП

Текущие две фикстуры покрывают базовый геометрический и реляционный конвейер `normacore-geo` (стены, проёмы, двери, плиты, колонны, балки, помещения, лестничные марши, витражи, прямые/дуговые трубы и портовую топологию). Специализированные элементы для расширенных проверок 6 пилотных норм СН/СП — окна и отопительные приборы (`IfcWindow` + `IfcSpaceHeater`), инженерная арматура и трассы (`IfcValve`, `IfcDuctSegment`, `IfcCableCarrierSegment`), а также пандусы (`IfcRamp`) — добавляются в отдельных фикстурах на последующих этапах.

## Поддержание синхронности и кодировка

Файлы в этом каталоге строго закодированы в **7-bit ASCII по `ISO-10303-21 '2;1'`** (переносы строк строго `LF`, кириллица в `\X2\...\X0\`, ноль байтов `>= 0x80`) и побайтно совпадают с выводом функций `generate_clean_office_floor_ifc(DVec3::ZERO)` и `generate_dirty_revit_aggregates_ifc()`. При изменении генератора в `crates/normacore-geo/src/synthetic.rs` фикстуры обновляются атомарно.
