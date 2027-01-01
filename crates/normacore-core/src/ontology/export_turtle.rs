//! Детерминированный экспорт `T-Box` онтологии `NormaCore` в `OWL 2` (`Turtle 1.1`) и `SKOS`.
//!
//! Исключает мягко удалённые (`Deleted`) классы и роли, сортирует все сущности и предикаты по ID,
//! валидирует и нормализует `base_iri` и строго экранирует строковые литералы и `IRIREF`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::Hash;

use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::ontology::graph::OntologyGraph;
use crate::ontology::types::{
    ClassDefinition, PropertyDefinition, PropertyType, RelationDefinition, RoleDefinition,
};

/// Базовый `IRI` по умолчанию, подставляемый при пустом или невалидном `base_iri`.
const DEFAULT_BASE_IRI: &str = "https://normacore.org/ontology#";

/// Локальный идентификатор концепт-схемы в экспорте `SKOS`.
const SKOS_SCHEME_LOCAL: &str = "NormaCoreScheme";

/// Реестр детерминированных префиксных имён `nc:<local>` без коллизий в `Turtle 1.1`.
struct NameRegistry {
    /// Карта префиксных имён активных классов (`SipHash` для защиты от `HashDoS`).
    classes: HashMap<ClassId, String>,
    /// Карта префиксных имён активных ролей.
    roles: HashMap<RoleId, String>,
    /// Карта префиксных имён свойств.
    properties: HashMap<PropId, String>,
    /// Карта префиксных имён типизированных связей.
    relations: HashMap<RelationId, String>,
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

    let (cn, rn) = (&names.classes, &names.roles);

    // 1. Классы онтологии (`owl:Class`).
    for cls in &classes {
        let Some(subj) = cn.get(&cls.id) else {
            continue;
        };
        let mut stmts = init_stmts("owl:Class", &cls.label_ru);
        let ps = cls.parents.iter().map(|e| e.parent);
        push_iri_list(&mut stmts, "rdfs:subClassOf", ps, cn);
        for (pred, ids) in [
            ("owl:disjointWith", &cls.disjoint_with),
            ("owl:equivalentClass", &cls.equivalent_to),
        ] {
            push_iri_list(&mut stmts, pred, ids.iter().copied(), cn);
        }
        finish_block(&mut out, subj, stmts, &cls.external_uris);
    }

    // 2. Нормативные роли (`owl:Class` с иерархией и несовместимостью).
    for role in &roles {
        let Some(subj) = rn.get(&role.id) else {
            continue;
        };
        let mut stmts = init_stmts("owl:Class", &role.label_ru);
        for (pred, ids) in [
            ("rdfs:subClassOf", &role.parents),
            ("owl:disjointWith", &role.disjoint_with),
        ] {
            push_iri_list(&mut stmts, pred, ids.iter().copied(), rn);
        }
        finish_block(&mut out, subj, stmts, &role.external_uris);
    }

    // 3. Свойства (`owl:DatatypeProperty`).
    for prop in &properties {
        let Some(subj) = names.properties.get(&prop.id) else {
            continue;
        };
        let mut stmts = init_stmts("owl:DatatypeProperty", &prop.label_ru);
        if let Some(owner) = prop.owner_class
            && let Some(owner_name) = cn.get(&owner)
        {
            stmts.push(format!("rdfs:domain {owner_name}"));
        }
        stmts.push(format!("rdfs:range {}", xsd_datatype(&prop.value_type)));
        finish_block(&mut out, subj, stmts, &prop.external_uris);
    }

    // 4. Типизированные связи (`owl:ObjectProperty`).
    for rel in &relations {
        let Some(subj) = names.relations.get(&rel.id) else {
            continue;
        };
        let mut stmts = init_stmts("owl:ObjectProperty", &rel.label_ru);
        for (pred, sc) in [
            ("rdfs:domain", &rel.domain_scope),
            ("rdfs:range", &rel.range_scope),
        ] {
            let ids = sc.include_classes.iter().copied();
            push_scope_classes(&mut stmts, pred, ids, cn);
        }
        if let Some(inv_id) = rel.inverse
            && let Some(inv_name) = names.relations.get(&inv_id)
        {
            stmts.push(format!("owl:inverseOf {inv_name}"));
        }
        finish_block(&mut out, subj, stmts, &rel.external_uris);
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
            let ps = cls.parents.iter().map(|e| e.parent);
            let m = (
                cls.code.as_str(),
                cls.label_ru.as_str(),
                cls.external_uris.as_slice(),
            );
            emit_skos_concept(&mut out, subj, m, ps, &names.classes);
        }
    }
    for role in &roles {
        if let Some(subj) = names.roles.get(&role.id) {
            let ps = role.parents.iter().copied();
            let m = (
                role.code.as_str(),
                role.label_ru.as_str(),
                role.external_uris.as_slice(),
            );
            emit_skos_concept(&mut out, subj, m, ps, &names.roles);
        }
    }
    out
}

/// Проверяет наличие валидной схемы `URI` по `RFC 3986` и непустого тела после `:`.
fn has_valid_uri_scheme(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    let mut bytes = scheme.bytes();
    let valid_scheme = bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    valid_scheme
        && rest
            .chars()
            .any(|c| !c.is_control() && !c.is_whitespace() && c != '#')
}

/// Нормализует `base_iri` в пару `(prefix_iri, ontology_iri)` с проверкой схемы `RFC 3986`
/// и защитой синтаксиса `IRIREF`.
pub(crate) fn normalize_base_iri(base_iri: &str) -> (String, String) {
    let trimmed = base_iri.trim_matches(|c: char| c.is_whitespace() || c.is_control());
    let candidate = trimmed
        .find('#')
        .and_then(|pos| trimmed.get(..=pos))
        .unwrap_or(trimmed);
    let raw = if has_valid_uri_scheme(candidate) {
        candidate
    } else {
        DEFAULT_BASE_IRI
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
) -> HashMap<Id, String> {
    let mut map = HashMap::with_capacity(items.len());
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

/// Формирует базовые предикаты `a <type>` и `rdfs:label` для `Turtle`-блока.
fn init_stmts(rdf_type: &str, label_ru: &str) -> Vec<String> {
    vec![
        format!("a {rdf_type}"),
        format!("rdfs:label \"{}\"@ru", escape_turtle_string(label_ru)),
    ]
}

/// Записывает один концепт `skos:Concept` с родителями `skos:broader` или `skos:topConceptOf`.
fn emit_skos_concept<Id: Copy + Ord + Hash>(
    out: &mut String,
    subject: &str,
    meta: (&str, &str, &[String]),
    parents: impl Iterator<Item = Id>,
    names: &HashMap<Id, String>,
) {
    let (code, label_ru, external_uris) = meta;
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
    finish_block(out, subject, stmts, external_uris);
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

/// Собирает отсортированный дедуплицированный список префиксных имён из карты имён.
fn resolve_sorted_names<Id: Copy + Ord + Hash>(
    ids: impl Iterator<Item = Id>,
    names: &HashMap<Id, String>,
) -> Vec<&str> {
    let mut sorted: Vec<Id> = ids.filter(|id| names.contains_key(id)).collect();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
        .into_iter()
        .filter_map(|id| names.get(&id).map(String::as_str))
        .collect()
}

/// Добавляет отсортированный дедуплицированный предикат со списком `IRI` из карты имён.
fn push_iri_list<Id: Copy + Ord + Hash>(
    stmts: &mut Vec<String>,
    predicate: &str,
    ids: impl Iterator<Item = Id>,
    names: &HashMap<Id, String>,
) {
    let joined = resolve_sorted_names(ids, names);
    if !joined.is_empty() {
        stmts.push(format!("{predicate} {}", joined.join(", ")));
    }
}

/// Добавляет `rdfs:domain` / `rdfs:range` как одиночный класс или `W3C` `OWL 2` `owl:unionOf`.
fn push_scope_classes(
    stmts: &mut Vec<String>,
    predicate: &str,
    ids: impl Iterator<Item = ClassId>,
    names: &HashMap<ClassId, String>,
) {
    match resolve_sorted_names(ids, names).as_slice() {
        [] => {}
        [single] => stmts.push(format!("{predicate} {single}")),
        many => stmts.push(format!(
            "{predicate} [ a owl:Class ; owl:unionOf ( {} ) ]",
            many.join(" ")
        )),
    }
}

/// Добавляет внешние ссылки `skos:exactMatch` и записывает `Turtle`-блок субъекта.
fn finish_block(out: &mut String, subject: &str, mut stmts: Vec<String>, external_uris: &[String]) {
    push_exact_matches(&mut stmts, external_uris);
    write_turtle_block(out, subject, &stmts);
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
        | PropertyType::FireRating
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
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

/// Выполняет percent-кодирование запрещённых в `Turtle 1.1` `IRIREF` символов
/// (включая `U+007F` `DEL`, `C1`-управляющие символы и невалидные `%`-последовательности).
fn percent_encode_iri(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut utf8_buf = [0u8; 4];
    for (idx, ch) in input.char_indices() {
        if ch == '%' {
            let valid_pct = bytes.get(idx + 1).is_some_and(u8::is_ascii_hexdigit)
                && bytes.get(idx + 2).is_some_and(u8::is_ascii_hexdigit);
            if valid_pct {
                out.push('%');
            } else {
                out.push_str("%25");
            }
            continue;
        }
        let forbidden = ch.is_control()
            || ch == ' '
            || matches!(ch, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\');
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
