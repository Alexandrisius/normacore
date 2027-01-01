//! Тесты покомпонентного сравнения `FireResistanceRating::meets` и типа `PropertyType::FireRating`.

use normacore_core::{
    ClassPropertyBinding, FireResistanceRating, JurisdictionProfile, OntologyGraph, PropertyType,
    PropertyValue, TBoxValidator, UpperRootKind, export_owl_jsonld, export_owl_turtle,
    import_owl_jsonld,
};

/// Удобный конструктор `FireResistanceRating` из 5 опциональных пределов.
const fn rating(
    load: Option<u16>,
    integrity: Option<u16>,
    insulation: Option<u16>,
    radiation: Option<u16>,
    smoke: Option<u16>,
) -> FireResistanceRating {
    FireResistanceRating {
        r: load,
        e: integrity,
        i: insulation,
        w: radiation,
        s: smoke,
    }
}

#[test]
fn fire_rating_meets_componentwise_not_lexicographic() {
    let wall_rei_150 = rating(Some(150), Some(150), Some(150), None, None);
    let wall_rei_120 = rating(Some(120), Some(120), Some(120), None, None);
    let no_insulation = rating(Some(150), Some(150), None, None, None);
    let high_r_low_e = rating(Some(180), Some(60), Some(60), None, None);
    let smoke_door_60 = rating(None, Some(60), Some(60), None, Some(60));
    let fire_door_60 = rating(None, Some(60), Some(60), None, None);
    let empty = FireResistanceRating::default();

    assert!(wall_rei_150.meets(wall_rei_120));
    assert!(wall_rei_120.meets(wall_rei_120));
    assert!(!wall_rei_120.meets(wall_rei_150));
    // Кейс против лексикографического Ord: R=180 > R=120, но E=60 < E=120.
    assert!(
        high_r_low_e > wall_rei_120,
        "derived Ord лексикографический"
    );
    assert!(
        !high_r_low_e.meets(wall_rei_120),
        "meets обязан быть покомпонентным"
    );
    // Отсутствующий компонент I не удовлетворяет требованию REI.
    assert!(!no_insulation.meets(wall_rei_120));
    // Более строгий EIS 60 удовлетворяет EI 60, обратное неверно.
    assert!(smoke_door_60.meets(fire_door_60));
    assert!(!fire_door_60.meets(smoke_door_60));
    // Компонент W (плотность теплового потока): REW 60 покрывает EW 45, но не покрывает EW 90 и REI 60.
    let glass_rew_60 = rating(Some(60), Some(60), None, Some(60), None);
    let req_ew_45 = rating(None, Some(45), None, Some(45), None);
    let req_ew_90 = rating(None, Some(60), None, Some(90), None);
    assert!(glass_rew_60.meets(req_ew_45));
    assert!(!glass_rew_60.meets(req_ew_90));
    assert!(!glass_rew_60.meets(fire_door_60));
    assert!(!wall_rei_150.meets(req_ew_45));
    // Пустое требование выполняется любым пределом.
    assert!(empty.meets(empty));
    assert!(no_insulation.meets(empty));
    assert!(!empty.meets(fire_door_60));
}

#[test]
fn property_type_fire_rating_validates_and_roundtrips_owl() {
    let mut graph = OntologyGraph::with_upper_ontology();
    let wall_id = graph
        .root_class_id(UpperRootKind::Wall)
        .expect("корень Wall");

    let pid = graph
        .add_property(
            "fire_resistance_rating",
            "Предел огнестойкости конструкции",
            PropertyType::FireRating,
            None,
            JurisdictionProfile::Global,
            Some(wall_id),
        )
        .expect("регистрация свойства FireRating");

    graph
        .bind_class_property(
            wall_id,
            ClassPropertyBinding {
                prop_id: pid,
                required: false,
                default_value: Some(PropertyValue::FireRating(rating(
                    Some(90),
                    Some(90),
                    Some(90),
                    None,
                    None,
                ))),
                override_type_constraint: Some(PropertyType::FireRating),
            },
        )
        .expect("привязка свойства");

    assert!(PropertyType::FireRating.has_valid_units());
    let report = TBoxValidator::validate(&graph);
    assert!(
        report.is_valid,
        "PropertyType::FireRating с FireRating default обязан валидироваться: {report:?}"
    );

    let turtle = export_owl_turtle(&graph, "https://normacore.dev/ont#");
    assert!(turtle.contains("fire_resistance_rating"));
    assert!(turtle.contains("xsd:string"));

    let jsonld = export_owl_jsonld(&graph, "https://normacore.dev/ont#");
    let imported = import_owl_jsonld(&jsonld).expect("импорт JSON-LD");
    assert_eq!(
        imported.property(pid).expect("свойство").value_type,
        PropertyType::FireRating
    );

    // Негативный тест TBoxValidator: `default_value` типа `Int(60)` несовместим с `FireRating`.
    graph
        .bind_class_property(
            wall_id,
            ClassPropertyBinding {
                prop_id: pid,
                required: false,
                default_value: Some(PropertyValue::Int(60)),
                override_type_constraint: Some(PropertyType::FireRating),
            },
        )
        .expect("привязка с неверным типом default_value");
    let bad_report = TBoxValidator::validate(&graph);
    assert!(
        !bad_report.is_valid,
        "несовместимый default_value Int(60) для PropertyType::FireRating обязан отклоняться"
    );
}
