//! Детерминированный экспорт `T-Box` онтологии `NormaCore` в `OWL 2` (`Turtle 1.1`) и `SKOS`.
//!
//! Исключает мягко удалённые (`Deleted`) классы и роли, сортирует все сущности и предикаты по ID,
//! валидирует и нормализует `base_iri` и строго экранирует строковые литералы и `IRIREF`.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::hash::Hash;

use rustc_hash::FxHashMap;

use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::ontology::graph::OntologyGraph;
use crate::ontology::types::{
    ClassDefinition, PropertyDefinition, PropertyType, RelationDefinition, RoleDefinition,
};

/// Базовый `IRI` по умолчанию, подставляемый при пустом `base_iri`.
const DEFAULT_BASE_IRI: &str = "https://normacore.org/ontology#";

/// Локальный идентификатор концепт-схемы в экспорте `SKOS`.
const SKOS_SCHEME_LOCAL: &str = "NormaCoreScheme";

/// Реестр детерминированных префиксных имён `nc:<local>` без коллизий в `Turtle 1.1`.
struct NameRegistry {
    /// Карта префиксных имён активных классов.
    classes: FxHashMap<ClassId, String>,
    /// Карта префиксных имён активных ролей.
    roles: FxHashMap<RoleId, String>,
    /// Карта префиксных имён свойств.
    properties: FxHashMap<PropId, String>,
    /// Карта префиксных имён типизированных связей.
    relations: FxHashMap<RelationId, String>,
}

impl NameRegistry {
    /// Строит бесколлизионную карту имён `nc:...` в отсортированном по ID порядке.
    fn build(
        classes: &[&ClassDefinition],
        roles: &[&RoleDefinition],
        properties: &[&PropertyDefinition],
        relations: &[&RelationDefinition],
        reserve_skos_scheme: bool,
    ) -> Self {
        let mut used = HashSet::new();
        if reserve_skos_scheme {
            used.insert(SKOS_SCHEME_LOCAL.to_owned());
        }
        Self {
            classes: map_names(classes, |c| (c.id, &c.code, c.id.0), "class", &mut used),
            roles: map_names(roles, |r| (r.id, &r.code, r.id.0), "role", &mut used),
            properties: map_names(properties, |p| (p.id, &p.code, p.id.0), "prop", &mut used),
            relations: map_names(relations, |r| (r.id, &r.code, r.id.0), "rel", &mut used),
        }
    }
}

/// Экспортирует подмножество `OWL 2` из `OntologyGraph` в детерминированный `Turtle 1.1`.
#[must_use]
pub fn export_owl_turtle(graph: &OntologyGraph, base_iri: &str) -> String {
    let (prefix_iri, ontology_iri) = normalize_base_iri(base_iri);
    let (classes, roles, properties, relations) = collect_sorted_entities(graph);
    let names = NameRegistry::build(&classes, &roles, &properties, &relations, false);

    let mut out = String::with_capacity(1024 + classes.len().saturating_mul(160));
    out.push_str(
        "@prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
         @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
         @prefix skos: <http://www.w3.org/2004/02/skos/core#> .\n\
         @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
    );
    let _ = writeln!(out, "@prefix nc: <{prefix_iri}> .\n");
    let _ = writeln!(out, "<{ontology_iri}> a owl:Ontology .");

    // 1. Классы онтологии (`owl:Class`).
    for cls in &classes {
        let Some(subj) = names.classes.get(&cls.id) else {
            continue;
        };
        let mut stmts = vec![
            "a owl:Class".to_owned(),
            format!("rdfs:label \"{}\"@ru", escape_turtle_string(&cls.label_ru)),
        ];
        push_iri_list(
            &mut stmts,
            "rdfs:subClassOf",
            cls.parents.iter().map(|e| e.parent),
            &names.classes,
        );
        push_iri_list(
            &mut stmts,
            "owl:disjointWith",
            cls.disjoint_with.iter().copied(),
            &names.classes,
        );
        push_iri_list(
            &mut stmts,
            "owl:equivalentClass",
            cls.equivalent_to.iter().copied(),
            &names.classes,
        );
        push_exact_matches(&mut stmts, &cls.external_uris);
        write_turtle_block(&mut out, subj, &stmts);
    }

    // 2. Нормативные роли (`owl:Class` с иерархией и несовместимостью).
    for role in &roles {
        let Some(subj) = names.roles.get(&role.id) else {
            continue;
        };
        let mut stmts = vec![
            "a owl:Class".to_owned(),
            format!("rdfs:label \"{}\"@ru", escape_turtle_string(&role.label_ru)),
        ];
        push_iri_list(
            &mut stmts,
            "rdfs:subClassOf",
            role.parents.iter().copied(),
            &names.roles,
        );
        push_iri_list(
            &mut stmts,
            "owl:disjointWith",
            role.disjoint_with.iter().copied(),
            &names.roles,
        );
        push_exact_matches(&mut stmts, &role.external_uris);
        write_turtle_block(&mut out, subj, &stmts);
    }

    // 3. Свойства (`owl:DatatypeProperty`).
    for prop in &properties {
        let Some(subj) = names.properties.get(&prop.id) else {
            continue;
        };
        let mut stmts = vec![
            "a owl:DatatypeProperty".to_owned(),
            format!("rdfs:label \"{}\"@ru", escape_turtle_string(&prop.label_ru)),
        ];
        if let Some(owner) = prop.owner_class
            && let Some(owner_name) = names.classes.get(&owner)
        {
            stmts.push(format!("rdfs:domain {owner_name}"));
        }
        stmts.push(format!("rdfs:range {}", xsd_datatype(&prop.value_type)));
        push_exact_matches(&mut stmts, &prop.external_uris);
        write_turtle_block(&mut out, subj, &stmts);
    }

    // 4. Типизированные связи (`owl:ObjectProperty`).
    for rel in &relations {
        let Some(subj) = names.relations.get(&rel.id) else {
            continue;
        };
        let mut stmts = vec![
            "a owl:ObjectProperty".to_owned(),
            format!("rdfs:label \"{}\"@ru", escape_turtle_string(&rel.label_ru)),
        ];
        push_iri_list(
            &mut stmts,
            "rdfs:domain",
            rel.domain_scope.include_classes.iter().copied(),
            &names.classes,
        );
        push_iri_list(
            &mut stmts,
            "rdfs:range",
            rel.range_scope.include_classes.iter().copied(),
            &names.classes,
        );
        if let Some(inv_id) = rel.inverse
            && let Some(inv_name) = names.relations.get(&inv_id)
        {
            stmts.push(format!("owl:inverseOf {inv_name}"));
        }
        push_exact_matches(&mut stmts, &rel.external_uris);
        write_turtle_block(&mut out, subj, &stmts);
    }
    out
}

/// Экспортирует активные классы и роли `OntologyGraph` в детерминированный `SKOS` (`Turtle 1.1`).
#[must_use]
pub fn export_skos_turtle(graph: &OntologyGraph, base_iri: &str) -> String {
    let (prefix_iri, _) = normalize_base_iri(base_iri);
    let (classes, roles, properties, relations) = collect_sorted_entities(graph);
    let names = NameRegistry::build(&classes, &roles, &properties, &relations, true);

    let mut out = String::with_capacity(512 + classes.len().saturating_mul(140));
    out.push_str(
        "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
         @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
         @prefix skos: <http://www.w3.org/2004/02/skos/core#> .\n",
    );
    let _ = writeln!(out, "@prefix nc: <{prefix_iri}> .\n");
    let _ = writeln!(
        out,
        "nc:{SKOS_SCHEME_LOCAL} a skos:ConceptScheme ;\n    skos:prefLabel \"Онтология NormaCore\"@ru ."
    );

    for cls in &classes {
        if let Some(subj) = names.classes.get(&cls.id) {
            emit_skos_concept(
                &mut out,
                subj,
                &cls.code,
                &cls.label_ru,
                cls.parents.iter().map(|e| e.parent),
                &names.classes,
                &cls.external_uris,
            );
        }
    }
    for role in &roles {
        if let Some(subj) = names.roles.get(&role.id) {
            emit_skos_concept(
                &mut out,
                subj,
                &role.code,
                &role.label_ru,
                role.parents.iter().copied(),
                &names.roles,
                &role.external_uris,
            );
        }
    }
    out
}

/// Нормализует `base_iri` в пару `(prefix_iri, ontology_iri)` с защитой синтаксиса `IRIREF`.
pub(crate) fn normalize_base_iri(base_iri: &str) -> (String, String) {
    let trimmed = base_iri.trim();
    let raw = if trimmed.is_empty() {
        DEFAULT_BASE_IRI
    } else {
        trimmed
    };
    let mut prefix = percent_encode_iri(raw);
    if !prefix.ends_with('#') && !prefix.ends_with('/') {
        prefix.push('#');
    }
    let ontology = prefix
        .strip_suffix('#')
        .filter(|s| !s.is_empty())
        .unwrap_or(&prefix)
        .to_owned();
    (prefix, ontology)
}

/// Присваивает элементам уникальные `Turtle` префиксные имена `nc:...`.
fn map_names<T, Id: Copy + Eq + Hash>(
    items: &[&T],
    extract: impl Fn(&T) -> (Id, &str, u32),
    fallback_prefix: &str,
    used: &mut HashSet<String>,
) -> FxHashMap<Id, String> {
    let mut map = FxHashMap::default();
    for item in items {
        let (id, code, raw_id) = extract(item);
        let local = if is_valid_pn_local(code) && !used.contains(code) {
            code.to_owned()
        } else {
            let mut cand = format!("{fallback_prefix}_{raw_id}");
            let mut suffix = 1u64;
            while used.contains(&cand) {
                cand = format!("{fallback_prefix}_{raw_id}_{suffix}");
                suffix += 1;
            }
            cand
        };
        used.insert(local.clone());
        map.insert(id, format!("nc:{local}"));
    }
    map
}

/// Записывает один концепт `skos:Concept` с родителями `skos:broader` или `skos:topConceptOf`.
fn emit_skos_concept<Id: Copy + Ord + Hash>(
    out: &mut String,
    subject: &str,
    code: &str,
    label_ru: &str,
    parents: impl Iterator<Item = Id>,
    names: &FxHashMap<Id, String>,
    external_uris: &[String],
) {
    let mut stmts = vec![
        "a skos:Concept".to_owned(),
        format!("skos:inScheme nc:{SKOS_SCHEME_LOCAL}"),
        format!("skos:prefLabel \"{}\"@ru", escape_turtle_string(label_ru)),
        format!("skos:notation \"{}\"", escape_turtle_string(code)),
    ];
    let before = stmts.len();
    push_iri_list(&mut stmts, "skos:broader", parents, names);
    if stmts.len() == before {
        stmts.push(format!("skos:topConceptOf nc:{SKOS_SCHEME_LOCAL}"));
    }
    push_exact_matches(&mut stmts, external_uris);
    write_turtle_block(out, subject, &stmts);
}

/// Собирает отсортированные по ID списки активных классов/ролей и всех свойств/связей.
fn collect_sorted_entities(
    graph: &OntologyGraph,
) -> (
    Vec<&ClassDefinition>,
    Vec<&RoleDefinition>,
    Vec<&PropertyDefinition>,
    Vec<&RelationDefinition>,
) {
    let mut classes: Vec<_> = graph.classes().iter().filter(|c| !c.is_deleted()).collect();
    classes.sort_unstable_by_key(|c| c.id);
    let mut roles: Vec<_> = graph.roles().iter().filter(|r| !r.is_deleted()).collect();
    roles.sort_unstable_by_key(|r| r.id);
    let mut properties: Vec<_> = graph.properties().iter().collect();
    properties.sort_unstable_by_key(|p| p.id);
    let mut relations: Vec<_> = graph.relations().iter().collect();
    relations.sort_unstable_by_key(|r| r.id);
    (classes, roles, properties, relations)
}

/// Добавляет отсортированный дедуплицированный предикат со списком `IRI` из карты имён.
fn push_iri_list<Id: Copy + Ord + Hash>(
    stmts: &mut Vec<String>,
    predicate: &str,
    ids: impl Iterator<Item = Id>,
    names: &FxHashMap<Id, String>,
) {
    let mut sorted: Vec<Id> = ids.filter(|id| names.contains_key(id)).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return;
    }
    let joined: Vec<&str> = sorted
        .iter()
        .filter_map(|id| names.get(id).map(String::as_str))
        .collect();
    if !joined.is_empty() {
        stmts.push(format!("{predicate} {}", joined.join(", ")));
    }
}

/// Добавляет отсортированный список внешних ссылок `skos:exactMatch`.
fn push_exact_matches(stmts: &mut Vec<String>, external_uris: &[String]) {
    let mut uris: Vec<&str> = external_uris
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    uris.sort_unstable();
    uris.dedup();
    if !uris.is_empty() {
        let refs: Vec<String> = uris
            .into_iter()
            .map(|u| format!("<{}>", percent_encode_iri(u)))
            .collect();
        stmts.push(format!("skos:exactMatch {}", refs.join(", ")));
    }
}

/// Записывает один `Turtle`-блок субъекта с отступами и корректной пунктуацией `;` / `.`.
fn write_turtle_block(out: &mut String, subject: &str, stmts: &[String]) {
    if stmts.is_empty() {
        return;
    }
    let _ = writeln!(out);
    for (idx, stmt) in stmts.iter().enumerate() {
        let sep = if idx + 1 == stmts.len() { "." } else { ";" };
        if idx == 0 {
            let _ = writeln!(out, "{subject} {stmt} {sep}");
        } else {
            let _ = writeln!(out, "    {stmt} {sep}");
        }
    }
}

/// Сопоставляет тип свойства `NormaCore` базовому типу данных `XSD`.
const fn xsd_datatype(value_type: &PropertyType) -> &'static str {
    match value_type {
        PropertyType::ScalarQuantity { .. } | PropertyType::Range { .. } => "xsd:decimal",
        PropertyType::ScalarInt => "xsd:integer",
        PropertyType::ScalarBool => "xsd:boolean",
        PropertyType::ScalarDate => "xsd:date",
        PropertyType::ScalarString
        | PropertyType::ScalarEnum { .. }
        | PropertyType::Array { .. }
        | PropertyType::Struct { .. } => "xsd:string",
    }
}

/// Проверяет, является ли код безопасным `ASCII` локальным именем `PN_LOCAL` в `Turtle 1.1`.
fn is_valid_pn_local(code: &str) -> bool {
    let mut bytes = code.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Экранирует строковый литерал в соответствии со спецификацией `Turtle 1.1`.
fn escape_turtle_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < '\x20' || c == '\x7f' => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

/// Выполняет percent-кодирование запрещённых в `Turtle 1.1` `IRIREF` символов.
fn percent_encode_iri(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut utf8_buf = [0u8; 4];
    for ch in input.chars() {
        let forbidden =
            ch <= '\x20' || matches!(ch, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\');
        if forbidden {
            for &byte in ch.encode_utf8(&mut utf8_buf).as_bytes() {
                let _ = write!(out, "%{byte:02X}");
            }
        } else {
            out.push(ch);
        }
    }
    out
}
