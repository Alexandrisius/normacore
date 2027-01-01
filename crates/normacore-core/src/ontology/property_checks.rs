//! Проверки свойств классов в `T-Box` валидаторе (`Pitfall Gate`):
//! - линейный Fail-Closed поиск корневых ромбовидных конфликтов `DiamondPropertyConflict`;
//! - типовая и доменная проверка `default_value` и `override_type_constraint` в `own_properties`.

use std::collections::{BTreeMap, HashMap, HashSet};

use roaring::RoaringBitmap;

use crate::ids::{ClassId, PropId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{ClassDefinition, ClassPropertyBinding, PropertyType, PropertyValue};

/// Максимальная глубина вложенности при проверке `PropertyValue` (защита от `DoS`).
const MAX_PROPERTY_VALUE_DEPTH: usize = 64;
/// Максимальная глубина вложенности при проверке уточнения `PropertyType` (защита от `DoS`).
const MAX_TYPE_REFINEMENT_DEPTH: usize = 32;
/// Порог переключения с линейного поиска на `HashMap`/`HashSet`/`RoaringBitmap`.
const LINEAR_SCAN_THRESHOLD: usize = 16;
/// Лимит подтверждённых ромбовидных конфликтов в одном отчёте (Fail-Closed защита от `OOM`).
const MAX_DIAMOND_ISSUES: usize = 4_096;

/// Проверяет, различаются ли две привязки свойства по значению по умолчанию или сужению типа.
fn bindings_conflict(a: &ClassPropertyBinding, b: &ClassPropertyBinding) -> bool {
    a.default_value != b.default_value || a.override_type_constraint != b.override_type_constraint
}

/// Выполняет линейный Fail-Closed поиск всех корневых `DiamondPropertyConflict` по точкам слияния.
///
/// На валидных графах без различающихся привязок завершается за $O(V)$ без аллокаций `RoaringBitmap`;
/// находит все конфликтующие свойства класса без маскирования и не использует лимит на кандидатов.
pub(super) fn check_diamond_conflicts(
    graph: &OntologyGraph,
    active: &[&ClassDefinition],
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
) {
    let mut emitted = 0usize;
    let mut first_seen: HashMap<PropId, &ClassPropertyBinding> = HashMap::new();
    let mut conflict_props: HashSet<PropId> = HashSet::new();
    for cls in active {
        for b in &cls.own_properties {
            if let Some(first) = first_seen.get(&b.prop_id) {
                if bindings_conflict(first, b) {
                    conflict_props.insert(b.prop_id);
                }
            } else {
                first_seen.insert(b.prop_id, b);
            }
        }
    }
    if conflict_props.is_empty() {
        return;
    }

    // Индексируем владельцев спорных свойств и отбираем способных участвовать в ромбах.
    let mut owner_props: HashMap<u32, Vec<&ClassPropertyBinding>> = HashMap::new();
    let mut multi_owner_bm = RoaringBitmap::new();
    for cls in active {
        let relevant: Vec<&ClassPropertyBinding> = cls
            .own_properties
            .iter()
            .filter(|b| conflict_props.contains(&b.prop_id))
            .collect();
        if relevant.is_empty() {
            continue;
        }
        // Дубли одного свойства внутри `own_properties` самого класса (при `add_class_unchecked`).
        if emit_self_prop_conflicts(cls.id, &relevant, issues, &mut emitted) {
            return;
        }
        let can_feed_diamond = closure.equiv_group_of(cls.id).is_some()
            || closure.descendants_of(cls.id).is_some_and(|d| d.len() >= 2);
        if can_feed_diamond {
            let _ = multi_owner_bm.try_push(cls.id.0);
            owner_props.insert(cls.id.0, relevant);
        }
    }
    if multi_owner_bm.len() < 2 {
        return;
    }

    // Обходим только точки слияния (полииерархия или группа `equivalent_to`) в порядке `ClassId`.
    for cls in active {
        let eq_bm = closure.equiv_group_of(cls.id);
        if cls.parents.len() < 2 && eq_bm.is_none() {
            continue;
        }
        let Some(anc) = closure.ancestors_of(cls.id) else {
            continue;
        };
        if anc.intersection_len(&multi_owner_bm) < 2 {
            continue;
        }
        // Если класс не в `equiv_group`, новый ромб требует ≥ 2 родительских веток со спорными свойствами.
        if eq_bm.is_none() {
            let branches = cls
                .parents
                .iter()
                .filter(|e| {
                    closure
                        .ancestors_of(e.parent)
                        .is_some_and(|pa| !pa.is_disjoint(&multi_owner_bm))
                })
                .take(2)
                .count();
            if branches < 2 {
                continue;
            }
        }
        if check_join_node_diamonds(
            graph,
            cls,
            anc,
            eq_bm,
            &multi_owner_bm,
            &owner_props,
            closure,
            issues,
            &mut emitted,
        ) {
            return;
        }
    }
}

/// Проверяет конфликты дублирующихся привязок одного `PropId` внутри `own_properties` самого класса.
fn emit_self_prop_conflicts(
    class_id: ClassId,
    relevant: &[&ClassPropertyBinding],
    issues: &mut Vec<TBoxIssue>,
    emitted: &mut usize,
) -> bool {
    if relevant.len() < 2 {
        return false;
    }
    let mut by_prop: BTreeMap<PropId, &ClassPropertyBinding> = BTreeMap::new();
    let mut bad = Vec::new();
    for &b in relevant {
        if let Some(prev) = by_prop.get(&b.prop_id) {
            if bindings_conflict(prev, b) {
                bad.push(b.prop_id);
            }
        } else {
            by_prop.insert(b.prop_id, b);
        }
    }
    bad.sort_unstable();
    bad.dedup();
    for prop_id in bad {
        issues.push(TBoxIssue::error(TBoxIssueKind::DiamondPropertyConflict {
            class_id,
            prop_id,
        }));
        *emitted += 1;
        if *emitted >= MAX_DIAMOND_ISSUES {
            return true;
        }
    }
    false
}

/// Проверяет все спорные свойства в одной точке слияния `cls`, отсеивая унаследованные конфликты.
#[allow(clippy::too_many_arguments)]
fn check_join_node_diamonds(
    graph: &OntologyGraph,
    cls: &ClassDefinition,
    anc: &RoaringBitmap,
    eq_bm: Option<&RoaringBitmap>,
    multi_owner_bm: &RoaringBitmap,
    owner_props: &HashMap<u32, Vec<&ClassPropertyBinding>>,
    closure: &OntologyClosure,
    issues: &mut Vec<TBoxIssue>,
    emitted: &mut usize,
) -> bool {
    let own_overrides: HashSet<PropId> = if eq_bm.is_none() {
        cls.own_properties.iter().map(|b| b.prop_id).collect()
    } else {
        HashSet::new()
    };
    let mut by_prop: BTreeMap<PropId, Vec<(ClassId, &ClassPropertyBinding)>> = BTreeMap::new();
    for raw in anc & multi_owner_bm {
        if let Some(bindings) = owner_props.get(&raw) {
            let src = ClassId(raw);
            for &b in bindings {
                if eq_bm.is_none() && own_overrides.contains(&b.prop_id) {
                    continue;
                }
                by_prop.entry(b.prop_id).or_default().push((src, b));
            }
        }
    }
    for (prop_id, entries) in by_prop {
        if entries.len() < 2
            || !entries[1..]
                .iter()
                .any(|(_, b)| bindings_conflict(entries[0].1, b))
        {
            continue;
        }
        let min_srcs = select_minimal_sources(&entries, closure);
        if min_srcs.len() < 2
            || !min_srcs[1..]
                .iter()
                .any(|(_, b)| bindings_conflict(min_srcs[0].1, b))
        {
            continue;
        }
        if is_diamond_root(graph, closure, cls.id, eq_bm, &min_srcs) {
            issues.push(TBoxIssue::error(TBoxIssueKind::DiamondPropertyConflict {
                class_id: cls.id,
                prop_id,
            }));
            *emitted += 1;
            if *emitted >= MAX_DIAMOND_ISSUES {
                return true;
            }
        }
    }
    false
}

/// Отбирает недоминируемые источники свойства за $O(K)$ (`RoaringBitmap` при `K > 16`).
fn select_minimal_sources<'a>(
    entries: &[(ClassId, &'a ClassPropertyBinding)],
    closure: &OntologyClosure,
) -> Vec<(ClassId, &'a ClassPropertyBinding)> {
    if entries.len() <= LINEAR_SCAN_THRESHOLD {
        return entries
            .iter()
            .copied()
            .filter(|&(src, _)| {
                !entries.iter().any(|&(other, _)| {
                    other != src
                        && closure.is_subclass_of(other, src)
                        && !closure.is_subclass_of(src, other)
                })
            })
            .collect();
    }
    let mut dominated = RoaringBitmap::new();
    for &(src, _) in entries {
        if let Some(a) = closure.ancestors_of(src) {
            if let Some(eq) = closure.equiv_group_of(src) {
                dominated |= a - eq;
            } else {
                let mut strict = a.clone();
                strict.remove(src.0);
                dominated |= strict;
            }
        }
    }
    entries
        .iter()
        .copied()
        .filter(|&(src, _)| !dominated.contains(src.0))
        .collect()
}

/// Проверяет, что конфликт между `min_srcs` возник именно в `cls_id`, а не унаследован от родителя.
fn is_diamond_root(
    graph: &OntologyGraph,
    closure: &OntologyClosure,
    cls_id: ClassId,
    eq_bm: Option<&RoaringBitmap>,
    min_srcs: &[(ClassId, &ClassPropertyBinding)],
) -> bool {
    let parent_already_conflicts = |parent: ClassId| -> bool {
        let Some(p_anc) = closure.ancestors_of(parent) else {
            return false;
        };
        let mut first: Option<&ClassPropertyBinding> = None;
        for &(src, b) in min_srcs {
            if !p_anc.contains(src.0) {
                continue;
            }
            if let Some(prev) = first {
                if bindings_conflict(prev, b) {
                    return true;
                }
            } else {
                first = Some(b);
            }
        }
        false
    };
    if let Some(eq) = eq_bm {
        eq.iter().all(|raw| {
            graph.class(ClassId(raw)).is_some_and(|m| {
                !m.parents
                    .iter()
                    .any(|e| !eq.contains(e.parent.0) && parent_already_conflicts(e.parent))
            })
        })
    } else {
        graph.class(cls_id).is_some_and(|c| {
            !c.parents
                .iter()
                .any(|e| e.parent != cls_id && parent_already_conflicts(e.parent))
        })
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
///
/// Для размерных типов требует совпадения и `quantity`, и `canonical_unit` (инвариант I8).
fn is_type_refinement(base: &PropertyType, sub: &PropertyType, depth: usize) -> bool {
    use PropertyType as T;
    if depth > MAX_TYPE_REFINEMENT_DEPTH {
        return false;
    }
    match (base, sub) {
        (
            T::ScalarQuantity {
                quantity: qa,
                canonical_unit: ua,
            },
            T::ScalarQuantity {
                quantity: qb,
                canonical_unit: ub,
            },
        )
        | (
            T::Range {
                quantity: qa,
                canonical_unit: ua,
            },
            T::Range {
                quantity: qb,
                canonical_unit: ub,
            },
        ) => qa == qb && ua == ub,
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
///
/// Для `PropertyType::Struct` соблюдается closed-record семантика: неизвестные ключи отклоняются.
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
                    let Some(ft) = ft else {
                        return false;
                    };
                    stack.push((v, ft, depth + 1));
                }
            }
            _ => return false,
        }
    }
    true
}
