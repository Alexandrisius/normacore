//! Детерминированный экспорт и round-trip импорт `OWL 2` в формате `JSON-LD` (`@context`, `@graph`).
//!
//! Сохраняет все ключевые данные `T-Box` (классы, роли, свойства, связи, методики измерения,
//! юрисдикции, области применимости и привязки свойств) и строго проверяет все ссылки при импорте.

use std::collections::HashSet;
use std::hash::Hash;

use serde_json::Value;

/// Максимально допустимое число узлов в массиве `@graph` при импорте `JSON-LD` (защита от `OOM` `DoS`).
const MAX_IMPORT_NODES: usize = 250_000;

/// Максимально допустимое суммарное число ссылок и рёбер в `@graph` (защита от `DoS`).
const MAX_IMPORT_EDGES: usize = 2_000_000;

pub use super::jsonld_schema::ExportError;
use super::jsonld_schema::{
    IdTable, JsonBody, JsonLdDoc, JsonNode, JsonPropBinding, JsonScope, Res, truncate_snippet,
    truncate_snippet_max,
};
use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::ontology::export_turtle::normalize_base_iri;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::roots::{StandardProps, UpperRoleKind};
use crate::ontology::types::{
    ClassDefinition, OntologyScope, ParentEdge, PropertyDefinition, RelationDefinition,
    RoleDefinition,
};

/// Кортеж таблиц резолвинга `@id -> Id` для четырёх категорий `T-Box`.
type Tables = (
    IdTable<ClassId>,
    IdTable<RoleId>,
    IdTable<PropId>,
    IdTable<RelationId>,
);

/// Обобщение числового идентификатора сущности `T-Box` с его `IRI`-префиксом категории.
trait OntologyId: Copy + Ord + Hash {
    /// Сегмент префикса в компактном `IRI` (`nc:<PREFIX>/<raw>`).
    const PREFIX: &'static str;
    /// Возвращает внутреннее числовое значение `u32`.
    fn raw(self) -> u32;
    /// Формирует детерминированный компактный `IRI` вида `nc:<PREFIX>/<raw>`.
    fn iri(self) -> String {
        format!("nc:{}/{}", Self::PREFIX, self.raw())
    }
}

/// Реализует `OntologyId` для типобезопасных обёрток `u32`.
macro_rules! impl_oid {
    ($($ty:ty => $p:literal),+ $(,)?) => {
        $(impl OntologyId for $ty { const PREFIX: &'static str = $p; fn raw(self) -> u32 { self.0 } })+
    };
}
impl_oid!(ClassId => "class", RoleId => "role", PropId => "prop", RelationId => "rel");

/// Добавляет сериализованный `JsonNode` сущности `T-Box` в массив `@graph`.
macro_rules! push_node {
    ($nodes:expr, $x:expr, $body:expr) => {
        $nodes.push(JsonNode::new(
            $x.id.iri(),
            $x.id.raw(),
            (
                $x.code.as_str(),
                $x.label_ru.as_str(),
                $x.external_uris.as_slice(),
            ),
            $body,
        ));
    };
}

/// Экспортирует `OntologyGraph` в детерминированный `OWL 2` `JSON-LD` (`@context` и `@graph`).
#[must_use]
pub fn export_owl_jsonld(graph: &OntologyGraph, base_iri: &str) -> Value {
    let (prefix_iri, _) = normalize_base_iri(base_iri);
    let (classes, cs) = sorted_set(graph.classes().iter().filter(|c| !c.is_deleted()), |c| c.id);
    let (roles, rs) = sorted_set(graph.roles().iter().filter(|r| !r.is_deleted()), |r| r.id);
    let (props, ps) = sorted_set(graph.properties().iter(), |p| p.id);
    let (rels, ls) = sorted_set(graph.relations().iter(), |r| r.id);
    let mut nodes = Vec::with_capacity(classes.len() + roles.len() + props.len() + rels.len());

    for c in classes {
        let mut bs: Vec<_> = c
            .own_properties
            .iter()
            .filter(|b| ps.contains(&b.prop_id))
            .collect();
        bs.sort_unstable_by_key(|b| b.prop_id);
        let own_properties = bs
            .into_iter()
            .map(|b| JsonPropBinding {
                property: b.prop_id.iri(),
                required: b.required,
                default_value: b.default_value.clone(),
                override_type_constraint: b.override_type_constraint.clone(),
            })
            .collect();
        let body = JsonBody::Class {
            root: c.root,
            mutability: c.mutability,
            lifecycle: c.lifecycle,
            is_abstract: c.is_abstract,
            has_attached_rules: c.has_attached_rules,
            parents: sorted_iris(c.parents.iter().map(|e| e.parent), &cs),
            primary_parent: opt_iri(c.primary_parent(), &cs),
            disjoint_with: sorted_iris(c.disjoint_with.iter().copied(), &cs),
            equivalent_to: sorted_iris(c.equivalent_to.iter().copied(), &cs),
            own_properties,
        };
        push_node!(nodes, c, body);
    }
    for r in roles {
        let body = JsonBody::Role {
            mutability: r.mutability,
            lifecycle: r.lifecycle,
            parents: sorted_iris(r.parents.iter().copied(), &rs),
            disjoint_with: sorted_iris(r.disjoint_with.iter().copied(), &rs),
            applicable_to: Box::new(scope_to_json(&r.applicable_to, &cs, &rs)),
        };
        push_node!(nodes, r, body);
    }
    for p in props {
        let body = JsonBody::Property {
            value_type: p.value_type.clone(),
            measurement_method: p.measurement_method.clone(),
            jurisdiction_profile: p.jurisdiction_profile,
            owner_class: opt_iri(p.owner_class, &cs),
            is_derived: p.is_derived,
            deprecated: p.deprecated,
        };
        push_node!(nodes, p, body);
    }
    for r in rels {
        let body = JsonBody::Relation {
            domain_scope: Box::new(scope_to_json(&r.domain_scope, &cs, &rs)),
            range_scope: Box::new(scope_to_json(&r.range_scope, &cs, &rs)),
            cardinality: r.cardinality,
            inverse: opt_iri(r.inverse, &ls),
            edge_properties: sorted_iris(r.edge_properties.iter().copied(), &ps),
        };
        push_node!(nodes, r, body);
    }

    serde_json::to_value(JsonLdDoc::new(&prefix_iri, &nodes)).unwrap_or(Value::Null)
}

/// Импортирует `OWL 2` `JSON-LD` и восстанавливает полный `OntologyGraph` со строгой проверкой ссылок.
pub fn import_owl_jsonld(value: &Value) -> Result<OntologyGraph, ExportError> {
    let arr = value
        .as_object()
        .ok_or(ExportError::InvalidRoot)?
        .get("@graph")
        .and_then(Value::as_array)
        .ok_or(ExportError::MissingGraph)?;
    if arr.len() > MAX_IMPORT_NODES {
        return Err(ExportError::GraphTooLarge {
            count: arr.len(),
            max: MAX_IMPORT_NODES,
        });
    }
    let mut seen_iris = HashSet::with_capacity(arr.len());
    let mut parsed = Vec::with_capacity(arr.len());
    let mut total_edges = 0usize;

    // Проход 1: десериализация узлов, проверка `@id`/`@type`/`nc:code` и лимита суммарного числа рёбер.
    for (index, item) in arr.iter().enumerate() {
        let rec: JsonNode =
            serde_json::from_value(item.clone()).map_err(|e| ExportError::InvalidNode {
                index,
                message: truncate_snippet_max(&e.to_string(), 256),
            })?;
        require_non_empty(&rec.id, "@id", &rec.id)?;
        require_non_empty(&rec.id, "nc:code", &rec.code)?;
        if !seen_iris.insert(rec.id.clone()) {
            return Err(ExportError::DuplicateId(truncate_snippet(&rec.id)));
        }
        total_edges = total_edges.saturating_add(node_edge_count(&rec));
        if total_edges > MAX_IMPORT_EDGES {
            return Err(ExportError::TooManyEdges {
                count: total_edges,
                max: MAX_IMPORT_EDGES,
            });
        }
        parsed.push(rec);
    }

    // Проход 1а/1б: сначала регистрируем явные `nc:id`, затем автогенерируем опущенные.
    let mut t = Tables::default();
    for rec in parsed.iter().filter(|r| r.raw_id.is_some()) {
        register_node_id(&mut t, rec)?;
    }
    for rec in parsed.iter().filter(|r| r.raw_id.is_none()) {
        register_node_id(&mut t, rec)?;
    }

    // Проход 2: строгий резолвинг ссылок, проверка уникальности `nc:code` и сборка графа.
    let (mut graph, mut rel_codes) = (OntologyGraph::empty(), HashSet::new());
    for rec in parsed {
        insert_node(rec, &t, &mut graph, &mut rel_codes)?;
    }
    restore_upper_indices(&mut graph);
    Ok(graph)
}

/// Проверяет, что обязательное строковое поле узла непустое.
fn require_non_empty(node_id: &str, field: &'static str, val: &str) -> Res<()> {
    if val.trim().is_empty() {
        return Err(ExportError::InvalidField {
            node_id: truncate_snippet(node_id),
            field,
            message: format!("пустой `{field}`"),
        });
    }
    Ok(())
}

/// Регистрирует числовой `nc:id` узла в таблице соответствующей категории `T-Box`.
fn register_node_id(t: &mut Tables, rec: &JsonNode) -> Res<()> {
    match &rec.body {
        JsonBody::Class { .. } => t.0.reg("class", &rec.id, rec.raw_id, ClassId),
        JsonBody::Role { .. } => t.1.reg("role", &rec.id, rec.raw_id, RoleId),
        JsonBody::Property { .. } => t.2.reg("property", &rec.id, rec.raw_id, PropId),
        JsonBody::Relation { .. } => t.3.reg("relation", &rec.id, rec.raw_id, RelationId),
    }
}

/// Подсчитывает число ссылок на классы и роли внутри `JsonScope`.
fn scope_len(s: &JsonScope) -> usize {
    s.include_classes
        .len()
        .saturating_add(s.exclude_classes.len())
        .saturating_add(s.required_roles.len())
        .saturating_add(s.excluded_roles.len())
}

/// Подсчитывает суммарное число ссылок, рёбер и привязок в одном узле `JsonNode`.
fn node_edge_count(rec: &JsonNode) -> usize {
    let body = match &rec.body {
        JsonBody::Class {
            parents,
            disjoint_with,
            equivalent_to,
            own_properties,
            ..
        } => parents.len() + disjoint_with.len() + equivalent_to.len() + own_properties.len(),
        JsonBody::Role {
            parents,
            disjoint_with,
            applicable_to,
            ..
        } => parents.len() + disjoint_with.len() + scope_len(applicable_to),
        JsonBody::Property { .. } => 0,
        JsonBody::Relation {
            domain_scope,
            range_scope,
            edge_properties,
            ..
        } => edge_properties.len() + scope_len(domain_scope) + scope_len(range_scope),
    };
    rec.external_uris.len().saturating_add(body)
}

/// Возвращает ошибку `ExportError::DuplicateCode`, если код уже занят в данной категории.
fn check_dup(bad: bool, kind: &'static str, code: &str) -> Res<()> {
    if !bad {
        return Ok(());
    }
    Err(ExportError::DuplicateCode {
        kind,
        code: truncate_snippet(code),
    })
}

/// Резолвит ссылки одного узла `JsonNode` и добавляет сущность в `OntologyGraph`.
fn insert_node(
    rec: JsonNode,
    t: &Tables,
    graph: &mut OntologyGraph,
    rel_codes: &mut HashSet<String>,
) -> Res<()> {
    let (n, code, label_ru, external_uris) =
        (&rec.id, rec.code, rec.label.into_text(), rec.external_uris);
    let (ct, rt, pt, lt) = (&t.0, &t.1, &t.2, &t.3);
    match rec.body {
        JsonBody::Class {
            root,
            mutability,
            lifecycle,
            is_abstract,
            has_attached_rules,
            parents,
            primary_parent,
            disjoint_with,
            equivalent_to,
            own_properties,
        } => {
            check_dup(graph.class_by_code(&code).is_some(), "class", &code)?;
            let pri = ct.get_opt(n, "nc:primaryParent", primary_parent.as_deref())?;
            let mut edges: Vec<ParentEdge> = ct
                .get_all(n, "rdfs:subClassOf", &parents)?
                .into_iter()
                .map(|p| ParentEdge {
                    parent: p,
                    is_primary: pri == Some(p),
                })
                .collect();
            if let Some(p) = pri
                && !edges.iter().any(|e| e.parent == p)
            {
                edges.push(ParentEdge {
                    parent: p,
                    is_primary: true,
                });
            }
            let own_props = own_properties
                .into_iter()
                .map(|b| b.into_binding(n, pt))
                .collect::<Res<Vec<_>>>()?;
            graph.add_class_unchecked(ClassDefinition {
                id: ct.get(n, "@id", n)?,
                code,
                label_ru,
                root,
                parents: edges,
                own_properties: own_props,
                disjoint_with: ct.get_all(n, "owl:disjointWith", &disjoint_with)?,
                equivalent_to: ct.get_all(n, "owl:equivalentClass", &equivalent_to)?,
                external_uris,
                mutability,
                lifecycle,
                is_abstract,
                has_attached_rules,
            });
        }
        JsonBody::Role {
            mutability,
            lifecycle,
            parents,
            disjoint_with,
            applicable_to,
        } => {
            check_dup(graph.role_by_code(&code).is_some(), "role", &code)?;
            graph.add_role_unchecked(RoleDefinition {
                id: rt.get(n, "@id", n)?,
                code,
                label_ru,
                parents: rt.get_all(n, "rdfs:subClassOf", &parents)?,
                applicable_to: applicable_to.to_scope(n, "nc:applicableTo", ct, rt)?,
                disjoint_with: rt.get_all(n, "owl:disjointWith", &disjoint_with)?,
                external_uris,
                mutability,
                lifecycle,
            });
        }
        JsonBody::Property {
            value_type,
            measurement_method,
            jurisdiction_profile,
            owner_class,
            is_derived,
            deprecated,
        } => {
            check_dup(graph.property_by_code(&code).is_some(), "property", &code)?;
            graph.add_property_unchecked(PropertyDefinition {
                id: pt.get(n, "@id", n)?,
                code,
                label_ru,
                value_type,
                measurement_method,
                jurisdiction_profile,
                owner_class: ct.get_opt(n, "nc:ownerClass", owner_class.as_deref())?,
                is_derived,
                external_uris,
                deprecated,
            });
        }
        JsonBody::Relation {
            domain_scope,
            range_scope,
            cardinality,
            inverse,
            edge_properties,
        } => {
            check_dup(!rel_codes.insert(code.clone()), "relation", &code)?;
            graph.add_relation_unchecked(RelationDefinition {
                id: lt.get(n, "@id", n)?,
                code,
                label_ru,
                domain_scope: domain_scope.to_scope(n, "nc:domainScope", ct, rt)?,
                range_scope: range_scope.to_scope(n, "nc:rangeScope", ct, rt)?,
                cardinality,
                inverse: lt.get_opt(n, "owl:inverseOf", inverse.as_deref())?,
                edge_properties: pt.get_all(n, "nc:edgeProperties", &edge_properties)?,
                external_uris,
            });
        }
    }
    Ok(())
}

/// Восстанавливает индексы замороженных корней Upper Ontology и `StandardProps` после импорта.
fn restore_upper_indices(graph: &mut OntologyGraph) {
    let cls_roots: Vec<_> = graph
        .classes()
        .iter()
        .filter(|c| c.is_frozen() && !c.is_deleted() && c.code == c.root.code())
        .map(|c| (c.root, c.id))
        .collect();
    graph.root_classes.extend(cls_roots);
    let role_roots: Vec<_> = graph
        .roles()
        .iter()
        .filter(|r| r.is_frozen() && !r.is_deleted())
        .filter_map(|r| {
            UpperRoleKind::all()
                .iter()
                .find(|k| k.code() == r.code)
                .map(|&k| (k, r.id))
        })
        .collect();
    graph.root_roles.extend(role_roots);
    graph.standard_props = collect_standard_props(graph);
}

/// Собирает индекс `StandardProps`, если все стандартные свойства присутствуют в графе.
fn collect_standard_props(graph: &OntologyGraph) -> Option<StandardProps> {
    let p = |code: &str| graph.property_by_code(code).map(|d| d.id);
    Some(StandardProps {
        area: p("area")?,
        net_area: p("net_area")?,
        gross_area: p("gross_area")?,
        ceiling_height: p("ceiling_height")?,
        clear_width: p("clear_width")?,
        opening_width: p("opening_width")?,
        thickness: p("thickness")?,
        floor_index: p("floor_index")?,
        fire_height: p("fire_height")?,
        length: p("length")?,
        slope: p("slope")?,
    })
}

/// Конвертирует `OntologyScope` в `JsonScope` с фильтрацией неактивных идентификаторов.
fn scope_to_json(s: &OntologyScope, cs: &HashSet<ClassId>, rs: &HashSet<RoleId>) -> JsonScope {
    JsonScope {
        include_classes: sorted_iris(s.include_classes.iter().copied(), cs),
        exclude_classes: sorted_iris(s.exclude_classes.iter().copied(), cs),
        include_subclasses: s.include_subclasses,
        required_roles: sorted_iris(s.required_roles.iter().copied(), rs),
        excluded_roles: sorted_iris(s.excluded_roles.iter().copied(), rs),
    }
}

/// Сортирует сущности по `ID` и строит `HashSet` (`SipHash`) их идентификаторов.
fn sorted_set<'a, T, Id: Copy + Ord + Hash>(
    iter: impl Iterator<Item = &'a T>,
    id_of: fn(&T) -> Id,
) -> (Vec<&'a T>, HashSet<Id>) {
    let mut items: Vec<&'a T> = iter.collect();
    items.sort_unstable_by_key(|x| id_of(x));
    let set = items.iter().map(|x| id_of(x)).collect();
    (items, set)
}

/// Собирает отсортированный дедуплицированный список `@id` из допустимого множества.
fn sorted_iris<Id: OntologyId>(ids: impl Iterator<Item = Id>, ok: &HashSet<Id>) -> Vec<String> {
    let mut sorted: Vec<Id> = ids.filter(|id| ok.contains(id)).collect();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.into_iter().map(OntologyId::iri).collect()
}

/// Преобразует опциональный идентификатор в `@id`, если он входит в допустимое множество.
fn opt_iri<Id: OntologyId>(id: Option<Id>, ok: &HashSet<Id>) -> Option<String> {
    id.filter(|x| ok.contains(x)).map(OntologyId::iri)
}
