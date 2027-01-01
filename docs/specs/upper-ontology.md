# Спецификация Upper Ontology и Staging Gate (черновик Фазы 0)

> Цель: позволить ИИ-агенту автономно растить чистую отрасленезависимую T-Box онтологию по мере чтения норм, **исключив «эффект КСИ №2»** (взрыв дубликатов и смешение ролей).

## 1. Разделение транспорта и семантики

- **Входные форматы (IFC 4.3, Revit/Renga JSON, таблицы спецификаций)** — только *транспортный слой* (геометрия + сырые атрибуты + внешние коды КСИ/МГЭ/bSDD как признаки).
- **T-Box онтология NormaCore** — чистая абстрактная модель понятий норм (с внутренним стабильным `id` + опциональными `external_uris[]` для связи с IFC/bSDD/КСИ, без глобальной уникальности отображаемого имени для омонимов).

## 2. Замороженный каркас Upper Ontology (~30–50 неизменяемых корней)

Любой концепт, предлагаемый ИИ-агентом, **обязан** укорениться в одном из неизменяемых корней:

1. **Физические и пространственные сущности (`PhysicalEntity`):**
   - Макроструктура: `Site`, `Facility` (`Building`, `Structure`), `Level` (`Storey`), `Space`, `Zone`.
   - Элементы: `EnvelopeElement` (`Wall`, `Slab`, `Roof`, `Opening`, `Door`, `Window`), `StructuralElement` (`Column`, `Beam`, `Foundation`), `CirculationElement` (`Stair`, `Ramp`, `Railing`), `DistributionElement` (`Pipe`, `Duct`, `Cable`, `Valve`, `Terminal`, `Equipment`), `Material`, `Layer`.
   - *(Для других отраслей подключается отдельный доменный профиль корней, не меняя движок.)*
2. **Нормативные роли и фасеты (`RegulatoryRole` — строго ОТДЕЛЬНО от физики!):**
   - Один физический элемент (`Wall`) может одновременно нести роли `External`, `LoadBearing`, `FireBarrier(Type1)`, `AcousticPartition` без создания комбинаторных подклассов.
   - Примеры ролей помещений: `EscapeRoute`, `ElectricalSwitchgearRoom`, `WetRoom`, `FireCompartment`.
3. **Типизированные свойства (`PropertyDefinition`):**
   - Типы: `Scalar` (`Decimal` с обязательным `PhysicalQuantity` и базовой единицей СИ, `Bool`, `Enum`, `String`, `Date`), `Range`, `Array`, `Struct` (многослойные конструкции, композитная огнестойкость `R/E/I/W/S`).
   - **Запрет модальности в свойствах:** свойство называется `clear_width`, а не `min_required_clear_width` (модальность живёт строго в Rule DSL).
4. **Типизированные связи (`RelationDefinition`):**
   - Обязательны `domain_scope` и `range_scope`, кардинальность, обратная связь (`inverse`) и опциональные атрибуты на ребре (`distance`, `order`, `contact_area`).
5. **Библиотека аксиом онтологии $C(x)$ (для Z3):**
   - Физические границы (`area > 0`, `height > 0`), взаимоисключаемость ролей (`disjoint`), структурные импликации (`basement => floor_index < 0`) — не дают SMT-солверу генерировать невозможные контрпримеры.

## 3. Защита чистоты: Staging & Deduplication Gate

Агент **не имеет права прямой записи в живой T-Box**. Поток обработки каждого нового термина из нормы:
1. **Retrieval-First (с немедленной реиндексацией Staging):** прогон через Bi-Encoder + Cross-Encoder внутри того же типа (`PhysicalEntity` / `RegulatoryRole` / `Property` / `Relation`).
2. **Трёхзонное решение:**
   - `score ≥ 0.85` → не создавать новый класс; привязаться к существующему и предложить новый синоним (`alt_label`).
   - `0.60 ≤ score < 0.85` → карточка конфликта в **Staging Review Queue** для быстрого решения методолога (`exactMatch` / `narrower` / `broader` / `new`).
   - `score < 0.60` → кандидат в Staging под корнем Upper Ontology с обязательной цитатой `source_span`.
3. **Автоматический Pitfall Gate до публикации ChangeSet:** проверка циклов наследования, `domain/range`, размерностей единиц, взаимоисключающих аксиом и запрет «классов-обёрток» без атрибутов и правил.
