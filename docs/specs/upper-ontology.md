# Спецификация Upper Ontology, T-Box Validator и Staging Gate

> Цель: позволить ИИ-агенту автономно растить чистую отрасленезависимую T-Box онтологию по мере чтения норм СН/СП/ГОСТ, **исключив «эффект КСИ №2»** и отравление омонимами.

## 1. Разделение транспорта и семантики

- **Входные форматы (IFC 2x3/4/4.3, Revit/Renga/Archicad, buildingSMART IDS 1.0, bSDD, КСИ)** — транспортный и справочный слой.
- **T-Box онтология NormaCore** — чистая абстрактная модель понятий норм с плотными `u32`-ID (`ClassId`, `RoleId`, `PropId`), опциональными `external_uris[]` и без глобальной уникальности отображаемого имени.

## 2. Замороженный каркас Upper Ontology (~40–50 неизменяемых корней)

Любой концепт, предлагаемый ИИ-агентом, **обязан** укорениться в одном из неизменяемых корней:

1. **Контекст проекта и площадки (`ProjectContext`, `SiteContext`):**
   - `ProjectContext`: юрисдикция (`BY | RU | EAEU`), климатический район и параметры А/Б (СН 4.02.03 прил. Г / СП 131.13330), широта (инсоляция), ветровой/снеговой/сейсмический район, стадия, `LifecycleScope` (`NewBuild | Reconstruction | Overhaul`), `regulatory_baseline_date`.
   - `SiteContext`: генплан, соседние здания (со степенями огнестойкости для СН 2.02.05 Табл. 7–8), пожарные проезды и разрывы, затеняющая застройка.
   - `SubstantiationArtifact`: приложенные расчёты пожарного риска (ФЗ-123 ст. 6), СТУ, протоколы испытаний (ГОСТ 30247 / СТБ 1961) для законных отступлений (ФЗ-384 в ред. ФЗ-653).
2. **Физические и пространственные сущности (`PhysicalEntity`):**
   - Макроструктура: `Site`, `Facility` (`Building`, `Structure`), `BuildingSection` (секция), `Level` (`Storey`), `FireCompartment`, `SmokeZone`, `Apartment` (квартира), `Stairwell` (`Л1/Л2/Н1/Н2/Н3`), `Space`, `Zone`, `EngineeringSystem` (`П1/В1/Т1/К1/АУПТ`).
   - Элементы: `EnvelopeElement` (`Wall`, `Slab`, `Roof`, `Opening`, `Door`, `Window`), `StructuralElement` (`Column`, `Beam`, `Foundation`), `CirculationElement` (`Stair`, `Ramp`, `Railing`), `DistributionElement` (`Pipe`, `Duct`, `Cable`, `Valve`, `Terminal`, `Equipment`), `Material`, `MaterialLayerSet`.
3. **Нормативные роли и фасеты (`RegulatoryRole` — строго ОТДЕЛЬНО от физики!):**
   - Один физический элемент (`Wall`) несёт роли `External`, `LoadBearing`, `FireBarrier(Type1)` без комбинаторных подклассов.
   - **Топологический вывод ролей:** `RegulatoryRole` выводятся **детерминированными правилами/Datalog из 3D-графа смежности** (`Wall` между `Stairwell` и `Corridor` → `FireBarrier`, внешняя оболочка → `External`), а не ML по имени семейства!
4. **Типизированные свойства (`PropertyDefinition`) + `MeasurementMethod`:**
   - Типы: `Scalar` (СИ-размерность `PhysicalQuantity`, `Int`, `Bool`, `Enum`, `String`, `Date`), `FireRating` (композитный предел огнестойкости `R/E/I/W/S` с покомпонентным `meets`), `Range`, `Array`, `Struct` (многослойные конструкции).
   - Обязательные дискриминаторы **`MeasurementMethod`** и **`JurisdictionProfile`**: жёстко разделяют омонимы (`clear_width` ≠ `opening_width`, `fire_height_ru_sp1` ≠ `fire_height_by_sn20205` ≠ `ridge_height`, `total_area` ≠ `reduced_area`, `К0–К3` ≠ `С0–С3`).
   - **Запрет модальности в свойствах:** свойство называется `clear_width`, а не `min_required_clear_width`.
5. **Типизированные связи (`RelationDefinition`):**
   - Обязательны `domain_scope`, `range_scope`, кардинальность, обратная связь (`inverse`) и опциональные атрибуты на ребре.
6. **Двухслойная библиотека аксиом $C(x)$ (для Z3):**
   - **$C_{\text{hard}}(x)$** — строгие физические и таксономические аксиомы (`area > 0`, `DisjointWith`, `basement => floor_index < 0`);
   - **$C_{\text{plausible}}(x)$** — профили правдоподобия (`0.5 ≤ area ≤ 100_000`, `1.8 ≤ ceiling_height ≤ 30`, `-10 ≤ floor ≤ 150`) для отделения реальных противоречий от вырожденных моделей Z3.

## 3. Closed-World T-Box Structural & Disjointness Validator (Pitfall Gate)

Вместо несовместимого по стандарту W3C OWL 2 EL (который запрещает `inverse`, кардинальности и единицы СИ) в `normacore-core` работает быстрый **Closed-World T-Box Validator (< 200 мс на 100 000 классов)**:
- поиск циклов наследования/эквивалентности (Tarjan SCC, $O(V+E)$);
- поиск `unsatisfiable classes` по `DisjointWith` через предвычисленные `ancestors: RoaringBitmap` с минимальным трассом-объяснением;
- `transitive reduction` избыточных рёбер и детерминированное diamond-наследование;
- валидация `domain`/`range`, симметрии `inverse`, кардинальностей, размерностей СИ, `MeasurementMethod` и запрет «классов-обёрток» без атрибутов/правил;
- импорт/экспорт в **OWL 2 (Turtle / JSON-LD подмножество DAG + `DisjointClasses`)** и **SKOS** для совместимости с Protégé и bSDD.

## 4. Защита чистоты: Staging Gate с Hard-Conflict Guard (без захардкоженных порогов `0.85/0.60`)

Агент **не имеет права прямой записи в живой T-Box**. Поток обработки нового термина:
1. **Адаптивный Recall (с немедленной реиндексацией Staging):** гибрид BM25/FTS + Bi-Encoder Top-K с перцентильным отсечением внутри того же корня (переносимо между разными ML-провайдерами).
2. **Детерминированный Hard-Conflict Guard (в Rust):** жёстко **запрещает автослияние** при несовпадении корня, `PhysicalQuantity`, `MeasurementMethod`, оппозитных фасетов (`наружн*`/`внутрен*`, `подающ*`/`обратн*`, `приточн*`/`вытяжн*`, `влажн*`/`мокр*`, `в свету`/`проём`) или разных марок/классов (`REI 45` vs `REI 60`, `В1` vs `Т1`, `К0–К3` vs `С0–С3`).
3. **Typed Adjudication:** Cross-Encoder + классификация отношения (`exactMatch | narrower | broader | disjoint | new`); автопривязка разрешена только после прохождения Hard-Conflict Guard, спорные пары уходят в **Staging Review Queue**. Перед публикацией ChangeSet — обязательный прогон **T-Box Validator**.
