//! Проверка `default_value` и `override_type_constraint` в `own_properties` классов `T-Box`.
//!
//! Использует кэширование индексов `ScalarEnum` и `Struct` (`TypeCache`) по адресу узла
//! `PropertyType` (100% safe Rust) для исключения квадратичного `CPU` `DoS` на больших
//! массивах/структурах и соблюдает строгую проверку `canonical_unit` (инвариант I8)
//! и closed-record семантику структур.

use std::collections::{HashMap, HashSet};
use std::ptr;

use crate::ontology::graph::OntologyGraph;
use crate::ontology::pitfalls::{TBoxIssue, TBoxIssueKind};
use crate::ontology::types::{ClassDefinition, PropertyType, PropertyValue, StructFieldDef};

/// Максимальная глубина вложенности при проверке `PropertyValue` (защита от `DoS`).
const MAX_PROPERTY_VALUE_DEPTH: usize = 64;
/// Максимальная глубина вложенности при проверке уточнения `PropertyType` (защита от `DoS`).
const MAX_TYPE_REFINEMENT_DEPTH: usize = 32;

/// Проиндексированная метаинформация `PropertyType::Struct` для проверок за $O(|map|)$.
struct StructTypeIndex<'a> {
    /// Число уникальных обязательных полей (`required == true`).
    required_count: usize,
    /// Признак дублирующихся имён полей (нарушает однозначность closed-record, Fail-Closed).
    has_duplicate_fields: bool,
    /// Карта `имя поля -> (тип поля, флаг required)`.
    fields: HashMap<&'a str, (&'a PropertyType, bool)>,
}

/// Кэш индексов `ScalarEnum` и `Struct`, индексируемый по адресу неизменяемого `PropertyType`.
#[derive(Default)]
struct TypeCache<'a> {
    /// Множество допустимых кодов для каждого `PropertyType::ScalarEnum`.
    enums: HashMap<usize, HashSet<&'a str>>,
    /// Индекс полей и счётчик обязательных полей для каждого `PropertyType::Struct`.
    structs: HashMap<usize, StructTypeIndex<'a>>,
}

impl<'a> TypeCache<'a> {
    /// Возвращает кэшированное множество допустимых значений `ScalarEnum` за $O(1)$ амортизированно.
    fn enum_set(&mut self, ty: &'a PropertyType, allowed: &'a [String]) -> &HashSet<&'a str> {
        let key = ptr::from_ref(ty) as usize;
        self.enums
            .entry(key)
            .or_insert_with(|| allowed.iter().map(String::as_str).collect())
    }

    /// Возвращает кэшированный индекс полей `Struct` за $O(1)$ амортизированно.
    fn struct_index(
        &mut self,
        ty: &'a PropertyType,
        fields: &'a [StructFieldDef],
    ) -> &StructTypeIndex<'a> {
        let key = ptr::from_ref(ty) as usize;
        self.structs.entry(key).or_insert_with(|| {
            let mut map = HashMap::with_capacity(fields.len());
            let mut required_count = 0usize;
            let mut has_duplicate_fields = false;
            for f in fields {
                if map
                    .insert(f.name.as_str(), (&f.field_type, f.required))
                    .is_some()
                {
                    has_duplicate_fields = true;
                } else if f.required {
                    required_count += 1;
                }
            }
            StructTypeIndex {
                required_count,
                has_duplicate_fields,
                fields: map,
            }
        })
    }
}

/// Проверяет `default_value` и `override_type_constraint` в `own_properties` (работает и без `closure`).
pub(super) fn check_class_property_values(
    graph: &OntologyGraph,
    active: &[&ClassDefinition],
    issues: &mut Vec<TBoxIssue>,
) {
    let mut cache = TypeCache::default();
    for cls in active {
        for b in &cls.own_properties {
            let prop = graph.property(b.prop_id);
            let bad_override = b.override_type_constraint.as_ref().is_some_and(|ty| {
                // `is_type_refinement(ty, ty, 0)` отклоняет пустой `ScalarEnum` и глубину > 32.
                let base = prop.map_or(ty, |p| &p.value_type);
                !ty.has_valid_units() || !is_type_refinement(base, ty, 0, &mut cache)
            });
            let bad_default = b.default_value.as_ref().is_some_and(|val| {
                !is_valid_property_value(val)
                    || prop.is_some_and(|p| {
                        let eff = b.override_type_constraint.as_ref().unwrap_or(&p.value_type);
                        !value_matches_type(val, eff, &mut cache)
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
fn is_type_refinement<'a>(
    base: &'a PropertyType,
    sub: &'a PropertyType,
    depth: usize,
    cache: &mut TypeCache<'a>,
) -> bool {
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
        | (T::ScalarDate, T::ScalarDate)
        | (T::FireRating, T::FireRating) => true,
        (T::ScalarEnum { allowed_values: b }, T::ScalarEnum { allowed_values: s }) => {
            if s.is_empty() {
                return false;
            }
            let base_set = cache.enum_set(base, b);
            s.iter().all(|v| base_set.contains(v.as_str()))
        }
        (T::Array { item_type: b }, T::Array { item_type: s }) => {
            is_type_refinement(b, s, depth + 1, cache)
        }
        (T::Struct { fields: b }, T::Struct { fields: s }) => {
            // Собираем пары дочерних проверок из кэшированного индекса `base`, отклоняя дубликаты полей.
            let pairs = {
                let idx = cache.struct_index(base, b);
                if idx.has_duplicate_fields {
                    return false;
                }
                let mut seen_sub = HashSet::with_capacity(s.len());
                let mut matched_req = 0usize;
                let mut checks = Vec::with_capacity(s.len());
                for sf in s {
                    if !seen_sub.insert(sf.name.as_str()) {
                        return false;
                    }
                    let Some(&(bf_ty, bf_req)) = idx.fields.get(sf.name.as_str()) else {
                        return false;
                    };
                    if bf_req && !sf.required {
                        return false;
                    }
                    if bf_req {
                        matched_req += 1;
                    }
                    checks.push((bf_ty, &sf.field_type));
                }
                if matched_req != idx.required_count {
                    return false;
                }
                checks
            };
            pairs
                .into_iter()
                .all(|(bt, st)| is_type_refinement(bt, st, depth + 1, cache))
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

/// Итеративно проверяет совместимость `PropertyValue` с `PropertyType` за $O(|val|)$ через `TypeCache`.
///
/// Для `PropertyType::Struct` соблюдается closed-record семантика: неизвестные ключи отклоняются.
fn value_matches_type<'a>(
    root_val: &PropertyValue,
    root_ty: &'a PropertyType,
    cache: &mut TypeCache<'a>,
) -> bool {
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
            | (T::FireRating, V::FireRating(_))
            | (T::Range { .. }, V::Range { .. })
            | (T::Array { .. }, V::MaterialLayers(_))
            | (T::Struct { .. }, V::FireRating(_) | V::MaterialLayers(_)) => {}
            (T::ScalarEnum { allowed_values }, V::Enum(v)) => {
                if !cache.enum_set(ty, allowed_values).contains(v.as_str()) {
                    return false;
                }
            }
            (T::Array { item_type }, V::Array(items)) => {
                stack.extend(items.iter().map(|x| (x, item_type.as_ref(), depth + 1)));
            }
            (T::Struct { fields }, V::Struct(map)) => {
                let idx = cache.struct_index(ty, fields);
                if idx.has_duplicate_fields {
                    return false;
                }
                let mut matched_req = 0usize;
                for (k, v) in map {
                    let Some(&(ft, is_req)) = idx.fields.get(k.as_str()) else {
                        return false;
                    };
                    if is_req {
                        matched_req += 1;
                    }
                    stack.push((v, ft, depth + 1));
                }
                if matched_req != idx.required_count {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}
