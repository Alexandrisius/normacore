//! Сквозные интеграционные тесты 6 эталонных пилотных норм `Rule DSL` (`golden-datasets/rules/`).
//!
//! Проверяют полный конвейер для каждого файла `.ncdsl`:
//! чтение с диска и строгий LF → `parse_dsl` → `format_dsl` round-trip и идемпотентность →
//! `compile_dsl` (`lower_package` + `stratify_derived` + `typecheck_package`) →
//! `to_cnl_ru` → JSON round-trip `RulePackageIr::from_json_slice_bounded` →
//! послойный расчёт `evaluate_derived_layers` и исполнение `evaluate_rule` на `MapEvalContext`.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use normacore_core::{
    Cardinality, ClassId, ClimateParameterClass, ComplianceStatus, EntityId, ExactRational,
    FireResistanceRating, Jurisdiction, JurisdictionProfile, LifecycleScope, NormDate,
    OntologyClosure, OntologyGraph, OntologyScope, PhysicalQuantity, ProjectContextData, PropId,
    PropertyDefinition, PropertyType, RelationId, RoleId, SiteContextData, SubstantiationKind,
    SubstantiationRef, UnitOfMeasure, UpperRoleKind, UpperRootKind,
};
use normacore_dsl::{
    EntityRecord, EvalError, EvalVal, MandatoryLevel, MapEvalContext, PackageTypeReport, RuleBody,
    RuleIr, RulePackageIr, RuntimeValue, SpatialPredicateKind, TableEvalOutcome, compile_dsl,
    evaluate_rule, evaluate_table, format_dsl, parse_dsl, to_cnl_ru,
};

/// Унифицированный тип результата тестов без `unwrap()`, `expect()` и `panic!()`.
type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// Имя файла Пилота 1 (СН 4.02.03-2019 / СП 60.13330.2020 — длина радиаторов под окнами).
const FILE_PILOT1: &str = "sn-4-02-03-2019-radiator.ncdsl";
/// Имя файла Пилота 2 (СН 2.02.05-2020 — Табл. 1, Табл. Е.1, п. 7.2.4, `derived`, сноски).
const FILE_PILOT2: &str = "sn-2-02-05-2020-table-1-e1.ncdsl";
/// Имя файла Пилота 3 (СП 2.13130.2020 — Табл. 6.8, АУПТ x2 + clamp, альтернатива, ФЗ-123).
const FILE_PILOT3: &str = "sp-2-13130-2020-table-6-8-aupt.ncdsl";
/// Имя файла Пилота 4 (СП 1.13130.2020 — Табл. 16 немонотонность, п. 4.2.16, п. 4.3.3).
const FILE_PILOT4: &str = "sp-1-13130-2020-table-16-egress.ncdsl";
/// Имя файла Пилота 5 (СН 3.02.12-2020 / СП 59.13330.2020 — доступность МГН).
const FILE_PILOT5: &str = "sn-3-02-12-2020-accessibility.ncdsl";
/// Имя файла Пилота 6 (ПУЭ / СН 4.04.01-2019 — запреты, зазоры MEP и ручная проверка).
const FILE_PILOT6: &str = "mep-clearance-and-prohibition.ncdsl";

/// Полный реестр всех 6 эталонных файлов `.ncdsl` в `golden-datasets/rules/`.
const ALL_GOLDEN_FILES: [&str; 6] = [
    FILE_PILOT1,
    FILE_PILOT2,
    FILE_PILOT3,
    FILE_PILOT4,
    FILE_PILOT5,
    FILE_PILOT6,
];

/// Скомпилированное окружение одного пилотного файла (`OntologyGraph`, `OntologyClosure`, `RulePackageIr`).
struct CompiledPilot {
    /// Граф T-Box с Upper Ontology и доменными расширениями пилота.
    graph: OntologyGraph,
    /// Предвычисленное транзитивное замыкание классов и ролей.
    closure: OntologyClosure,
    /// Валидированный и типизированный пакет `Core IR`.
    pkg: RulePackageIr,
    /// Отчёт статического тайпчекера (`rule_profiles`, `derived_layers`).
    report: PackageTypeReport,
}

impl CompiledPilot {
    /// Находит правило в пакете по его идентификатору `id`.
    fn rule(&self, id: &str) -> TestResult<&RuleIr> {
        self.pkg
            .rules
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| format!("правило `{id}` не найдено в пакете").into())
    }

    /// Возвращает `ClassId` класса онтологии по коду.
    fn class_id(&self, code: &str) -> TestResult<ClassId> {
        self.graph
            .class_by_code(code)
            .map(|c| c.id)
            .ok_or_else(|| format!("класс `{code}` не найден в OntologyGraph").into())
    }

    /// Возвращает `RoleId` нормативной роли онтологии по коду.
    fn role_id(&self, code: &str) -> TestResult<RoleId> {
        self.graph
            .role_by_code(code)
            .map(|r| r.id)
            .ok_or_else(|| format!("роль `{code}` не найдена в OntologyGraph").into())
    }

    /// Возвращает `PropId` свойства онтологии по коду.
    fn prop_id(&self, code: &str) -> TestResult<PropId> {
        self.graph
            .property_by_code(code)
            .map(|p| p.id)
            .ok_or_else(|| format!("свойство `{code}` не найдено в OntologyGraph").into())
    }

    /// Возвращает `RelationId` направленной связи онтологии по коду.
    fn relation_id(&self, code: &str) -> TestResult<RelationId> {
        self.graph
            .relations()
            .iter()
            .find(|r| r.code == code)
            .map(|r| r.id)
            .ok_or_else(|| format!("связь `{code}` не найдена в OntologyGraph").into())
    }

    /// Создаёт базовый `MapEvalContext` с замыканием, пакетом и корневой сущностью `Building` (`EntityId(1)`).
    fn new_ctx(&self, jurisdiction: Jurisdiction) -> TestResult<MapEvalContext> {
        self.new_ctx_with_project(sample_project(jurisdiction)?)
    }

    /// Создаёт `MapEvalContext` с заданным `ProjectContextData`, пакетом и зданием `EntityId(1)`.
    fn new_ctx_with_project(&self, project: ProjectContextData) -> TestResult<MapEvalContext> {
        let building_cls = self.class_id("Building")?;
        let mut ctx = MapEvalContext::new(project, empty_site())
            .with_closure(self.closure.clone())
            .with_facility_entity(EntityId(1));
        ctx.insert_entity(EntityId(1), EntityRecord::new(building_cls));
        ctx.register_package(&self.pkg);
        Ok(ctx)
    }
}

/// Возвращает путь к каталогу `golden-datasets/rules/` относительно корня крейта.
fn golden_rules_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../golden-datasets/rules")
}

/// Считывает эталонный файл `.ncdsl` с диска в UTF-8 строку.
fn read_golden_file(file_name: &str) -> TestResult<String> {
    let path = golden_rules_dir().join(file_name);
    Ok(fs::read_to_string(&path)?)
}

/// Короткий конструктор `ExactRational` из целого `i64`.
const fn rat(n: i64) -> ExactRational {
    ExactRational::from_i64(n)
}

/// Короткий конструктор точной рациональной дроби `num / den`.
fn frac(num: i128, den: i128) -> TestResult<ExactRational> {
    Ok(ExactRational::new(num, den)?)
}

/// Короткий конструктор календарной даты `NormDate`.
fn norm_date(year: u16, month: u8, day: u8) -> TestResult<NormDate> {
    Ok(NormDate::new(year, month, day)?)
}

/// Короткий конструктор композитного предела огнестойкости `R/E/I`.
const fn rei(r: Option<u16>, e: Option<u16>, i: Option<u16>) -> FireResistanceRating {
    FireResistanceRating {
        r,
        e,
        i,
        w: None,
        s: None,
    }
}

/// Короткий конструктор `RuntimeValue::Quantity` с выводом размерности из единицы СИ.
const fn qty_val(value: ExactRational, unit: UnitOfMeasure) -> RuntimeValue {
    RuntimeValue::quantity(value, unit)
}

/// Короткий конструктор скалярного типа физической величины `PropertyType::ScalarQuantity`.
const fn qty_type(quantity: PhysicalQuantity, canonical_unit: UnitOfMeasure) -> PropertyType {
    PropertyType::ScalarQuantity {
        quantity,
        canonical_unit,
    }
}

/// Короткий конструктор перечисляемого типа `PropertyType::ScalarEnum`.
fn enum_type(values: &[&str]) -> PropertyType {
    PropertyType::ScalarEnum {
        allowed_values: values.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// Базовый нормативный контекст проекта строительства (`2025-01-01`, `NewBuild`).
fn sample_project(jurisdiction: Jurisdiction) -> TestResult<ProjectContextData> {
    Ok(ProjectContextData {
        jurisdiction,
        climate_region: "IIБ".to_owned(),
        climate_param_class: ClimateParameterClass::ClassB,
        latitude_deg: frac(539, 10)?,
        wind_region: "II".to_owned(),
        snow_region: "III".to_owned(),
        seismic_intensity: 5,
        design_stage: "С".to_owned(),
        lifecycle_scope: LifecycleScope::NewBuild,
        regulatory_baseline_date: norm_date(2025, 1, 1)?,
        substantiations: vec![],
    })
}

/// Базовый контекст строительной площадки без соседних зданий.
fn empty_site() -> SiteContextData {
    SiteContextData {
        site_id: "golden-site-01".to_owned(),
        neighbors: vec![],
        has_fire_lanes: true,
        has_shading_buildings: false,
    }
}

/// Регистрирует обычное доменное свойство поверх `OntologyGraph`.
fn add_prop(
    graph: &mut OntologyGraph,
    code: &str,
    label_ru: &str,
    value_type: PropertyType,
    owner: Option<ClassId>,
) -> TestResult<PropId> {
    Ok(graph.add_property(
        code,
        label_ru,
        value_type,
        None,
        JurisdictionProfile::Global,
        owner,
    )?)
}

/// Регистрирует производное свойство (`is_derived = true`) с уникальным `PropId`.
fn add_derived_prop(
    graph: &mut OntologyGraph,
    raw_id: u32,
    code: &str,
    label_ru: &str,
    value_type: PropertyType,
    owner: Option<ClassId>,
) -> PropId {
    let id = PropId(raw_id);
    graph.add_property_unchecked(PropertyDefinition {
        id,
        code: code.to_owned(),
        label_ru: label_ru.to_owned(),
        value_type,
        measurement_method: None,
        jurisdiction_profile: JurisdictionProfile::Global,
        owner_class: owner,
        is_derived: true,
        external_uris: vec![],
        deprecated: false,
    });
    id
}

/// Строит расширение T-Box поверх `with_upper_ontology()` для Пилота 1 (радиаторы под окнами).
fn build_pilot1_ontology() -> TestResult<(OntologyGraph, OntologyClosure)> {
    let mut graph = OntologyGraph::with_upper_ontology();
    let terminal = graph
        .root_class_id(UpperRootKind::Terminal)
        .ok_or("нет корня Terminal")?;
    let window = graph
        .root_class_id(UpperRootKind::Window)
        .ok_or("нет корня Window")?;

    graph.add_relation(
        "under_window",
        "Установлен под световым проёмом",
        OntologyScope::for_class(terminal),
        OntologyScope::for_class(window),
        Cardinality::new(0, Some(1)),
        None,
    )?;
    add_prop(
        &mut graph,
        "opening_height",
        "Высота светового проёма",
        qty_type(PhysicalQuantity::Length, UnitOfMeasure::Meter),
        Some(window),
    )?;
    add_prop(
        &mut graph,
        "building_function",
        "Функциональное назначение здания",
        enum_type(&[
            "HOSPITAL",
            "KINDERGARTEN",
            "SCHOOL",
            "RESIDENTIAL",
            "PUBLIC",
        ]),
        Some(terminal),
    )?;
    add_prop(
        &mut graph,
        "under_window_installed",
        "Установлен под световым проёмом (признак)",
        PropertyType::ScalarBool,
        Some(terminal),
    )?;
    let closure = graph.build_closure()?;
    Ok((graph, closure))
}

/// Строит расширение T-Box поверх `with_upper_ontology()` для Пилота 2 (СН 2.02.05 Табл. 1 и Е.1).
fn build_pilot2_ontology() -> TestResult<(OntologyGraph, OntologyClosure)> {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall = graph
        .root_class_id(UpperRootKind::Wall)
        .ok_or("нет корня Wall")?;
    let building = graph
        .root_class_id(UpperRootKind::Building)
        .ok_or("нет корня Building")?;
    let compartment = graph
        .root_class_id(UpperRootKind::FireCompartment)
        .ok_or("нет корня FireCompartment")?;

    // Подкласс `BrickWall -> Wall` для проверки наследования на `Ontology`-оси Табл. 1.
    graph.add_class(
        "BrickWall",
        "Кирпичная стена",
        UpperRootKind::Wall,
        Some(wall),
        false,
    )?;

    let degrees = enum_type(&["I", "II", "III", "VIII"]);
    add_prop(
        &mut graph,
        "fire_degree",
        "Степень огнестойкости здания",
        degrees.clone(),
        None,
    )?;
    add_prop(
        &mut graph,
        "fire_rating",
        "Фактический предел огнестойкости",
        PropertyType::FireRating,
        None,
    )?;
    add_prop(
        &mut graph,
        "is_attic_element",
        "Конструкция чердачного покрытия",
        PropertyType::ScalarBool,
        None,
    )?;
    add_prop(
        &mut graph,
        "storey_count",
        "Этажность пожарного отсека",
        PropertyType::ScalarInt,
        Some(compartment),
    )?;
    add_prop(
        &mut graph,
        "is_combined_compartment",
        "Объединённый пожарный отсек",
        PropertyType::ScalarBool,
        Some(compartment),
    )?;
    add_prop(
        &mut graph,
        "attached_annex_area",
        "Площадь пристроенной части",
        qty_type(PhysicalQuantity::Area, UnitOfMeasure::SquareMeter),
        Some(compartment),
    )?;
    add_prop(
        &mut graph,
        "reduced_area_required",
        "Требуется снижение площади на 30%",
        PropertyType::ScalarBool,
        Some(compartment),
    )?;
    add_derived_prop(
        &mut graph,
        10_001,
        "effective_compartment_area",
        "Приведённая площадь пожарного отсека",
        qty_type(PhysicalQuantity::Area, UnitOfMeasure::SquareMeter),
        Some(compartment),
    );
    add_derived_prop(
        &mut graph,
        10_002,
        "required_fire_degree",
        "Требуемая степень огнестойкости",
        degrees,
        Some(building),
    );
    let closure = graph.build_closure()?;
    Ok((graph, closure))
}

/// Строит расширение T-Box поверх `with_upper_ontology()` для Пилота 3 (СП 2.13130 Табл. 6.8).
fn build_pilot3_ontology() -> TestResult<(OntologyGraph, OntologyClosure)> {
    let mut graph = OntologyGraph::with_upper_ontology();
    let compartment = graph
        .root_class_id(UpperRootKind::FireCompartment)
        .ok_or("нет корня FireCompartment")?;

    add_prop(
        &mut graph,
        "fire_degree",
        "Степень огнестойкости здания",
        enum_type(&["I", "II", "III", "IV"]),
        Some(compartment),
    )?;
    add_prop(
        &mut graph,
        "hazard_class",
        "Класс конструктивной пожарной опасности",
        enum_type(&["C0", "C1", "C2"]),
        Some(compartment),
    )?;
    add_prop(
        &mut graph,
        "has_aupt",
        "Оборудован АУПТ",
        PropertyType::ScalarBool,
        Some(compartment),
    )?;
    add_prop(
        &mut graph,
        "has_fire_wall_separation",
        "Выделен противопожарной стеной 1-го типа",
        PropertyType::ScalarBool,
        Some(compartment),
    )?;
    let closure = graph.build_closure()?;
    Ok((graph, closure))
}

/// Строит расширение T-Box поверх `with_upper_ontology()` для Пилота 4 (СП 1.13130 Табл. 16).
fn build_pilot4_ontology() -> TestResult<(OntologyGraph, OntologyClosure)> {
    let mut graph = OntologyGraph::with_upper_ontology();
    let space = graph
        .root_class_id(UpperRootKind::Space)
        .ok_or("нет корня Space")?;

    add_prop(
        &mut graph,
        "fire_degree",
        "Степень огнестойкости здания",
        enum_type(&["I", "II", "III"]),
        Some(space),
    )?;
    add_prop(
        &mut graph,
        "occupant_density",
        "Плотность людского потока",
        qty_type(
            PhysicalQuantity::OccupantDensity,
            UnitOfMeasure::PersonPerSquareMeter,
        ),
        Some(space),
    )?;
    add_prop(
        &mut graph,
        "exit_count",
        "Количество эвакуационных выходов",
        PropertyType::ScalarInt,
        Some(space),
    )?;
    add_prop(
        &mut graph,
        "perimeter",
        "Периметр помещения",
        qty_type(PhysicalQuantity::Length, UnitOfMeasure::Meter),
        Some(space),
    )?;
    add_prop(
        &mut graph,
        "has_outward_opening_doors",
        "Наличие дверей, открывающихся в коридор",
        PropertyType::ScalarBool,
        Some(space),
    )?;
    add_prop(
        &mut graph,
        "two_sided_doors",
        "Двустороннее расположение дверей",
        PropertyType::ScalarBool,
        Some(space),
    )?;
    add_prop(
        &mut graph,
        "max_door_leaf_width",
        "Максимальная ширина дверного полотна",
        qty_type(PhysicalQuantity::Length, UnitOfMeasure::Meter),
        Some(space),
    )?;
    let closure = graph.build_closure()?;
    Ok((graph, closure))
}

/// Строит расширение T-Box поверх `with_upper_ontology()` для Пилота 5 (доступность МГН).
fn build_pilot5_ontology() -> TestResult<(OntologyGraph, OntologyClosure)> {
    let mut graph = OntologyGraph::with_upper_ontology();
    let ramp = graph
        .root_class_id(UpperRootKind::Ramp)
        .ok_or("нет корня Ramp")?;

    add_prop(
        &mut graph,
        "rise_height",
        "Высота подъёма пандуса",
        qty_type(PhysicalQuantity::Length, UnitOfMeasure::Meter),
        Some(ramp),
    )?;
    let closure = graph.build_closure()?;
    Ok((graph, closure))
}

/// Строит расширение T-Box поверх `with_upper_ontology()` для Пилота 6 (MEP запреты и зазоры).
fn build_pilot6_ontology() -> TestResult<(OntologyGraph, OntologyClosure)> {
    let mut graph = OntologyGraph::with_upper_ontology();
    add_prop(
        &mut graph,
        "serves_electrical_room",
        "Обслуживает саму электрощитовую",
        PropertyType::ScalarBool,
        None,
    )?;
    let closure = graph.build_closure()?;
    Ok((graph, closure))
}

/// Возвращает пару `(OntologyGraph, OntologyClosure)` для указанного эталонного файла `.ncdsl`.
fn build_ontology_for_file(file_name: &str) -> TestResult<(OntologyGraph, OntologyClosure)> {
    match file_name {
        FILE_PILOT1 => build_pilot1_ontology(),
        FILE_PILOT2 => build_pilot2_ontology(),
        FILE_PILOT3 => build_pilot3_ontology(),
        FILE_PILOT4 => build_pilot4_ontology(),
        FILE_PILOT5 => build_pilot5_ontology(),
        FILE_PILOT6 => build_pilot6_ontology(),
        other => Err(format!("неизвестный пилотный файл `{other}`").into()),
    }
}

/// Читает, компилирует и статически проверяет один из 6 эталонных пилотных файлов `.ncdsl`.
fn compile_pilot(file_name: &str) -> TestResult<CompiledPilot> {
    let src = read_golden_file(file_name)?;
    let (graph, closure) = build_ontology_for_file(file_name)?;
    let (pkg, report) = compile_dsl(&src, &graph, &closure)?;
    Ok(CompiledPilot {
        graph,
        closure,
        pkg,
        report,
    })
}

// ============================================================================
// Группа 1: Общий аудит всех 6 эталонных файлов `.ncdsl`
// ============================================================================

/// Проверяет наличие всех 6 `.ncdsl` файлов и `README.md`, непустое содержимое и строгий LF.
#[test]
fn all_six_golden_files_exist_strict_lf_and_non_empty() -> TestResult {
    let readme = read_golden_file("README.md")?;
    assert!(!readme.is_empty(), "README.md корпуса не должен быть пуст");
    assert!(
        !readme.as_bytes().contains(&b'\r'),
        "README.md должен использовать строго LF"
    );

    for file in ALL_GOLDEN_FILES {
        let src = read_golden_file(file)?;
        assert!(!src.trim().is_empty(), "файл {file} не должен быть пустым");
        assert!(
            !src.as_bytes().contains(&b'\r'),
            "файл {file} содержит CR (\\r) — нарушен инвариант строгого LF"
        );
        assert!(
            readme.contains(file),
            "README.md должен ссылаться на эталонный файл {file}"
        );
    }
    Ok(())
}

/// Проверяет точный AST round-trip `parse_dsl(&format_dsl(&ast)) == Ok(ast)` и идемпотентность.
#[test]
fn all_six_golden_files_parse_format_roundtrip_and_idempotent() -> TestResult {
    for file in ALL_GOLDEN_FILES {
        let src = read_golden_file(file)?;
        let ast = parse_dsl(&src)?;
        let formatted = format_dsl(&ast);

        assert!(
            !formatted.as_bytes().contains(&b'\r'),
            "format_dsl({file}) не должен выдавать CR"
        );
        assert!(
            formatted.ends_with('\n'),
            "format_dsl({file}) должен завершаться переводом строки LF"
        );

        let reparsed = parse_dsl(&formatted)?;
        assert_eq!(
            reparsed, ast,
            "нарушен точный AST round-trip для эталонного файла {file}"
        );

        let formatted_twice = format_dsl(&reparsed);
        assert_eq!(
            formatted_twice, formatted,
            "нарушена идемпотентность format_dsl для файла {file}"
        );
    }
    Ok(())
}

/// Проверяет сквозную компиляцию (`compile_dsl`), перевод `to_cnl_ru` и JSON round-trip всех 6 файлов.
#[test]
fn all_six_golden_files_compile_typecheck_cnl_ru_and_json_roundtrip() -> TestResult {
    for file in ALL_GOLDEN_FILES {
        let pilot = compile_pilot(file)?;
        assert!(
            !pilot.pkg.rules.is_empty(),
            "в пакете {file} должно быть хотя бы одно правило"
        );
        assert_eq!(
            pilot.report.rule_profiles.len(),
            pilot.pkg.rules.len(),
            "тайпчекер должен вывести DecidabilityProfile для каждого правила {file}"
        );
        assert_eq!(
            pilot.report.derived_layers.len(),
            pilot.pkg.derived_properties.len(),
            "тайпчекер должен вернуть слой стратификации для каждого derived в {file}"
        );

        let cnl = to_cnl_ru(&pilot.pkg, &pilot.graph);
        assert!(
            !cnl.trim().is_empty(),
            "CNL-описание пакета {file} не должно быть пустым"
        );
        assert!(
            cnl.chars()
                .any(|c| ('А'..='я').contains(&c) || c == 'ё' || c == 'Ё'),
            "CNL-описание пакета {file} должно содержать кириллицу"
        );
        assert!(
            cnl.contains(&pilot.pkg.document.code),
            "CNL-описание пакета {file} должно содержать код документа"
        );
        for rule in &pilot.pkg.rules {
            assert!(
                cnl.contains(&rule.id),
                "CNL-описание {file} должно включать правило `{}`",
                rule.id
            );
        }

        let json_bytes = serde_json::to_vec(&pilot.pkg)?;
        let decoded = RulePackageIr::from_json_slice_bounded(&json_bytes)?;
        assert_eq!(
            decoded, pilot.pkg,
            "нарушен JSON round-trip RulePackageIr::from_json_slice_bounded для {file}"
        );
    }
    Ok(())
}

// ============================================================================
// Группа 2: Пилот 1 — СН 4.02.03-2019 / СП 60.13330.2020 (радиаторы)
// ============================================================================

/// Проверяет 4-уровневое наследование областей (`document -> chapter -> clause -> rule`) и `BY` vs `RU`.
#[test]
fn pilot1_radiator_four_level_scope_inheritance_by_vs_ru() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT1)?;
    let by_social = pilot.rule("sn_4_02_03_6_4_5_social")?;
    let by_general = pilot.rule("sn_4_02_03_6_4_5_general")?;
    let ru_social = pilot.rule("sp_60_13330_6_4_4_social")?;
    let ru_general = pilot.rule("sp_60_13330_6_4_4_general")?;

    // Уровень РБ: юрисдикция и lifecycle сужены в chapter, mandatory в clause, subject=Terminal.
    assert_eq!(
        by_social.selector.regulatory_scope.jurisdiction,
        Jurisdiction::By
    );
    assert_eq!(
        by_social.selector.regulatory_scope.mandatory_level,
        MandatoryLevel::Mandatory
    );
    assert_eq!(
        by_social.selector.regulatory_scope.lifecycle_scope,
        vec![LifecycleScope::NewBuild, LifecycleScope::Reconstruction]
    );
    assert_eq!(
        by_social.selector.regulatory_scope.effective_from,
        Some(norm_date(2020, 5, 1)?)
    );
    assert_eq!(
        by_general.selector.regulatory_scope.jurisdiction,
        Jurisdiction::By
    );

    // Уровень РФ: clause задаёт `voluntary`, но rule `social` перекрывает его обратно на `mandatory`.
    assert_eq!(
        ru_social.selector.regulatory_scope.jurisdiction,
        Jurisdiction::Ru
    );
    assert_eq!(
        ru_social.selector.regulatory_scope.mandatory_level,
        MandatoryLevel::Mandatory
    );
    assert_eq!(
        ru_social.selector.regulatory_scope.effective_from,
        Some(norm_date(2021, 7, 1)?)
    );
    assert_eq!(
        ru_general.selector.regulatory_scope.jurisdiction,
        Jurisdiction::Ru
    );
    assert_eq!(
        ru_general.selector.regulatory_scope.mandatory_level,
        MandatoryLevel::Voluntary
    );

    // Валидация изоляции юрисдикций при исполнении: проект BY не запускает правила РФ и наоборот.
    let term_cls = pilot.class_id("Terminal")?;
    let win_cls = pilot.class_id("Window")?;
    let rel_uw = pilot.relation_id("under_window")?;
    let p_len = pilot.prop_id("length")?;
    let prop_open_width = pilot.prop_id("opening_width")?;
    let prop_open_height = pilot.prop_id("opening_height")?;
    let p_fn = pilot.prop_id("building_function")?;
    let p_uwi = pilot.prop_id("under_window_installed")?;

    let mut ctx_by = pilot.new_ctx(Jurisdiction::By)?;
    ctx_by.insert_entity(
        EntityId(10),
        EntityRecord::new(win_cls)
            .with_prop(prop_open_width, qty_val(rat(2), UnitOfMeasure::Meter))
            .with_prop(
                prop_open_height,
                qty_val(frac(18, 10)?, UnitOfMeasure::Meter),
            ),
    );
    ctx_by.insert_entity(
        EntityId(20),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("HOSPITAL".to_owned()))
            .with_prop(p_len, qty_val(frac(3, 2)?, UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    assert_eq!(
        evaluate_rule(by_social, EntityId(20), &ctx_by).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(ru_social, EntityId(20), &ctx_by).status,
        ComplianceStatus::NotApplicable
    );

    let mut ctx_ru = ctx_by;
    ctx_ru.project_context.jurisdiction = Jurisdiction::Ru;
    assert_eq!(
        evaluate_rule(ru_social, EntityId(20), &ctx_ru).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(by_social, EntityId(20), &ctx_ru).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет требование >= 75% длины окна для больниц, ДДУ и школ (СН 4.02.03 п. 6.4.5).
#[test]
fn pilot1_radiator_by_social_buildings_75_percent() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT1)?;
    let rule = pilot.rule("sn_4_02_03_6_4_5_social")?;
    let term_cls = pilot.class_id("Terminal")?;
    let win_cls = pilot.class_id("Window")?;
    let rel_uw = pilot.relation_id("under_window")?;
    let p_len = pilot.prop_id("length")?;
    let prop_open_width = pilot.prop_id("opening_width")?;
    let p_fn = pilot.prop_id("building_function")?;
    let p_uwi = pilot.prop_id("under_window_installed")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(win_cls)
            .with_prop(prop_open_width, qty_val(rat(2), UnitOfMeasure::Meter)),
    );

    // Все 3 социальных назначения с радиатором 1.5 м (ровно 75% от 2.0 м) -> `Compliant`.
    for (idx, kind) in ["HOSPITAL", "KINDERGARTEN", "SCHOOL"].iter().enumerate() {
        let eid = EntityId(100 + u32::try_from(idx)?);
        ctx.insert_entity(
            eid,
            EntityRecord::new(term_cls)
                .with_prop(p_uwi, RuntimeValue::Bool(true))
                .with_prop(p_fn, RuntimeValue::Enum((*kind).to_owned()))
                .with_prop(p_len, qty_val(frac(3, 2)?, UnitOfMeasure::Meter))
                .with_relation(rel_uw, vec![EntityId(10)]),
        );
        assert_eq!(
            evaluate_rule(rule, eid, &ctx).status,
            ComplianceStatus::Compliant
        );
    }

    // 1490 мм < 1500 мм (75% от 2000 мм) -> `NonCompliant` (точная конвертация mm -> m).
    ctx.insert_entity(
        EntityId(200),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("SCHOOL".to_owned()))
            .with_prop(p_len, qty_val(rat(1_490), UnitOfMeasure::Millimeter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(200), &ctx).status,
        ComplianceStatus::NonCompliant
    );

    // Жилое здание не подпадает под социальное правило `social` -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(201),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(rat(1), UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(201), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет требование >= 50% длины окна для жилых и общественных зданий (СН 4.02.03 п. 6.4.5).
#[test]
fn pilot1_radiator_by_general_buildings_50_percent() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT1)?;
    let rule = pilot.rule("sn_4_02_03_6_4_5_general")?;
    let term_cls = pilot.class_id("Terminal")?;
    let win_cls = pilot.class_id("Window")?;
    let rel_uw = pilot.relation_id("under_window")?;
    let p_len = pilot.prop_id("length")?;
    let prop_open_width = pilot.prop_id("opening_width")?;
    let p_fn = pilot.prop_id("building_function")?;
    let p_uwi = pilot.prop_id("under_window_installed")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(win_cls)
            .with_prop(prop_open_width, qty_val(rat(2), UnitOfMeasure::Meter)),
    );

    // Жилое здание, радиатор 1.0 м (50% от 2.0 м) -> `Compliant`.
    ctx.insert_entity(
        EntityId(20),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(rat(1), UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );

    // Общественное здание, радиатор 95 см (< 1.0 м) -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(21),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("PUBLIC".to_owned()))
            .with_prop(p_len, qty_val(rat(95), UnitOfMeasure::Centimeter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(21), &ctx).status,
        ComplianceStatus::NonCompliant
    );

    // Прибор установлен не под окном (`under_window_installed = false`) -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(22),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(false))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(rat(50), UnitOfMeasure::Centimeter)),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(22), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет порог высоты окна > 1.5 м в СП 60.13330.2020 п. 6.4.4 (`NotApplicable` при <= 1.5 м).
#[test]
fn pilot1_radiator_ru_sp60_window_height_threshold() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT1)?;
    let rule_gen = pilot.rule("sp_60_13330_6_4_4_general")?;
    let rule_soc = pilot.rule("sp_60_13330_6_4_4_social")?;
    let term_cls = pilot.class_id("Terminal")?;
    let win_cls = pilot.class_id("Window")?;
    let rel_uw = pilot.relation_id("under_window")?;
    let p_len = pilot.prop_id("length")?;
    let prop_open_width = pilot.prop_id("opening_width")?;
    let prop_open_height = pilot.prop_id("opening_height")?;
    let p_fn = pilot.prop_id("building_function")?;
    let p_uwi = pilot.prop_id("under_window_installed")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    // Высокое окно 1.8 м (> 1.5 м) и низкое окно ровно 1.5 м (<= 1.5 м).
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(win_cls)
            .with_prop(prop_open_width, qty_val(rat(2), UnitOfMeasure::Meter))
            .with_prop(
                prop_open_height,
                qty_val(frac(18, 10)?, UnitOfMeasure::Meter),
            ),
    );
    ctx.insert_entity(
        EntityId(11),
        EntityRecord::new(win_cls)
            .with_prop(prop_open_width, qty_val(rat(2), UnitOfMeasure::Meter))
            .with_prop(
                prop_open_height,
                qty_val(frac(15, 10)?, UnitOfMeasure::Meter),
            ),
    );

    // Высокое окно: 1.0 м -> `Compliant`, 0.9 м -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(20),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(rat(1), UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    ctx.insert_entity(
        EntityId(21),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(frac(9, 10)?, UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(10)]),
    );
    assert_eq!(
        evaluate_rule(rule_gen, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule_gen, EntityId(21), &ctx).status,
        ComplianceStatus::NonCompliant
    );

    // Окно высотой ровно 1.5 м (не строго больше 1.5 м): `general` -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(22),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(frac(5, 10)?, UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(11)]),
    );
    assert_eq!(
        evaluate_rule(rule_gen, EntityId(22), &ctx).status,
        ComplianceStatus::NotApplicable
    );

    // В больнице РФ (`social`) требование >= 75% действует независимо от высоты окна 1.5 м.
    ctx.insert_entity(
        EntityId(23),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("HOSPITAL".to_owned()))
            .with_prop(p_len, qty_val(frac(14, 10)?, UnitOfMeasure::Meter))
            .with_relation(rel_uw, vec![EntityId(11)]),
    );
    assert_eq!(
        evaluate_rule(rule_soc, EntityId(23), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет переход в `InsufficientInformation` при отсутствии функциональной связи `under_window`.
#[test]
fn pilot1_radiator_missing_under_window_relation_insufficient_info() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT1)?;
    let rule_by = pilot.rule("sn_4_02_03_6_4_5_social")?;
    let rule_ru = pilot.rule("sp_60_13330_6_4_4_general")?;
    let term_cls = pilot.class_id("Terminal")?;
    let p_len = pilot.prop_id("length")?;
    let p_fn = pilot.prop_id("building_function")?;
    let p_uwi = pilot.prop_id("under_window_installed")?;

    // В РБ `when` истинно, но `self.under_window->opening_width` в `assert` даёт `Missing`.
    let mut ctx_by = pilot.new_ctx(Jurisdiction::By)?;
    ctx_by.insert_entity(
        EntityId(30),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("HOSPITAL".to_owned()))
            .with_prop(p_len, qty_val(frac(3, 2)?, UnitOfMeasure::Meter)),
    );
    assert_eq!(
        evaluate_rule(rule_by, EntityId(30), &ctx_by).status,
        ComplianceStatus::InsufficientInformation
    );

    // В РФ `self.under_window->opening_height > 1.5 m` в `when` даёт `Missing` -> `InsufficientInformation`.
    let mut ctx_ru = pilot.new_ctx(Jurisdiction::Ru)?;
    ctx_ru.insert_entity(
        EntityId(31),
        EntityRecord::new(term_cls)
            .with_prop(p_uwi, RuntimeValue::Bool(true))
            .with_prop(p_fn, RuntimeValue::Enum("RESIDENTIAL".to_owned()))
            .with_prop(p_len, qty_val(rat(1), UnitOfMeasure::Meter)),
    );
    assert_eq!(
        evaluate_rule(rule_ru, EntityId(31), &ctx_ru).status,
        ComplianceStatus::InsufficientInformation
    );
    Ok(())
}

// ============================================================================
// Группа 3: Пилот 2 — СН 2.02.05-2020 (Табл. 1, Табл. Е.1, п. 7.2.4, derived)
// ============================================================================

/// Проверяет `Ontology`-ось Табл. 1 СН 2.02.05 (`Wall`/`BrickWall` REI 120 vs REI 90, `Column` R 120).
#[test]
fn pilot2_sn_table1_ontology_axis_wall_rei_and_subclass() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT2)?;
    let rule = pilot.rule("sn_2_02_05_table_1_fire_rating")?;
    let wall_cls = pilot.class_id("Wall")?;
    let brick_wall_cls = pilot.class_id("BrickWall")?;
    let col_cls = pilot.class_id("Column")?;
    let role_fb = pilot.role_id(UpperRoleKind::FireBarrier.code())?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_fr = pilot.prop_id("fire_rating")?;
    let p_attic = pilot.prop_id("is_attic_element")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // Стена степени I с REI 120 -> `Compliant`.
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(wall_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(Some(120), Some(120), Some(120))),
            ),
    );
    // Стена степени I с REI 90 -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(11),
        EntityRecord::new(wall_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(Some(90), Some(90), Some(90))),
            ),
    );
    // Подкласс `BrickWall -> Wall` автоматически матчится с `ontology(Wall)` через `OntologyClosure`.
    ctx.insert_entity(
        EntityId(12),
        EntityRecord::new(brick_wall_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(Some(150), Some(150), Some(150))),
            ),
    );
    // Колонна степени I: требуется R 120.
    ctx.insert_entity(
        EntityId(13),
        EntityRecord::new(col_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(p_fr, RuntimeValue::FireRating(rei(Some(120), None, None))),
    );
    // Стена без роли `FireBarrier` не попадает в селектор -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(14),
        EntityRecord::new(wall_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(Some(15), Some(15), Some(15))),
            ),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(10), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(11), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(12), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(13), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(14), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет алгебраическую ячейку `NN` («Н.Н.» -> `Compliant`) и делегирование `cross_ref("7.2.4")`.
#[test]
fn pilot2_sn_table1_nn_not_regulated_and_cross_ref_7_2_4() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT2)?;
    let rule = pilot.rule("sn_2_02_05_table_1_fire_rating")?;
    let wall_cls = pilot.class_id("Wall")?;
    let door_cls = pilot.class_id("Door")?;
    let role_fb = pilot.role_id(UpperRoleKind::FireBarrier.code())?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_fr = pilot.prop_id("fire_rating")?;
    let p_attic = pilot.prop_id("is_attic_element")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // `(@VIII, Wall)` -> `NN` (`NotRegulated`): вердикт `Compliant` даже без заполненного `fire_rating`.
    ctx.insert_entity(
        EntityId(20),
        EntityRecord::new(wall_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("VIII".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false)),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );

    // `(@III, Door)` -> `cross_ref("7.2.4")` делегирует в `sn_2_02_05_clause_7_2_4_fire_door` (`EI 30`).
    ctx.insert_entity(
        EntityId(21),
        EntityRecord::new(door_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("III".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(None, Some(30), Some(30))),
            ),
    );
    ctx.insert_entity(
        EntityId(22),
        EntityRecord::new(door_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("III".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(None, Some(15), Some(15))),
            ),
    );
    ctx.insert_entity(
        EntityId(23),
        EntityRecord::new(door_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("III".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(false)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(21), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(22), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(23), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
    Ok(())
}

/// Проверяет сноску `1)` к Табл. 1 СН 2.02.05: `override(fire_rating(EI45))` для чердачного покрытия.
#[test]
fn pilot2_sn_table1_note_1_attic_override() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT2)?;
    let rule = pilot.rule("sn_2_02_05_table_1_fire_rating")?;
    let wall_cls = pilot.class_id("Wall")?;
    let role_fb = pilot.role_id(UpperRoleKind::FireBarrier.code())?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_fr = pilot.prop_id("fire_rating")?;
    let p_attic = pilot.prop_id("is_attic_element")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // Для степени I базовая ячейка — `REI 120`, но при `is_attic_element = true` сноска заменяет её на `EI 45`.
    ctx.insert_entity(
        EntityId(30),
        EntityRecord::new(wall_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(true))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(None, Some(45), Some(45))),
            ),
    );
    ctx.insert_entity(
        EntityId(31),
        EntityRecord::new(wall_cls)
            .with_role(role_fb)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_attic, RuntimeValue::Bool(true))
            .with_prop(
                p_fr,
                RuntimeValue::FireRating(rei(None, Some(30), Some(30))),
            ),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(30), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(31), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет Табл. Е.1 СН 2.02.05: ячейку `PROHIBITED` (`NonCompliant`) и сноску `scale(7/10)`.
#[test]
fn pilot2_sn_table_e1_prohibited_and_scale_7_10_modifier() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT2)?;
    let rule = pilot.rule("sn_2_02_05_table_e1_compartment_area")?;
    let comp_cls = pilot.class_id("FireCompartment")?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_st = pilot.prop_id("storey_count")?;
    let p_comb = pilot.prop_id("is_combined_compartment")?;
    let p_area = pilot.prop_id("area")?;
    let p_red = pilot.prop_id("reduced_area_required")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // `(@VIII, 3 этажа)` -> `PROHIBITED` -> `NonCompliant` даже при малой площади 200 м².
    ctx.insert_entity(
        EntityId(40),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("VIII".to_owned()))
            .with_prop(p_st, RuntimeValue::Int(3))
            .with_prop(p_comb, RuntimeValue::Bool(false))
            .with_prop(p_red, RuntimeValue::Bool(false))
            .with_prop(p_area, qty_val(rat(200), UnitOfMeasure::SquareMeter)),
    );
    // `(@I, 5 этажей)` со сноской `scale(7/10)`: 2500 * 7/10 = 1750 м².
    ctx.insert_entity(
        EntityId(41),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_st, RuntimeValue::Int(5))
            .with_prop(p_comb, RuntimeValue::Bool(false))
            .with_prop(p_red, RuntimeValue::Bool(true))
            .with_prop(p_area, qty_val(rat(1_750), UnitOfMeasure::SquareMeter)),
    );
    ctx.insert_entity(
        EntityId(42),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_st, RuntimeValue::Int(5))
            .with_prop(p_comb, RuntimeValue::Bool(false))
            .with_prop(p_red, RuntimeValue::Bool(true))
            .with_prop(p_area, qty_val(rat(1_800), UnitOfMeasure::SquareMeter)),
    );
    ctx.evaluate_derived_layers(&pilot.pkg.derived_properties);

    assert_eq!(
        evaluate_rule(rule, EntityId(40), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(41), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(42), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет стратификацию и послойный расчёт `effective_compartment_area` и `required_fire_degree`.
#[test]
fn pilot2_sn_derived_layers_effective_area_and_required_fire_degree() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT2)?;
    let rule = pilot.rule("sn_2_02_05_table_e1_compartment_area")?;
    let bld_cls = pilot.class_id("Building")?;
    let comp_cls = pilot.class_id("FireCompartment")?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_st = pilot.prop_id("storey_count")?;
    let p_comb = pilot.prop_id("is_combined_compartment")?;
    let p_area = pilot.prop_id("area")?;
    let p_annex = pilot.prop_id("attached_annex_area")?;
    let p_red = pilot.prop_id("reduced_area_required")?;
    let p_fh = pilot.prop_id("fire_height")?;
    let p_eff = pilot.prop_id("effective_compartment_area")?;
    let prop_req_degree = pilot.prop_id("required_fire_degree")?;

    // Оба производных свойства независимы друг от друга и стратифицируются в слой 1.
    assert_eq!(pilot.report.derived_layers.get(&p_eff), Some(&1));
    assert_eq!(pilot.report.derived_layers.get(&prop_req_degree), Some(&1));

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // Объединённый отсек 1600 + 700 = 2300 м² <= 2500 м² (`Compliant`).
    ctx.insert_entity(
        EntityId(50),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_st, RuntimeValue::Int(4))
            .with_prop(p_comb, RuntimeValue::Bool(true))
            .with_prop(p_red, RuntimeValue::Bool(false))
            .with_prop(p_area, qty_val(rat(1_600), UnitOfMeasure::SquareMeter))
            .with_prop(p_annex, qty_val(rat(700), UnitOfMeasure::SquareMeter)),
    );
    // Объединённый отсек 1600 + 1000 = 2600 м² > 2500 м² (`NonCompliant`).
    ctx.insert_entity(
        EntityId(51),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_st, RuntimeValue::Int(4))
            .with_prop(p_comb, RuntimeValue::Bool(true))
            .with_prop(p_red, RuntimeValue::Bool(false))
            .with_prop(p_area, qty_val(rat(1_600), UnitOfMeasure::SquareMeter))
            .with_prop(p_annex, qty_val(rat(1_000), UnitOfMeasure::SquareMeter)),
    );
    // Три здания разной пожарной высоты для проверки `required_fire_degree` (>28 м, >15 м, <=15 м).
    ctx.insert_entity(
        EntityId(60),
        EntityRecord::new(bld_cls).with_prop(p_fh, qty_val(rat(30), UnitOfMeasure::Meter)),
    );
    ctx.insert_entity(
        EntityId(61),
        EntityRecord::new(bld_cls).with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter)),
    );
    ctx.insert_entity(
        EntityId(62),
        EntityRecord::new(bld_cls).with_prop(p_fh, qty_val(rat(12), UnitOfMeasure::Meter)),
    );

    ctx.evaluate_derived_layers(&pilot.pkg.derived_properties);

    assert_eq!(
        ctx.entities
            .get(&EntityId(50))
            .and_then(|r| r.props.get(&p_eff)),
        Some(&EvalVal::Ok(qty_val(
            rat(2_300),
            UnitOfMeasure::SquareMeter
        )))
    );
    assert_eq!(
        ctx.entities
            .get(&EntityId(51))
            .and_then(|r| r.props.get(&p_eff)),
        Some(&EvalVal::Ok(qty_val(
            rat(2_600),
            UnitOfMeasure::SquareMeter
        )))
    );
    assert_eq!(
        ctx.entities
            .get(&EntityId(60))
            .and_then(|r| r.props.get(&prop_req_degree)),
        Some(&EvalVal::Ok(RuntimeValue::Enum("I".to_owned())))
    );
    assert_eq!(
        ctx.entities
            .get(&EntityId(61))
            .and_then(|r| r.props.get(&prop_req_degree)),
        Some(&EvalVal::Ok(RuntimeValue::Enum("II".to_owned())))
    );
    assert_eq!(
        ctx.entities
            .get(&EntityId(62))
            .and_then(|r| r.props.get(&prop_req_degree)),
        Some(&EvalVal::Ok(RuntimeValue::Enum("III".to_owned())))
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(50), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(51), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

// ============================================================================
// Группа 4: Пилот 3 — СП 2.13130.2020 (Табл. 6.8, АУПТ, альтернатива, ФЗ-123)
// ============================================================================

/// Проверяет Табл. 6.8 СП 2.13130 без АУПТ (`Compliant`, `NonCompliant` и `PROHIBITED`).
#[test]
fn pilot3_sp2_table_6_8_without_aupt_and_prohibited() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT3)?;
    let rule = pilot.rule("sp_2_13130_6_8_compartment_area")?;
    let comp_cls = pilot.class_id("FireCompartment")?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_haz = pilot.prop_id("hazard_class")?;
    let p_fh = pilot.prop_id("fire_height_ru")?;
    let p_area = pilot.prop_id("area")?;
    let p_aupt = pilot.prop_id("has_aupt")?;
    let prop_fire_wall = pilot.prop_id("has_fire_wall_separation")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    // `@I, @C0, 20 м` -> лимит 2500 м² без АУПТ.
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(2_500), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(false))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(false)),
    );
    ctx.insert_entity(
        EntityId(11),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(2_600), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(false))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(false)),
    );
    // `@IV, @C2, 10 м` -> `PROHIBITED` -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(12),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("IV".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C2".to_owned()))
            .with_prop(p_fh, qty_val(rat(10), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(300), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(false))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(false)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(10), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(11), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(12), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет накопительные модификаторы АУПТ `scale(2)` + `clamp(max: 8000)` в Табл. 6.8.
#[test]
fn pilot3_sp2_table_6_8_with_aupt_scale2_and_clamp_8000() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT3)?;
    let rule = pilot.rule("sp_2_13130_6_8_compartment_area")?;
    let comp_cls = pilot.class_id("FireCompartment")?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_haz = pilot.prop_id("hazard_class")?;
    let p_fh = pilot.prop_id("fire_height_ru")?;
    let p_area = pilot.prop_id("area")?;
    let p_aupt = pilot.prop_id("has_aupt")?;
    let prop_fire_wall = pilot.prop_id("has_fire_wall_separation")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    // `@I, @C0, 20 м`: 2500 * 2 = 5000 м² (ниже потолка 8000 м²).
    ctx.insert_entity(
        EntityId(20),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(5_000), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(true))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(false)),
    );
    // `@I, @C0, 4 м`: 5000 * 2 = 10000 м² -> `clamp(max: 8000)` ограничивает потолок до 8000 м²!
    ctx.insert_entity(
        EntityId(21),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(4), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(8_000), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(true))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(false)),
    );
    ctx.insert_entity(
        EntityId(22),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(4), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(8_001), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(true))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(false)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(21), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(22), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет альтернативную ветку `has_fire_wall_separation && area <= 5000 m2`.
#[test]
fn pilot3_sp2_table_6_8_alternative_fire_wall_separation() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT3)?;
    let rule = pilot.rule("sp_2_13130_6_8_compartment_area")?;
    let comp_cls = pilot.class_id("FireCompartment")?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_haz = pilot.prop_id("hazard_class")?;
    let p_fh = pilot.prop_id("fire_height_ru")?;
    let p_area = pilot.prop_id("area")?;
    let p_aupt = pilot.prop_id("has_aupt")?;
    let prop_fire_wall = pilot.prop_id("has_fire_wall_separation")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    // Без АУПТ (лимит 2500 м²), но выделен противопожарной стеной и площадь 4500 м² <= 5000 м² -> `Compliant`.
    ctx.insert_entity(
        EntityId(30),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(4_500), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(false))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(true)),
    );
    // Площадь 5200 м² > 5000 м² превышает и альтернативную ветку -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(31),
        EntityRecord::new(comp_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
            .with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter))
            .with_prop(p_area, qty_val(rat(5_200), UnitOfMeasure::SquareMeter))
            .with_prop(p_aupt, RuntimeValue::Bool(false))
            .with_prop(prop_fire_wall, RuntimeValue::Bool(true)),
    );

    let v_ok = evaluate_rule(rule, EntityId(30), &ctx);
    assert_eq!(v_ok.status, ComplianceStatus::Compliant);
    assert!(
        v_ok.waived_by.is_none(),
        "альтернативная ветка — прямое соответствие, а не отступление"
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(31), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет законное отступление по ФЗ-123 с `SubstantiationKind::FireRiskCalculation`.
#[test]
fn pilot3_sp2_table_6_8_fz123_fire_risk_substantiation_waiver() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT3)?;
    let rule = pilot.rule("sp_2_13130_6_8_compartment_area")?;
    let comp_cls = pilot.class_id("FireCompartment")?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let p_haz = pilot.prop_id("hazard_class")?;
    let p_fh = pilot.prop_id("fire_height_ru")?;
    let p_area = pilot.prop_id("area")?;
    let p_aupt = pilot.prop_id("has_aupt")?;
    let prop_fire_wall = pilot.prop_id("has_fire_wall_separation")?;

    let valid_ref = SubstantiationRef {
        artifact_id: "FZ123-RISK-2024-01".to_owned(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "6.8".to_owned(),
        issued_on: Some(norm_date(2024, 6, 15)?),
    };
    let mut proj_waived = sample_project(Jurisdiction::Ru)?;
    proj_waived.substantiations.push(valid_ref.clone());

    let mut ctx_waived = pilot.new_ctx_with_project(proj_waived)?;
    let over_area_record = EntityRecord::new(comp_cls)
        .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
        .with_prop(p_haz, RuntimeValue::Enum("C0".to_owned()))
        .with_prop(p_fh, qty_val(rat(20), UnitOfMeasure::Meter))
        .with_prop(p_area, qty_val(rat(6_000), UnitOfMeasure::SquareMeter))
        .with_prop(p_aupt, RuntimeValue::Bool(false))
        .with_prop(prop_fire_wall, RuntimeValue::Bool(false));
    ctx_waived.insert_entity(EntityId(40), over_area_record.clone());

    let verdict = evaluate_rule(rule, EntityId(40), &ctx_waived);
    assert_eq!(verdict.status, ComplianceStatus::Compliant);
    assert!(verdict.is_waived());
    assert_eq!(verdict.waived_by, Some(valid_ref));

    // Недопустимый вид обоснования (`TestProtocol`) и дата после `baseline_date` НЕ покрывают нарушение.
    let mut proj_invalid = sample_project(Jurisdiction::Ru)?;
    proj_invalid.substantiations.push(SubstantiationRef {
        artifact_id: "PROTO-01".to_owned(),
        kind: SubstantiationKind::TestProtocol,
        basis_clause: "6.8".to_owned(),
        issued_on: Some(norm_date(2024, 6, 15)?),
    });
    proj_invalid.substantiations.push(SubstantiationRef {
        artifact_id: "FUTURE-RISK".to_owned(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "6.8".to_owned(),
        issued_on: Some(norm_date(2026, 1, 1)?),
    });
    let mut ctx_invalid = pilot.new_ctx_with_project(proj_invalid)?;
    ctx_invalid.insert_entity(EntityId(40), over_area_record);

    let rejected = evaluate_rule(rule, EntityId(40), &ctx_invalid);
    assert_eq!(rejected.status, ComplianceStatus::NonCompliant);
    assert!(rejected.waived_by.is_none());
    Ok(())
}

// ============================================================================
// Группа 5: Пилот 4 — СП 1.13130.2020 (Табл. 16, п. 4.2.16, п. 4.3.3)
// ============================================================================

/// Проверяет реальную немонотонность Табл. 16 СП 1.13130 (`120 -> 95 -> 80 -> 85` м) и исполнение правила.
#[test]
fn pilot4_sp1_table_16_non_monotonicity_120_95_80_85() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT4)?;
    let rule = pilot.rule("sp_1_13130_table_16_path_length")?;
    let table = pilot
        .pkg
        .tables
        .iter()
        .find(|t| t.id == "sp_1_13130_table_16")
        .ok_or("таблица sp_1_13130_table_16 не найдена")?;

    // Прямая проверка всех 4 ступеней плотности потока для степени огнестойкости I.
    let mut no_expr = |_: &normacore_dsl::Expr, _: usize| -> EvalVal<RuntimeValue> {
        EvalVal::Err(EvalError::External("выражение не ожидалось".to_owned()))
    };
    let expected = [
        (frac(1, 2)?, rat(120)),
        (frac(3, 2)?, rat(95)),
        (frac(5, 2)?, rat(80)),
        (rat(4), rat(85)),
    ];
    let mut limits = Vec::new();
    for (density, exp_m) in &expected {
        let out = evaluate_table(
            table,
            &[
                RuntimeValue::Enum("I".to_owned()),
                qty_val(density.clone(), UnitOfMeasure::PersonPerSquareMeter),
            ],
            Some(&pilot.closure),
            &mut no_expr,
        );
        assert_eq!(
            out,
            EvalVal::Ok(TableEvalOutcome::Value(qty_val(
                exp_m.clone(),
                UnitOfMeasure::Meter
            )))
        );
        limits.push(exp_m.clone());
    }
    // Фиксируем явный скачок вверх (немонотонность 80 м -> 85 м) между 3-й и 4-й ступенью.
    assert!(limits[2] < limits[3], "80 м должно быть строго меньше 85 м");

    // Сквозное исполнение `evaluate_rule`: путь 83 м нарушает при 2.5 чел/м² (80 м), но допустим при 4.0 чел/м² (85 м).
    let space_cls = pilot.class_id("Space")?;
    let role_esc = pilot.role_id(UpperRoleKind::EscapeRoute.code())?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let prop_density = pilot.prop_id("occupant_density")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    ctx.insert_entity(
        EntityId(10),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(
                prop_density,
                qty_val(frac(5, 2)?, UnitOfMeasure::PersonPerSquareMeter),
            ),
    );
    ctx.insert_entity(
        EntityId(11),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(
                prop_density,
                qty_val(rat(4), UnitOfMeasure::PersonPerSquareMeter),
            ),
    );
    ctx.set_spatial_result(
        EntityId(10),
        SpatialPredicateKind::EgressPathLength,
        EvalVal::Ok(qty_val(rat(83), UnitOfMeasure::Meter)),
    );
    ctx.set_spatial_result(
        EntityId(11),
        SpatialPredicateKind::EgressPathLength,
        EvalVal::Ok(qty_val(rat(83), UnitOfMeasure::Meter)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(10), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(11), &ctx).status,
        ComplianceStatus::Compliant
    );

    ctx.set_spatial_result(
        EntityId(11),
        SpatialPredicateKind::EgressPathLength,
        EvalVal::Ok(qty_val(rat(86), UnitOfMeasure::Meter)),
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(11), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

/// Проверяет п. 4.2.16 СП 1.13130 (`d * d >= 2.25 m * self.perimeter`) и Fail-Closed при сбое 3D-оракула.
#[test]
fn pilot4_sp1_4_2_16_exit_dispersal_dimensionally_sound_and_fail_closed() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT4)?;
    let rule = pilot.rule("sp_1_13130_4_2_16_exit_dispersal")?;
    let space_cls = pilot.class_id("Space")?;
    let role_esc = pilot.role_id(UpperRoleKind::EscapeRoute.code())?;
    let p_exits = pilot.prop_id("exit_count")?;
    let p_perim = pilot.prop_id("perimeter")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    // Периметр 16 м -> 2.25 м * 16 м = 36 м², значит минимальная рассредоточенность выходов d = 6 м.
    for eid in [EntityId(20), EntityId(21), EntityId(22), EntityId(23)] {
        ctx.insert_entity(
            eid,
            EntityRecord::new(space_cls)
                .with_role(role_esc)
                .with_prop(p_exits, RuntimeValue::Int(2))
                .with_prop(p_perim, qty_val(rat(16), UnitOfMeasure::Meter)),
        );
    }
    // Помещение с 1 выходом -> `when: self.exit_count >= 2` ложно -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(24),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_exits, RuntimeValue::Int(1))
            .with_prop(p_perim, qty_val(rat(16), UnitOfMeasure::Meter)),
    );

    // 6 м * 6 м = 36 м² >= 36 м² -> `Compliant`.
    ctx.set_spatial_result(
        EntityId(20),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Ok(qty_val(rat(6), UnitOfMeasure::Meter)),
    );
    // 5900 мм = 5.9 м -> 34.81 м² < 36 м² -> `NonCompliant`.
    ctx.set_spatial_result(
        EntityId(21),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Ok(qty_val(rat(5_900), UnitOfMeasure::Millimeter)),
    );
    // Явный сбой 3D-оракула (EntityId(22)) и отсутствие ответа оракула (EntityId(23)) -> `Indeterminate`.
    ctx.set_spatial_result(
        EntityId(22),
        SpatialPredicateKind::EgressExitDispersal,
        EvalVal::Err(EvalError::External(
            "повреждённая геометрия этажа".to_owned(),
        )),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(21), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(22), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(23), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(24), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет п. 4.3.3 СП 1.13130: вычет полного (двусторонние двери) или половинного полотна (односторонние).
#[test]
fn pilot4_sp1_4_3_3_corridor_width_one_sided_and_two_sided_doors() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT4)?;
    let rule = pilot.rule("sp_1_13130_4_3_3_corridor_width")?;
    let space_cls = pilot.class_id("Space")?;
    let role_esc = pilot.role_id(UpperRoleKind::EscapeRoute.code())?;
    let p_cw = pilot.prop_id("clear_width")?;
    let p_out = pilot.prop_id("has_outward_opening_doors")?;
    let p_two = pilot.prop_id("two_sided_doors")?;
    let p_leaf = pilot.prop_id("max_door_leaf_width")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    // Двусторонние двери (полотно 0.8 м): 1.8 - 0.8 = 1.0 м -> `Compliant`, 1.75 - 0.8 = 0.95 м -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(30),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_out, RuntimeValue::Bool(true))
            .with_prop(p_two, RuntimeValue::Bool(true))
            .with_prop(p_leaf, qty_val(frac(8, 10)?, UnitOfMeasure::Meter))
            .with_prop(p_cw, qty_val(frac(18, 10)?, UnitOfMeasure::Meter)),
    );
    ctx.insert_entity(
        EntityId(31),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_out, RuntimeValue::Bool(true))
            .with_prop(p_two, RuntimeValue::Bool(true))
            .with_prop(p_leaf, qty_val(frac(8, 10)?, UnitOfMeasure::Meter))
            .with_prop(p_cw, qty_val(frac(175, 100)?, UnitOfMeasure::Meter)),
    );
    // Односторонние двери (50% * 0.8 м = 0.4 м): 1.4 - 0.4 = 1.0 м -> `Compliant`, 1.35 - 0.4 = 0.95 м -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(32),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_out, RuntimeValue::Bool(true))
            .with_prop(p_two, RuntimeValue::Bool(false))
            .with_prop(p_leaf, qty_val(frac(8, 10)?, UnitOfMeasure::Meter))
            .with_prop(p_cw, qty_val(frac(14, 10)?, UnitOfMeasure::Meter)),
    );
    ctx.insert_entity(
        EntityId(33),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_out, RuntimeValue::Bool(true))
            .with_prop(p_two, RuntimeValue::Bool(false))
            .with_prop(p_leaf, qty_val(frac(8, 10)?, UnitOfMeasure::Meter))
            .with_prop(p_cw, qty_val(frac(135, 100)?, UnitOfMeasure::Meter)),
    );
    // Нет дверей, открывающихся в коридор -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(34),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_out, RuntimeValue::Bool(false)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(30), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(31), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(32), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(33), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(34), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет отсечение `Space` без роли `EscapeRoute` и отступление по `FireRiskCalculation` в п. 7.2.4.
#[test]
fn pilot4_sp1_table_16_missing_escape_role_and_fire_risk_waiver() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT4)?;
    let rule = pilot.rule("sp_1_13130_table_16_path_length")?;
    let space_cls = pilot.class_id("Space")?;
    let role_esc = pilot.role_id(UpperRoleKind::EscapeRoute.code())?;
    let p_deg = pilot.prop_id("fire_degree")?;
    let prop_density = pilot.prop_id("occupant_density")?;

    let mut proj = sample_project(Jurisdiction::Ru)?;
    proj.substantiations.push(SubstantiationRef {
        artifact_id: "SP1-RISK-7-2-4".to_owned(),
        kind: SubstantiationKind::FireRiskCalculation,
        basis_clause: "7.2.4".to_owned(),
        issued_on: Some(norm_date(2024, 9, 1)?),
    });
    let mut ctx = pilot.new_ctx_with_project(proj)?;

    // Помещение без роли `EscapeRoute` -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(40),
        EntityRecord::new(space_cls)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(
                prop_density,
                qty_val(frac(5, 2)?, UnitOfMeasure::PersonPerSquareMeter),
            ),
    );
    // Помещение с ролью `EscapeRoute` и превышением пути (90 м > 80 м) покрыто расчётом пожарного риска.
    ctx.insert_entity(
        EntityId(41),
        EntityRecord::new(space_cls)
            .with_role(role_esc)
            .with_prop(p_deg, RuntimeValue::Enum("I".to_owned()))
            .with_prop(
                prop_density,
                qty_val(frac(5, 2)?, UnitOfMeasure::PersonPerSquareMeter),
            ),
    );
    ctx.set_spatial_result(
        EntityId(41),
        SpatialPredicateKind::EgressPathLength,
        EvalVal::Ok(qty_val(rat(90), UnitOfMeasure::Meter)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(40), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    let waived = evaluate_rule(rule, EntityId(41), &ctx);
    assert_eq!(waived.status, ComplianceStatus::Compliant);
    assert!(waived.waived_by.is_some());
    Ok(())
}

// ============================================================================
// Группа 6: Пилот 5 — СН 3.02.12-2020 / СП 59.13330.2020 (доступность МГН)
// ============================================================================

/// Проверяет 3D-предикат площадки разворота Ø 1.5 м (`spatial.free_turning_circle`) в `BY` и `RU`.
#[test]
fn pilot5_accessibility_turning_circle_1_5m_spatial() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT5)?;
    let rule = pilot.rule("sn_3_02_12_turning_circle")?;
    let space_cls = pilot.class_id("Space")?;
    let role_acc = pilot.role_id(UpperRoleKind::AccessibleRoute.code())?;

    for jurisdiction in [Jurisdiction::By, Jurisdiction::Ru] {
        let mut ctx = pilot.new_ctx(jurisdiction)?;
        ctx.insert_entity(
            EntityId(10),
            EntityRecord::new(space_cls).with_role(role_acc),
        );
        ctx.insert_entity(
            EntityId(11),
            EntityRecord::new(space_cls).with_role(role_acc),
        );
        ctx.insert_entity(
            EntityId(12),
            EntityRecord::new(space_cls).with_role(role_acc),
        );
        // Помещение без роли `AccessibleRoute` -> `NotApplicable`.
        ctx.insert_entity(EntityId(13), EntityRecord::new(space_cls));

        ctx.set_spatial_result(
            EntityId(10),
            SpatialPredicateKind::FreeTurningCircle,
            EvalVal::Ok(RuntimeValue::Bool(true)),
        );
        ctx.set_spatial_result(
            EntityId(11),
            SpatialPredicateKind::FreeTurningCircle,
            EvalVal::Ok(RuntimeValue::Bool(false)),
        );
        // Для `EntityId(12)` результат оракула не задан -> Fail-Closed `Indeterminate`.

        assert_eq!(
            evaluate_rule(rule, EntityId(10), &ctx).status,
            ComplianceStatus::Compliant
        );
        assert_eq!(
            evaluate_rule(rule, EntityId(11), &ctx).status,
            ComplianceStatus::NonCompliant
        );
        assert_eq!(
            evaluate_rule(rule, EntityId(12), &ctx).status,
            ComplianceStatus::Indeterminate
        );
        assert_eq!(
            evaluate_rule(rule, EntityId(13), &ctx).status,
            ComplianceStatus::NotApplicable
        );
    }
    Ok(())
}

/// Проверяет ширину дверного проёма в свету для МГН (`clear_width >= 0.9 m`).
#[test]
fn pilot5_accessibility_door_clear_width_900mm() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT5)?;
    let rule = pilot.rule("sn_3_02_12_door_clear_width")?;
    let door_cls = pilot.class_id("Door")?;
    let role_acc = pilot.role_id(UpperRoleKind::AccessibleRoute.code())?;
    let p_cw = pilot.prop_id("clear_width")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    ctx.insert_entity(
        EntityId(20),
        EntityRecord::new(door_cls)
            .with_role(role_acc)
            .with_prop(p_cw, qty_val(rat(900), UnitOfMeasure::Millimeter)),
    );
    ctx.insert_entity(
        EntityId(21),
        EntityRecord::new(door_cls)
            .with_role(role_acc)
            .with_prop(p_cw, qty_val(rat(890), UnitOfMeasure::Millimeter)),
    );
    ctx.insert_entity(
        EntityId(22),
        EntityRecord::new(door_cls).with_role(role_acc),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(21), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(22), &ctx).status,
        ComplianceStatus::InsufficientInformation
    );
    Ok(())
}

/// Проверяет уклон пандусов (`<= 50 permille` при высоте > 0.2 м и `<= 80 permille` при высоте <= 0.2 м).
#[test]
fn pilot5_accessibility_ramp_slope_50_and_80_permille_with_exclude_when() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT5)?;
    let rule_std = pilot.rule("sn_3_02_12_ramp_slope_standard")?;
    let rule_short = pilot.rule("sn_3_02_12_ramp_slope_short")?;
    let ramp_cls = pilot.class_id("Ramp")?;
    let role_acc = pilot.role_id(UpperRoleKind::AccessibleRoute.code())?;
    let p_rise = pilot.prop_id("rise_height")?;
    let p_slope = pilot.prop_id("slope")?;

    let slope_val = |permille: i64| RuntimeValue::Quantity {
        value: rat(permille),
        quantity: PhysicalQuantity::Slope,
        unit: UnitOfMeasure::Permille,
    };

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // Основной пандус (высота 0.5 м > 0.2 м): 50‰ -> `Compliant`, 60‰ -> `NonCompliant`; `short` -> `NotApplicable`.
    ctx.insert_entity(
        EntityId(30),
        EntityRecord::new(ramp_cls)
            .with_role(role_acc)
            .with_prop(p_rise, qty_val(frac(1, 2)?, UnitOfMeasure::Meter))
            .with_prop(p_slope, slope_val(50)),
    );
    ctx.insert_entity(
        EntityId(31),
        EntityRecord::new(ramp_cls)
            .with_role(role_acc)
            .with_prop(p_rise, qty_val(frac(1, 2)?, UnitOfMeasure::Meter))
            .with_prop(p_slope, slope_val(60)),
    );
    // Короткий пандус (высота ровно 0.2 м <= 0.2 м): `standard` исключён через `exclude_when` (`NotApplicable`),
    // а `short` допускает до 80‰ (`Compliant` при 80‰, `NonCompliant` при 85‰).
    ctx.insert_entity(
        EntityId(32),
        EntityRecord::new(ramp_cls)
            .with_role(role_acc)
            .with_prop(p_rise, qty_val(frac(2, 10)?, UnitOfMeasure::Meter))
            .with_prop(p_slope, slope_val(80)),
    );
    ctx.insert_entity(
        EntityId(33),
        EntityRecord::new(ramp_cls)
            .with_role(role_acc)
            .with_prop(p_rise, qty_val(frac(2, 10)?, UnitOfMeasure::Meter))
            .with_prop(p_slope, slope_val(85)),
    );

    assert_eq!(
        evaluate_rule(rule_std, EntityId(30), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule_short, EntityId(30), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    assert_eq!(
        evaluate_rule(rule_std, EntityId(31), &ctx).status,
        ComplianceStatus::NonCompliant
    );

    assert_eq!(
        evaluate_rule(rule_std, EntityId(32), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    assert_eq!(
        evaluate_rule(rule_short, EntityId(32), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule_short, EntityId(33), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    Ok(())
}

// ============================================================================
// Группа 7: Пилот 6 — ПУЭ / СН 4.04.01-2019 (MEP запреты, зазоры, manual)
// ============================================================================

/// Проверяет запрет размещения арматуры в электрощитовой (`must_not` + `spatial.contained_in`).
#[test]
fn pilot6_mep_must_not_valve_in_electrical_room() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT6)?;
    let rule = pilot.rule("mep_no_valve_in_electrical_room")?;
    let valve_cls = pilot.class_id("Valve")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    ctx.insert_entity(EntityId(10), EntityRecord::new(valve_cls));
    ctx.insert_entity(EntityId(11), EntityRecord::new(valve_cls));
    ctx.insert_entity(EntityId(12), EntityRecord::new(valve_cls));

    // Арматура внутри электрощитовой (`ContainedIn = true`) -> запрет нарушен (`NonCompliant`).
    ctx.set_spatial_result(
        EntityId(10),
        SpatialPredicateKind::ContainedIn,
        EvalVal::Ok(RuntimeValue::Bool(true)),
    );
    // Арматура вне электрощитовой (`ContainedIn = false`) -> запрет соблюдён (`Compliant`).
    ctx.set_spatial_result(
        EntityId(11),
        SpatialPredicateKind::ContainedIn,
        EvalVal::Ok(RuntimeValue::Bool(false)),
    );
    // Сбой геометрии под `must_not` остаётся Fail-Closed (`Indeterminate`).
    ctx.set_spatial_result(
        EntityId(12),
        SpatialPredicateKind::ContainedIn,
        EvalVal::Err(EvalError::External("нет B-Rep/меша арматуры".to_owned())),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(10), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(11), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(12), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    Ok(())
}

/// Проверяет минимальный зазор трубопровода до кабеля (`spatial.clear_distance >= 100 mm`).
#[test]
fn pilot6_mep_pipe_cable_clear_distance_100mm() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT6)?;
    let rule = pilot.rule("mep_pipe_cable_clear_distance")?;
    let pipe_cls = pilot.class_id("Pipe")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::Ru)?;
    for eid in [EntityId(20), EntityId(21), EntityId(22), EntityId(23)] {
        ctx.insert_entity(eid, EntityRecord::new(pipe_cls));
    }

    ctx.set_spatial_result(
        EntityId(20),
        SpatialPredicateKind::ClearDistance,
        EvalVal::Ok(qty_val(rat(100), UnitOfMeasure::Millimeter)),
    );
    ctx.set_spatial_result(
        EntityId(21),
        SpatialPredicateKind::ClearDistance,
        EvalVal::Ok(qty_val(frac(12, 100)?, UnitOfMeasure::Meter)),
    );
    ctx.set_spatial_result(
        EntityId(22),
        SpatialPredicateKind::ClearDistance,
        EvalVal::Ok(qty_val(rat(99), UnitOfMeasure::Millimeter)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(20), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(21), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(22), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(23), &ctx).status,
        ComplianceStatus::Indeterminate
    );
    Ok(())
}

/// Проверяет запрет транзита через электрощитовую и исключение `exclude_when: serves_electrical_room`.
#[test]
fn pilot6_mep_transit_through_electrical_room_and_exclude_when() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT6)?;
    let rule = pilot.rule("mep_no_transit_through_electrical_room")?;
    let pipe_cls = pilot.class_id("Pipe")?;
    let duct_cls = pilot.class_id("Duct")?;
    let p_serves = pilot.prop_id("serves_electrical_room")?;

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    // Транзитная труба (`serves = false`, `TransitThrough = true`) -> `NonCompliant`.
    ctx.insert_entity(
        EntityId(30),
        EntityRecord::new(pipe_cls).with_prop(p_serves, RuntimeValue::Bool(false)),
    );
    ctx.set_spatial_result(
        EntityId(30),
        SpatialPredicateKind::TransitThrough,
        EvalVal::Ok(RuntimeValue::Bool(true)),
    );

    // Воздуховод не проходит транзитом (`serves = false`, `TransitThrough = false`) -> `Compliant`.
    ctx.insert_entity(
        EntityId(31),
        EntityRecord::new(duct_cls).with_prop(p_serves, RuntimeValue::Bool(false)),
    );
    ctx.set_spatial_result(
        EntityId(31),
        SpatialPredicateKind::TransitThrough,
        EvalVal::Ok(RuntimeValue::Bool(false)),
    );

    // Труба обслуживает саму электрощитовую (`serves = true`) -> `exclude_when` -> `NotApplicable`
    // даже без вызова 3D-оракула.
    ctx.insert_entity(
        EntityId(32),
        EntityRecord::new(pipe_cls).with_prop(p_serves, RuntimeValue::Bool(true)),
    );

    assert_eq!(
        evaluate_rule(rule, EntityId(30), &ctx).status,
        ComplianceStatus::NonCompliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(31), &ctx).status,
        ComplianceStatus::Compliant
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(32), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}

/// Проверяет документарную ручную проверку `manual` (`verifiability: document_only` -> `HumanRequired`).
#[test]
fn pilot6_mep_manual_document_only_human_required() -> TestResult {
    let pilot = compile_pilot(FILE_PILOT6)?;
    let rule = pilot.rule("mep_electrical_room_sealing_manual")?;
    let space_cls = pilot.class_id("Space")?;
    let role_el = pilot.role_id(UpperRoleKind::ElectricalRoom.code())?;

    // Проверяем сохранение русской инструкции и списка требуемых артефактов в `Core IR`.
    match &rule.body {
        RuleBody::ManualCheck {
            instruction_ru,
            required_evidence,
        } => {
            assert!(instruction_ru.contains("герметизации"));
            assert_eq!(
                required_evidence,
                &vec![
                    "cable_sealing_spec".to_owned(),
                    "hidden_works_act".to_owned()
                ]
            );
        }
        other => return Err(format!("ожидалось RuleBody::ManualCheck, получено {other:?}").into()),
    }

    let mut ctx = pilot.new_ctx(Jurisdiction::By)?;
    ctx.insert_entity(
        EntityId(40),
        EntityRecord::new(space_cls).with_role(role_el),
    );
    ctx.insert_entity(EntityId(41), EntityRecord::new(space_cls));

    assert_eq!(
        evaluate_rule(rule, EntityId(40), &ctx).status,
        ComplianceStatus::HumanRequired
    );
    assert_eq!(
        evaluate_rule(rule, EntityId(41), &ctx).status,
        ComplianceStatus::NotApplicable
    );
    Ok(())
}
