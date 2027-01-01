//! Локальные проверки Closed-World `T-Box` валидатора: свойства, модальность, омонимы,
//! значения по умолчанию и уточнения типов в `own_properties`, связи и нормативные роли.

use std::collections::{HashMap, HashSet};

use roaring::RoaringBitmap;

use crate::ids::PropId;
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{ClassDefinition, OntologyScope, PropertyType, PropertyValue};
use crate::units::PhysicalQuantity;

/// Максимальная глубина вложенности при проверке `PropertyValue` (защита от `DoS`).
const MAX_PROPERTY_VALUE_DEPTH: usize = 64;
/// Максимальная глубина вложенности при проверке уточнения `PropertyType` (защита от `DoS`).
const MAX_TYPE_REFINEMENT_DEPTH: usize = 32;
/// Порог перехода на `HashSet`/`HashMap` для защиты от квадратичного `DoS`.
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
    "нормативный минимум",
    "нормативный максимум",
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
        if is_scope_empty(graph, closure, &role.applicable_to) {
            issues.push(TBoxIssue::error(K::RoleApplicableToEmptyScope(role_id)));
        }
    }
}

/// Проверяет `default_value` и `override_type_constraint` в `own_properties` (работает и без `closure`).
pub(super) fn check_class_property_values(
    graph: &OntologyGraph,
    active: &[&ClassDefinition],
    issues: &mut Vec<TBoxIssue>,
) {
    for cls in active {
        for b in &cls.own_properties {
            let prop = graph.property(b.prop_id);
            let bad_override = b.override_type_constraint.as_ref().is_some_and(|ty| {
                // `is_type_refinement(ty, ty, 0)` отклоняет пустой `ScalarEnum` и глубину > 32.
                let base = prop.map_or(ty, |p| &p.value_type);
                !ty.has_valid_units() || !is_type_refinement(base, ty, 0)
            });
            let bad_default = b.default_value.as_ref().is_some_and(|val| {
                !is_valid_property_value(val)
                    || prop.is_some_and(|p| {
                        let eff = b.override_type_constraint.as_ref().unwrap_or(&p.value_type);
                        !value_matches_type(val, eff)
                    })
            });
            if bad_override || bad_default {
                issues.push(TBoxIssue::error(
                    TBoxIssueKind::InvalidPropertyDefaultValue {
                        class_id: cls.id,
                        prop_id: b.prop_id,
                    },
                ));
            }
        }
    }
}

/// Рекурсивно проверяет, является ли `sub` допустимым сужением `base` (лимит глубины `32`).
fn is_type_refinement(base: &PropertyType, sub: &PropertyType, depth: usize) -> bool {
    use PropertyType as T;
    if depth > MAX_TYPE_REFINEMENT_DEPTH {
        return false;
    }
    match (base, sub) {
        (T::ScalarQuantity { quantity: a, .. }, T::ScalarQuantity { quantity: b, .. })
        | (T::Range { quantity: a, .. }, T::Range { quantity: b, .. }) => a == b,
        (T::ScalarInt, T::ScalarInt)
        | (T::ScalarBool, T::ScalarBool)
        | (T::ScalarString, T::ScalarString)
        | (T::ScalarDate, T::ScalarDate) => true,
        (T::ScalarEnum { allowed_values: b }, T::ScalarEnum { allowed_values: s }) => {
            if s.is_empty() {
                return false;
            }
            let set = (b.len() > LINEAR_SCAN_THRESHOLD)
                .then(|| b.iter().map(String::as_str).collect::<HashSet<_>>());
            set.as_ref().map_or_else(
                || s.iter().all(|v| b.contains(v)),
                |h| s.iter().all(|v| h.contains(v.as_str())),
            )
        }
        (T::Array { item_type: b }, T::Array { item_type: s }) => {
            is_type_refinement(b, s, depth + 1)
        }
        (T::Struct { fields: b }, T::Struct { fields: s }) => {
            let bmap: HashMap<_, _> = b.iter().map(|f| (f.name.as_str(), f)).collect();
            let snames: HashSet<_> = s.iter().map(|f| f.name.as_str()).collect();
            s.iter().all(|sf| {
                bmap.get(sf.name.as_str()).is_some_and(|bf| {
                    (!bf.required || sf.required)
                        && is_type_refinement(&bf.field_type, &sf.field_type, depth + 1)
                })
            }) && b
                .iter()
                .all(|bf| !bf.required || snames.contains(bf.name.as_str()))
        }
        _ => false,
    }
}

/// Итеративно проверяет инварианты `PropertyValue`: `Range.min <= max`, слои `MaterialLayers`
/// и ограничение глубины вложенности (`<= 64`).
fn is_valid_property_value(root: &PropertyValue) -> bool {
    use PropertyValue as V;
    let mut stack = vec![(root, 0usize)];
    while let Some((val, depth)) = stack.pop() {
        if depth > MAX_PROPERTY_VALUE_DEPTH {
            return false;
        }
        match val {
            V::Range { min, max } if min > max => return false,
            V::MaterialLayers(ls) => {
                if ls.iter().any(|l| {
                    !l.thickness_mm.is_positive()
                        || l.thermal_conductivity
                            .as_ref()
                            .is_some_and(|k| !k.is_positive())
                }) {
                    return false;
                }
            }
            V::Array(items) => stack.extend(items.iter().map(|x| (x, depth + 1))),
            V::Struct(fields) => stack.extend(fields.values().map(|x| (x, depth + 1))),
            _ => {}
        }
    }
    true
}

/// Итеративно проверяет совместимость значения `PropertyValue` с ожидаемым типом `PropertyType`.
fn value_matches_type(root_val: &PropertyValue, root_ty: &PropertyType) -> bool {
    use PropertyType as T;
    use PropertyValue as V;
    let mut stack = vec![(root_val, root_ty, 0usize)];
    while let Some((val, ty, depth)) = stack.pop() {
        if depth > MAX_PROPERTY_VALUE_DEPTH {
            return false;
        }
        match (ty, val) {
            (T::ScalarQuantity { .. }, V::Rational(_))
            | (T::ScalarInt, V::Int(_))
            | (T::ScalarBool, V::Bool(_))
            | (T::ScalarString, V::String(_))
            | (T::ScalarDate, V::Date(_))
            | (T::Range { .. }, V::Range { .. })
            | (T::Array { .. }, V::MaterialLayers(_))
            | (T::Struct { .. }, V::FireRating(_) | V::MaterialLayers(_)) => {}
            (T::ScalarEnum { allowed_values }, V::Enum(v)) => {
                if !allowed_values.contains(v) {
                    return false;
                }
            }
            (T::Array { item_type }, V::Array(items)) => {
                stack.extend(items.iter().map(|x| (x, item_type.as_ref(), depth + 1)));
            }
            (T::Struct { fields }, V::Struct(map)) => {
                if fields
                    .iter()
                    .any(|f| f.required && !map.contains_key(&f.name))
                {
                    return false;
                }
                let by_name = (fields.len() > LINEAR_SCAN_THRESHOLD).then(|| {
                    fields
                        .iter()
                        .map(|f| (f.name.as_str(), &f.field_type))
                        .collect::<HashMap<_, _>>()
                });
                for (k, v) in map {
                    let ft = by_name.as_ref().map_or_else(
                        || {
                            fields
                                .iter()
                                .find(|f| f.name == k.as_str())
                                .map(|f| &f.field_type)
                        },
                        |m| m.get(k.as_str()).copied(),
                    );
                    if let Some(ft) = ft {
                        stack.push((v, ft, depth + 1));
                    }
                }
            }
            _ => return false,
        }
    }
    true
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
    scope.excluded_roles.iter().any(|r| req_anc.contains(r.0))
        || cl
            .disjoint_role_pairs()
            .iter()
            .any(|&(a, b)| req_anc.contains(a.0) && req_anc.contains(b.0))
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
