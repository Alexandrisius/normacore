# Эталонный корпус пилотных норм `Rule DSL` (`golden-datasets/rules/`)

Публичный корпус из 6 реальных открытых строительных норм РБ и РФ на текстовом языке `.ncdsl` (`docs/specs/rule-dsl-v2.md`, инварианты I4 и I12). Каждый файл проходит полный конвейер `parse_dsl → lower_package → typecheck_package → evaluate_rule`, каноническое форматирование `format_dsl` (round-trip) и детерминированный перевод `to_cnl_ru`.

> **Лицензионный инвариант (I12):** здесь размещены только открытые положения СН/СП/ПУЭ и синтетические модельные проверки. Приватные PDF/DOCX/IFC и коммерческие базы компании хранятся строго в `local-data/`.

## Состав корпуса

| Файл | Нормы и пункты | Покрываемые конструкции `Rule DSL` / `Core IR` |
|---|---|---|
| [sn-4-02-03-2019-radiator.ncdsl](sn-4-02-03-2019-radiator.ncdsl) | СН 4.02.03-2019 п. 6.4.5, СП 60.13330.2020 п. 6.4.4 | 4-уровневый `Scope Inheritance` (`document → chapter → clause → rule`), `RelatedProp` (`self.under_window->...`), `InSet`, `% * Length` |
| [sn-2-02-05-2020-table-1-e1.ncdsl](sn-2-02-05-2020-table-1-e1.ncdsl) | СН 2.02.05-2020 Табл. 1, Табл. Е.1, п. 7.2.4 | `Ontology`-ось, `FireRating` (`REI 120`/`R 90`/`EI 45`), `NN`, `PROHIBITED`, `cross_ref("7.2.4")`, `DerivedProperty`, сноски `1)` (`override`, `scale`) |
| [sp-2-13130-2020-table-6-8-aupt.ncdsl](sp-2-13130-2020-table-6-8-aupt.ncdsl) | СП 2.13130.2020 Табл. 6.8, п. 6.7.2 | `SmartTables v3` с `scale(2)` + `clamp(max: ...)`, `alternatives`, `substantiations: [fire_risk_calculation]`, `fire_height_ru` |
| [sp-1-13130-2020-table-16-egress.ncdsl](sp-1-13130-2020-table-16-egress.ncdsl) | СП 1.13130.2020 Табл. 16, п. 4.2.16, п. 4.3.3 | Немонотонность Табл. 16 (`120 → 95 → 80 → 85`), `d * d >= 2.25 m * self.perimeter` (`Area >= Area`), `spatial.egress_exit_dispersal(same_storey)`, `if ... then ... else ...` |
| [sn-3-02-12-2020-accessibility.ncdsl](sn-3-02-12-2020-accessibility.ncdsl) | СН 3.02.12-2020 / СП 59.13330.2020 | `spatial.free_turning_circle(same_storey, diameter = 1.5 m)`, `clear_width >= 0.9 m`, уклоны `50 permille` / `80 permille`, `exclude_when` |
| [mep-clearance-and-prohibition.ncdsl](mep-clearance-and-prohibition.ncdsl) | ПУЭ п. 7.1.29, п. 2.1.56, СН 4.04.01-2019 | `modality: must_not` + `spatial.contained_in`, `spatial.clear_distance(local_tile(500 mm))`, `spatial.transit_through`, `manual` + `verifiability: document_only` (`HUMAN_REQUIRED`) |

## Требования к расширению T-Box в тестах

Базовые классы (`Building`, `FireCompartment`, `Space`, `Wall`, `Column`, `Slab`, `Door`, `Window`, `Ramp`, `Valve`, `Pipe`, `Duct`, `Cable`, `Terminal`), роли (`FireBarrier`, `EscapeRoute`, `AccessibleRoute`, `ElectricalRoom`) и стандартные свойства (`area`, `clear_width`, `opening_width`, `fire_height`, `fire_height_ru`, `length`, `slope`) берутся напрямую из `OntologyGraph::with_upper_ontology()`.

Специфические доменные свойства и связи (включая `is_derived = true` для производных свойств) задокументированы в комментарии в начале каждого `.ncdsl` файла и регистрируются тестовой обвязкой (`golden_rules_test.rs`) поверх `OntologyGraph::with_upper_ontology()`.
