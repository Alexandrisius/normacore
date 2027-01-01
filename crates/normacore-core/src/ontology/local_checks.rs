//! Локальные проверки Closed-World `T-Box` валидатора: свойства, модальность, омонимы,
//! значения по умолчанию и уточнения типов в `own_properties`, связи и нормативные роли.

use std::collections::{HashMap, HashSet};

use roaring::RoaringBitmap;

use crate::ids::{ClassId, PropId, RoleId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{OntologyScope, PropertyType};
use crate::units::PhysicalQuantity;

/// Порог перехода на `HashSet` для защиты от квадратичного `DoS`.
const LINEAR_SCAN_THRESHOLD: usize = 16;

/// Англоязычные стоп-фразы деонтической модальности в именах свойств (обе границы слов).
const EN_MODALITY_PHRASES: &[&str] = &[
    "min required",
    "max allowed",
    "min allowed",
    "max required",
    "min permissible",
    "max permissible",
    "required min",
    "required max",
    "must be",
    "allowed max",
    "allowed min",
    "normative min",
    "normative max",
];

/// Русскоязычные стоп-основы деонтической модальности в именах свойств (левая граница слова).
const RU_MODALITY_PREFIXES: &[&str] = &[
    "минимально допустим",
    "максимально допустим",
    "предельно допустим",
    "требуемый минимум",
    "требуемый максимум",
    "требуемая минимальн",
    "требуемый минимальн",
    "требуемое минимальн",
    "требуемая максимальн",
    "требуемый максимальн",
    "требуемое максимальн",
    "нормативный минимум",
    "нормативный максимум",
    "нормативная минимальн",
    "нормативный минимальн",
    "нормативное минимальн",
    "нормативная максимальн",
    "нормативный максимальн",
    "нормативное максимальн",
];

/// Выполняет локальные проверки свойств, омонимов, модальности, связей и ролей.
pub(super) fn run_local_checks(
    graph: &OntologyGraph,
    closure: Option<&OntologyClosure>,
    issues: &mut Vec<TBoxIssue>,
) {
    check_properties(graph, issues);
    check_relations(graph, closure, issues);
    check_roles(graph, closure, issues);
}

/// Проверяет свойства: `owner_class`, единицы СИ, модальность в имени и омонимы за $O(P)$.
fn check_properties(graph: &OntologyGraph, issues: &mut Vec<TBoxIssue>) {
    use TBoxIssueKind as K;
    let mut props: Vec<_> = graph.properties().iter().collect();
    props.sort_unstable_by_key(|p| p.id);
    // Переиспользуемый буфер нормализации слов; `SipHash` защищает от `HashDoS`.
    let mut buf = String::new();
    let mut groups: HashMap<_, Vec<PropId>> = HashMap::with_capacity(props.len());
    for prop in props {
        if let Some(missing_class) = prop.owner_class
            && graph.class(missing_class).is_none()
        {
            issues.push(TBoxIssue::error(K::UnknownPropertyOwnerClass {
                prop_id: prop.id,
                missing_class,
            }));
        }
        if !prop.value_type.has_valid_units() {
            issues.push(TBoxIssue::error(K::InvalidUnitForQuantity(prop.id)));
        }
        if has_modality(&prop.code, &mut buf) || has_modality(&prop.label_ru, &mut buf) {
            issues.push(TBoxIssue::error(K::ModalityInPropertyName(prop.id)));
        }
        if !prop.deprecated {
            normalize_words_into(&prop.label_ru, &mut buf);
            groups
                .entry((
                    buf.clone(),
                    extract_quantity(&prop.value_type),
                    prop.measurement_method.clone(),
                    prop.jurisdiction_profile,
                ))
                .or_default()
                .push(prop.id);
        }
    }
    let mut conflicts: Vec<Vec<PropId>> = groups
        .into_values()
        .filter(|ids| ids.len() >= 2)
        .map(|mut ids| {
            ids.sort_unstable();
            ids
        })
        .collect();
    conflicts.sort_unstable();
    for ids in conflicts {
        issues.push(TBoxIssue::error(K::HomonymWithoutMeasurementMethod(ids)));
    }
}

/// Проверяет типизированные связи: кардинальности, области, симметрию `inverse` и `edge_properties`.
fn check_relations(
    graph: &OntologyGraph,
    closure: Option<&OntologyClosure>,
    issues: &mut Vec<TBoxIssue>,
) {
    use TBoxIssueKind as K;
    let mut rels: Vec<_> = graph.relations().iter().collect();
    rels.sort_unstable_by_key(|r| r.id);
    for rel in rels {
        let relation_id = rel.id;
        if !rel.cardinality.is_valid() {
            issues.push(TBoxIssue::error(K::InvalidRelationCardinality {
                relation_id,
                min: rel.cardinality.min,
                max: rel.cardinality.max,
            }));
        }
        for (scope, is_domain) in [(&rel.domain_scope, true), (&rel.range_scope, false)] {
            check_scope_refs(
                graph,
                scope,
                issues,
                |missing_class| K::UnknownRelationScopeClass {
                    relation_id,
                    is_domain,
                    missing_class,
                },
                |missing_role| K::UnknownRelationScopeRole {
                    relation_id,
                    is_domain,
                    missing_role,
                },
            );
        }
        let dom_empty = is_scope_empty(graph, closure, &rel.domain_scope);
        let rng_empty = is_scope_empty(graph, closure, &rel.range_scope);
        for (empty, is_domain) in [(dom_empty, true), (rng_empty, false)] {
            if empty {
                issues.push(TBoxIssue::error(K::EmptyRelationScope {
                    relation_id,
                    is_domain,
                }));
            }
        }
        if let Some(inverse_id) = rel.inverse
            && graph.relation(inverse_id).is_none_or(|inv| {
                inv.inverse != Some(relation_id)
                    || closure.is_some_and(|cl| {
                        !dom_empty
                            && !rng_empty
                            && (!cl.scopes_intersect(&rel.domain_scope, &inv.range_scope)
                                || !cl.scopes_intersect(&rel.range_scope, &inv.domain_scope))
                    })
            })
        {
            issues.push(TBoxIssue::error(K::BrokenInverseRelation {
                relation_id,
                inverse_id,
            }));
        }
        for &missing_prop in &rel.edge_properties {
            if graph.property(missing_prop).is_none() {
                issues.push(TBoxIssue::error(K::UnknownRelationEdgeProperty {
                    relation_id,
                    missing_prop,
                }));
            }
        }
    }
}

/// Проверяет активные роли: ссылки `parents`, `disjoint_with` и непустоту области `applicable_to`.
fn check_roles(
    graph: &OntologyGraph,
    closure: Option<&OntologyClosure>,
    issues: &mut Vec<TBoxIssue>,
) {
    use TBoxIssueKind as K;
    let mut roles: Vec<_> = graph.roles().iter().filter(|r| !r.is_deleted()).collect();
    roles.sort_unstable_by_key(|r| r.id);
    for role in roles {
        let role_id = role.id;
        for &missing_parent in &role.parents {
            if graph.role(missing_parent).is_none() {
                issues.push(TBoxIssue::error(K::UnknownRoleParentReference {
                    role_id,
                    missing_parent,
                }));
            }
        }
        for &missing_target in &role.disjoint_with {
            if graph.role(missing_target).is_none() {
                issues.push(TBoxIssue::error(K::UnknownDisjointRoleReference {
                    role_id,
                    missing_target,
                }));
            }
        }
        check_scope_refs(
            graph,
            &role.applicable_to,
            issues,
            |missing_class| K::UnknownRoleScopeClass {
                role_id,
                missing_class,
            },
            |missing_role| K::UnknownRoleScopeRole {
                role_id,
                missing_role,
            },
        );
        if is_scope_empty(graph, closure, &role.applicable_to) {
            issues.push(TBoxIssue::error(K::RoleApplicableToEmptyScope(role_id)));
        }
    }
}

/// Проверяет висячие ссылки `ClassId` и `RoleId` во всех 4 списках `OntologyScope` детерминированно.
fn check_scope_refs(
    graph: &OntologyGraph,
    scope: &OntologyScope,
    issues: &mut Vec<TBoxIssue>,
    mut make_class_err: impl FnMut(ClassId) -> TBoxIssueKind,
    mut make_role_err: impl FnMut(RoleId) -> TBoxIssueKind,
) {
    let mut bad_cls: Vec<ClassId> = scope
        .include_classes
        .iter()
        .chain(&scope.exclude_classes)
        .copied()
        .filter(|&cid| graph.class(cid).is_none())
        .collect();
    bad_cls.sort_unstable();
    bad_cls.dedup();
    for cid in bad_cls {
        issues.push(TBoxIssue::error(make_class_err(cid)));
    }
    let mut bad_roles: Vec<RoleId> = scope
        .required_roles
        .iter()
        .chain(&scope.excluded_roles)
        .copied()
        .filter(|&rid| graph.role(rid).is_none())
        .collect();
    bad_roles.sort_unstable();
    bad_roles.dedup();
    for rid in bad_roles {
        issues.push(TBoxIssue::error(make_role_err(rid)));
    }
}

/// Проверяет, пуста ли область применимости `OntologyScope` (zero-alloc fast-path и защита от `DoS`).
fn is_scope_empty(
    graph: &OntologyGraph,
    closure: Option<&OntologyClosure>,
    scope: &OntologyScope,
) -> bool {
    let Some(cl) = closure else {
        let excluded = (scope.exclude_classes.len() > LINEAR_SCAN_THRESHOLD).then(|| {
            scope
                .exclude_classes
                .iter()
                .copied()
                .collect::<HashSet<_>>()
        });
        return !scope.include_classes.iter().any(|&cid| {
            graph.class(cid).is_some_and(|c| !c.is_deleted())
                && excluded.as_ref().map_or_else(
                    || !scope.exclude_classes.contains(&cid),
                    |set| !set.contains(&cid),
                )
        });
    };
    let empty = if scope.exclude_classes.is_empty() {
        !scope
            .include_classes
            .iter()
            .any(|&c| cl.ancestors_of(c).is_some())
    } else {
        cl.resolve_scope(scope).is_empty()
    };
    if empty || scope.required_roles.is_empty() {
        return empty;
    }
    let mut req_anc = RoaringBitmap::new();
    for &role in &scope.required_roles {
        let Some(anc) = cl.role_ancestors_of(role) else {
            return true;
        };
        req_anc |= anc;
    }
    scope.excluded_roles.iter().any(|r| req_anc.contains(r.0)) || cl.has_disjoint_roles_in(&req_anc)
}

/// Итеративно извлекает физическую размерность СИ из типа свойства (включая `Range` и `Array`).
fn extract_quantity(mut value_type: &PropertyType) -> Option<PhysicalQuantity> {
    while let PropertyType::Array { item_type } = value_type {
        value_type = item_type;
    }
    match value_type {
        PropertyType::ScalarQuantity { quantity, .. } | PropertyType::Range { quantity, .. } => {
            Some(*quantity)
        }
        _ => None,
    }
}

/// Проверяет, содержит ли строка запрещённую деонтическую модальность с учётом границ слов.
fn has_modality(raw: &str, buf: &mut String) -> bool {
    normalize_words_into(raw, buf);
    EN_MODALITY_PHRASES
        .iter()
        .any(|p| has_bounded_phrase(buf, p, true))
        || RU_MODALITY_PREFIXES
            .iter()
            .any(|p| has_bounded_phrase(buf, p, false))
}

/// Нормализует текст в нижний регистр с разделением `camelCase`, заменой `ё -> е` и пробелами.
fn normalize_words_into(input: &str, out: &mut String) {
    out.clear();
    let (mut prev_word, mut prev_low_or_num, mut pending_space) = (false, false, false);
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if (pending_space || (prev_low_or_num && ch.is_uppercase())) && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            for lower in ch.to_lowercase() {
                out.push(if lower == 'ё' { 'е' } else { lower });
            }
            prev_word = true;
            prev_low_or_num = ch.is_lowercase() || ch.is_numeric();
        } else {
            pending_space |= prev_word;
            prev_word = false;
            prev_low_or_num = false;
        }
    }
}

/// Ищет фразу в нормализованной строке с проверкой левой и (опционально) правой границы слова.
fn has_bounded_phrase(haystack: &str, phrase: &str, require_right: bool) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(phrase) {
        let (pos, end) = (start + rel, start + rel + phrase.len());
        let left_ok = pos == 0 || bytes.get(pos - 1) == Some(&b' ');
        let right_ok = !require_right || end == bytes.len() || bytes.get(end) == Some(&b' ');
        if left_ok && right_ok {
            return true;
        }
        let Some(ch) = haystack[pos..].chars().next() else {
            break;
        };
        start = pos + ch.len_utf8();
    }
    false
}
