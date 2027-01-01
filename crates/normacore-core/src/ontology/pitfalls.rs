//! Типы отчёта и находок Closed-World `T-Box` валидатора (Pitfall Gate)
//! и локальные проверки свойств, омонимов, модальности, связей и ролей.

use std::collections::HashMap;

use roaring::RoaringBitmap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::ontology::closure::OntologyClosure;
use crate::ontology::graph::OntologyGraph;
use crate::ontology::types::{JurisdictionProfile, MeasurementMethod, OntologyScope, PropertyType};
use crate::units::PhysicalQuantity;

/// Англоязычные стоп-фразы деонтической модальности в именах свойств (обе границы слов).
const EN_MODALITY_PHRASES: &[&str] = &[
    "min required",
    "max allowed",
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
    "требуемый минимум",
    "требуемый максимум",
    "нормативный минимум",
    "нормативный максимум",
];

/// Уровень критичности находки Closed-World `T-Box` валидатора.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TBoxSeverity {
    /// Блокирующая ошибка целостности или логического противоречия (`is_valid = false`).
    Error,
    /// Предупреждение о качестве таксономии (не блокирует валидность графа).
    Warning,
}

/// Минимальное объяснение неудовлетворимости класса из-за противоречия `DisjointWith`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DisjointExplanation {
    /// Корневой неудовлетворимый класс (точка возникновения противоречия).
    pub class_id: ClassId,
    /// Первый класс непересекающейся пары (`DisjointWith`).
    pub disjoint_a: ClassId,
    /// Второй класс непересекающейся пары (`DisjointWith`).
    pub disjoint_b: ClassId,
    /// Кратчайший путь вверх по наследованию и эквивалентности от `class_id` к `disjoint_a`.
    pub path_to_a: Vec<ClassId>,
    /// Кратчайший путь вверх по наследованию и эквивалентности от `class_id` к `disjoint_b`.
    pub path_to_b: Vec<ClassId>,
}

/// Минимальное объяснение неудовлетворимости нормативной роли из-за `DisjointWith`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleDisjointExplanation {
    /// Корневая неудовлетворимая роль (точка возникновения противоречия).
    pub role_id: RoleId,
    /// Первая роль несовместимой пары (`DisjointWith`).
    pub disjoint_a: RoleId,
    /// Вторая роль несовместимой пары (`DisjointWith`).
    pub disjoint_b: RoleId,
    /// Кратчайший путь вверх по иерархии ролей от `role_id` к `disjoint_a`.
    pub path_to_a: Vec<RoleId>,
    /// Кратчайший путь вверх по иерархии ролей от `role_id` к `disjoint_b`.
    pub path_to_b: Vec<RoleId>,
}

/// Типизированный дефект `T-Box` онтологии без строковых аллокаций на горячем пути.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TBoxIssueKind {
    /// Цикл строгого наследования в `parents` классов (отсортированная SCC).
    InheritanceCycle(Vec<ClassId>),
    /// Строгое наследование внутри компоненты `equivalent_to` или цикл между компонентами.
    EquivalenceInheritanceCycle(Vec<ClassId>),
    /// Несимметричное объявление `equivalent_to` (нет обратной ссылки или цель неактивна).
    AsymmetricEquivalence {
        /// Класс-источник односторонней ссылки эквивалентности.
        from: ClassId,
        /// Целевой класс без обратной ссылки либо отсутствующий/удалённый.
        to: ClassId,
    },
    /// Цикл в иерархии нормативных ролей (отсортированная SCC).
    RoleCycle(Vec<RoleId>),
    /// Неудовлетворимый класс, одновременно наследующий непересекающуюся пару `DisjointWith`.
    UnsatisfiableClass(DisjointExplanation),
    /// Неудовлетворимая роль, одновременно наследующая несовместимую пару `DisjointWith`.
    UnsatisfiableRole(RoleDisjointExplanation),
    /// Избыточное транзитивное ребро наследования (`child -> parent` следует из другого родителя).
    RedundantParentEdge {
        /// Дочерний класс.
        child: ClassId,
        /// Избыточный родительский класс.
        parent: ClassId,
    },
    /// Повторяющееся ребро наследования к одному и тому же родителю.
    DuplicateParentEdge {
        /// Дочерний класс.
        child: ClassId,
        /// Продублированный родительский класс.
        parent: ClassId,
    },
    /// У класса назначено более одного основного (`is_primary`) родителя.
    MultiplePrimaryParents {
        /// Класс-нарушитель.
        class_id: ClassId,
        /// Отсортированный список всех родителей, отмеченных `is_primary`.
        primary_parents: Vec<ClassId>,
    },
    /// Активный класс не достигает ни одного замороженного корня `FrozenRoot` (инвариант I7).
    UnrootedClass(ClassId),
    /// Класс находится в осиротевшем состоянии `ClassLifecycle::Orphan`.
    OrphanClass(ClassId),
    /// Листовой «класс-обёртка» без свойств, правил, абстрактности и `DisjointWith`.
    WrapperClassWithoutSemantics(ClassId),
    /// Ребро `parents` ссылается на несуществующий в графе `ClassId`.
    UnknownParentReference {
        /// Дочерний класс.
        class_id: ClassId,
        /// Отсутствующий идентификатор родительского класса.
        missing_parent: ClassId,
    },
    /// Привязка `own_properties` класса ссылается на несуществующий `PropId`.
    UnknownPropertyReference {
        /// Класс с некорректной ссылкой на свойство.
        class_id: ClassId,
        /// Отсутствующий идентификатор свойства.
        missing_prop: PropId,
    },
    /// Несовместимость `canonical_unit` и `PhysicalQuantity` в типе свойства (включая вложенные).
    InvalidUnitForQuantity(PropId),
    /// Деонтическая модальность в коде или названии свойства (нарушение инварианта I7).
    ModalityInPropertyName(PropId),
    /// Омонимы свойств без различающих `MeasurementMethod` или `JurisdictionProfile`.
    HomonymWithoutMeasurementMethod(Vec<PropId>),
    /// Некорректная кардинальность связи (`min > max`).
    InvalidRelationCardinality {
        /// Связь с некорректной кардинальностью.
        relation_id: RelationId,
        /// Заданная нижняя граница `min`.
        min: u32,
        /// Заданная верхняя граница `max`.
        max: Option<u32>,
    },
    /// Пустая область применимости (`domain_scope` или `range_scope`) типизированной связи.
    EmptyRelationScope {
        /// Связь с пустой областью.
        relation_id: RelationId,
        /// Признак домена (`true` — `domain_scope`, `false` — `range_scope`).
        is_domain: bool,
    },
    /// Нарушена целостность или симметрия обратной связи `inverse`.
    BrokenInverseRelation {
        /// Проверяемая связь.
        relation_id: RelationId,
        /// Указанный в `inverse` идентификатор обратной связи.
        inverse_id: RelationId,
    },
    /// Атрибут ребра `edge_properties` ссылается на несуществующий `PropId`.
    UnknownRelationEdgeProperty {
        /// Связь с некорректной ссылкой на свойство ребра.
        relation_id: RelationId,
        /// Отсутствующий идентификатор свойства.
        missing_prop: PropId,
    },
    /// Некорректное значение по умолчанию или ограничение типа в привязке свойства класса
    /// (например, инвертированный диапазон `min > max`, неположительная толщина слоя или невалидные единицы).
    InvalidPropertyDefaultValue {
        /// Класс с некорректной привязкой свойства.
        class_id: ClassId,
        /// Идентификатор проблемного свойства.
        prop_id: PropId,
    },
    /// Область `applicable_to` активной роли не покрывает ни одного активного класса.
    RoleApplicableToEmptyScope(RoleId),
}

/// Отдельная запись отчёта `T-Box` валидатора с уровнем критичности и типизированным дефектом.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TBoxIssue {
    /// Уровень критичности (`Error` или `Warning`).
    pub severity: TBoxSeverity,
    /// Типизированное описание дефекта на идентификаторах `T-Box`.
    pub kind: TBoxIssueKind,
}

impl TBoxIssue {
    /// Создаёт блокирующую ошибку валидации.
    #[must_use]
    pub const fn error(kind: TBoxIssueKind) -> Self {
        Self {
            severity: TBoxSeverity::Error,
            kind,
        }
    }

    /// Создаёт предупреждение о качестве таксономии.
    #[must_use]
    pub const fn warning(kind: TBoxIssueKind) -> Self {
        Self {
            severity: TBoxSeverity::Warning,
            kind,
        }
    }
}

/// Сводная статистика прогона Closed-World `T-Box` валидатора.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidationStats {
    /// Число активных (не-`Deleted`) классов в графе.
    pub active_classes: usize,
    /// Число активных (не-`Deleted`) ролей в графе.
    pub active_roles: usize,
    /// Общее число определений свойств.
    pub properties: usize,
    /// Общее число определений типизированных связей.
    pub relations: usize,
    /// Количество блокирующих ошибок (`TBoxSeverity::Error`).
    pub error_count: usize,
    /// Количество предупреждений (`TBoxSeverity::Warning`).
    pub warning_count: usize,
    /// Количество избыточных транзитивных рёбер наследования.
    pub redundant_edges: usize,
    /// Количество уникальных неудовлетворимых классов.
    pub unsatisfiable_classes: usize,
}

/// Итоговый отчёт Closed-World `T-Box` валидатора (Pitfall Gate).
#[derive(Debug, Clone)]
pub struct TBoxValidationReport {
    /// Итоговый вердикт валидности (`true`, если `stats.error_count == 0`).
    pub is_valid: bool,
    /// Полный детерминированный список обнаруженных ошибок и предупреждений.
    pub issues: Vec<TBoxIssue>,
    /// Предвычисленное замыкание `OntologyClosure` (`None` при наличии циклов).
    pub closure: Option<OntologyClosure>,
    /// Сводные метрики проверенного графа и найденных дефектов.
    pub stats: ValidationStats,
}

/// Ключ хеш-группировки свойств для поиска омонимов без `MeasurementMethod` за $O(P)$.
type HomonymKey = (
    String,
    Option<PhysicalQuantity>,
    Option<MeasurementMethod>,
    JurisdictionProfile,
);

/// Выполняет локальные проверки свойств, омонимов, модальности, связей и областей ролей.
pub(crate) fn run_local_checks(
    graph: &OntologyGraph,
    closure: Option<&OntologyClosure>,
    issues: &mut Vec<TBoxIssue>,
) {
    check_properties(graph, issues);
    check_relations(graph, closure, issues);
    let mut roles: Vec<_> = graph.roles().iter().filter(|r| !r.is_deleted()).collect();
    roles.sort_unstable_by_key(|r| r.id);
    for role in roles {
        if is_scope_empty(graph, closure, &role.applicable_to) {
            issues.push(TBoxIssue::error(TBoxIssueKind::RoleApplicableToEmptyScope(
                role.id,
            )));
        }
    }
}

/// Проверяет свойства: единицы СИ, модальность в имени и омонимы за $O(P)$.
fn check_properties(graph: &OntologyGraph, issues: &mut Vec<TBoxIssue>) {
    use TBoxIssueKind as K;
    let mut props: Vec<_> = graph.properties().iter().collect();
    props.sort_unstable_by_key(|p| p.id);
    // Переиспользуемый буфер нормализации слов снижает число аллокаций; SipHash защищает от HashDoS.
    let mut buf = String::new();
    let mut groups: HashMap<HomonymKey, Vec<PropId>> = HashMap::with_capacity(props.len());

    for prop in props {
        if !prop.value_type.has_valid_units() {
            issues.push(TBoxIssue::error(K::InvalidUnitForQuantity(prop.id)));
        }
        if has_modality(&prop.code, &mut buf) || has_modality(&prop.label_ru, &mut buf) {
            issues.push(TBoxIssue::error(K::ModalityInPropertyName(prop.id)));
        }
        if !prop.deprecated {
            normalize_words_into(&prop.label_ru, &mut buf);
            let key: HomonymKey = (
                buf.clone(),
                extract_quantity(&prop.value_type),
                prop.measurement_method.clone(),
                prop.jurisdiction_profile,
            );
            groups.entry(key).or_default().push(prop.id);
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
    for prop_ids in conflicts {
        issues.push(TBoxIssue::error(K::HomonymWithoutMeasurementMethod(
            prop_ids,
        )));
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
        if !rel.cardinality.is_valid() {
            issues.push(TBoxIssue::error(K::InvalidRelationCardinality {
                relation_id: rel.id,
                min: rel.cardinality.min,
                max: rel.cardinality.max,
            }));
        }
        let dom_empty = is_scope_empty(graph, closure, &rel.domain_scope);
        let rng_empty = is_scope_empty(graph, closure, &rel.range_scope);
        for (empty, is_domain) in [(dom_empty, true), (rng_empty, false)] {
            if empty {
                issues.push(TBoxIssue::error(K::EmptyRelationScope {
                    relation_id: rel.id,
                    is_domain,
                }));
            }
        }
        if let Some(inv_id) = rel.inverse {
            let broken = graph.relation(inv_id).is_none_or(|inv| {
                inv.inverse != Some(rel.id)
                    || closure.is_some_and(|cl| {
                        !dom_empty
                            && !rng_empty
                            && (!cl.scopes_intersect(&rel.domain_scope, &inv.range_scope)
                                || !cl.scopes_intersect(&rel.range_scope, &inv.domain_scope))
                    })
            });
            if broken {
                issues.push(TBoxIssue::error(K::BrokenInverseRelation {
                    relation_id: rel.id,
                    inverse_id: inv_id,
                }));
            }
        }
        for &missing_prop in &rel.edge_properties {
            if graph.property(missing_prop).is_none() {
                issues.push(TBoxIssue::error(K::UnknownRelationEdgeProperty {
                    relation_id: rel.id,
                    missing_prop,
                }));
            }
        }
    }
}

/// Проверяет, пуста ли область применимости `OntologyScope` (с учётом замыкания и конфликтов ролей).
fn is_scope_empty(
    graph: &OntologyGraph,
    closure: Option<&OntologyClosure>,
    scope: &OntologyScope,
) -> bool {
    let Some(cl) = closure else {
        return !scope.include_classes.iter().any(|&cid| {
            graph.class(cid).is_some_and(|c| !c.is_deleted())
                && !scope.exclude_classes.contains(&cid)
        });
    };
    if cl.resolve_scope(scope).is_empty() {
        return true;
    }
    if scope.required_roles.is_empty() {
        return false;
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
        PropertyType::Array { .. }
        | PropertyType::ScalarInt
        | PropertyType::ScalarBool
        | PropertyType::ScalarString
        | PropertyType::ScalarEnum { .. }
        | PropertyType::ScalarDate
        | PropertyType::Struct { .. } => None,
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
