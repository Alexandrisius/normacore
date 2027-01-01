//! Типы ошибок, `serde`-модели документа `OWL 2` `JSON-LD` и таблицы резолвинга `@id`
//! для lossless round-trip экспорта и импорта `OntologyGraph`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::ids::{ClassId, PropId, RoleId};
use crate::ontology::roots::UpperRootKind;
use crate::ontology::types::{
    Cardinality, ClassLifecycle, ClassMutability, ClassPropertyBinding, JurisdictionProfile,
    MeasurementMethod, OntologyScope, PropertyType, PropertyValue,
};

/// Внутренний псевдоним результата разбора/импорта `JSON-LD`.
pub(super) type Res<T> = Result<T, ExportError>;

/// Ошибки импорта `T-Box` онтологии из `JSON-LD`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExportError {
    /// Корневой элемент `JSON-LD` не является JSON-объектом.
    #[error("корневой документ JSON-LD должен быть объектом")]
    InvalidRoot,
    /// Отсутствует обязательный массив `@graph` или он имеет неверный тип.
    #[error("отсутствует обязательный массив `@graph` в документе JSON-LD")]
    MissingGraph,
    /// Узел в массиве `@graph` имеет некорректную структуру, `@id` или `@type`.
    #[error("некорректный узел `@graph[{index}]`: {message}")]
    InvalidNode {
        /// Позиция узла в массиве `@graph`.
        index: usize,
        /// Описание структурной ошибки узла.
        message: String,
    },
    /// Поле узла отсутствует или содержит значение несовместимого типа.
    #[error("некорректное поле `{field}` в узле `{node_id}`: {message}")]
    InvalidField {
        /// Идентификатор `@id` узла.
        node_id: String,
        /// Имя проблемного поля `JSON-LD`.
        field: &'static str,
        /// Детальное описание ошибки разбора поля.
        message: String,
    },
    /// Ссылка указывает на несуществующий узел или узел несовместимого типа.
    #[error("некорректная ссылка `{target}` в поле `{field}` узла `{node_id}`")]
    InvalidReference {
        /// Идентификатор `@id` узла-источника.
        node_id: String,
        /// Имя ссылочного поля.
        field: &'static str,
        /// Неразрешённый целевой `@id`.
        target: String,
    },
    /// Обнаружен дублирующийся идентификатор `@id` или числовой `nc:id`.
    #[error("дублирующийся идентификатор узла JSON-LD: `{0}`")]
    DuplicateId(String),
    /// Обнаружен дублирующийся машиночитаемый код `nc:code` в пределах одной категории.
    #[error("дублирующийся код `{code}` для категории `{kind}`")]
    DuplicateCode {
        /// Категория сущности (`class`, `role`, `property`, `relation`).
        kind: &'static str,
        /// Повторяющийся машиночитаемый код.
        code: String,
    },
    /// Массив `@graph` превышает допустимый лимит узлов при импорте (защита от `OOM` `DoS`).
    #[error("превышен лимит узлов JSON-LD: получено {count}, максимум {max}")]
    GraphTooLarge {
        /// Фактическое число узлов в `@graph`.
        count: usize,
        /// Максимально допустимое число узлов.
        max: usize,
    },
    /// Суммарное число ссылок и рёбер в `@graph` превышает допустимый лимит (защита от `DoS`).
    #[error("превышен лимит ссылок и рёбер JSON-LD: получено {count}, максимум {max}")]
    TooManyEdges {
        /// Фактическое число ссылок и рёбер.
        count: usize,
        /// Максимально допустимое число ссылок и рёбер.
        max: usize,
    },
    /// Число разреженных 16-битных сегментов `nc:id` превышает допустимый лимит.
    #[error(
        "превышен лимит разреженных сегментов `nc:id` для категории `{kind}`: получено {count}, максимум {max}"
    )]
    TooManySparseIdBuckets {
        /// Категория сущности (`class`, `role`, `property`, `relation`).
        kind: &'static str,
        /// Фактическое число задействованных сегментов `nc:id`.
        count: usize,
        /// Максимально допустимое число сегментов `nc:id`.
        max: usize,
    },
}

/// Максимальная длина фрагмента пользовательского ввода в сообщении об ошибке (в байтах `UTF-8`).
const MAX_ERROR_SNIPPET_BYTES: usize = 64;

/// Максимальное число разреженных 16-битных сегментов `nc:id` на категорию
/// (защита от раздувания `RoaringBitmap` при разреженных `ID`).
const MAX_SPARSE_ID_BUCKETS: usize = 64;

/// Заменяет управляющие символы на пробел (защита от `log forging` и `ANSI` `ESC`) и усекает
/// фрагмент до `max_bytes` байт по границе `char` с добавлением `...`.
pub(super) fn truncate_snippet_max(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes + 3));
    let mut truncated = false;
    for ch in raw.chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > max_bytes {
            truncated = true;
            break;
        }
        out.push(safe);
    }
    if truncated {
        out.push_str("...");
    }
    out
}

/// Усекает фрагмент пользовательского ввода до `MAX_ERROR_SNIPPET_BYTES` байт (`64`).
pub(super) fn truncate_snippet(raw: &str) -> String {
    truncate_snippet_max(raw, MAX_ERROR_SNIPPET_BYTES)
}

/// Значение `ClassMutability` по умолчанию при импорте `JSON-LD`.
const fn def_mut() -> ClassMutability {
    ClassMutability::Extensible
}
/// Значение `ClassLifecycle` по умолчанию при импорте `JSON-LD`.
const fn def_life() -> ClassLifecycle {
    ClassLifecycle::Active
}
/// Значение `JurisdictionProfile` по умолчанию при импорте `JSON-LD`.
const fn def_jur() -> JurisdictionProfile {
    JurisdictionProfile::Global
}
/// Значение `true` по умолчанию для `includeSubclasses`.
const fn def_true() -> bool {
    true
}

/// Корневой документ `OWL 2` `JSON-LD` (`@context` и `@graph`) для детерминированной сериализации.
#[derive(Serialize)]
pub(super) struct JsonLdDoc<'a> {
    #[serde(rename = "@context")]
    context: BTreeMap<&'static str, Value>,
    #[serde(rename = "@graph")]
    graph: &'a [JsonNode],
}

impl<'a> JsonLdDoc<'a> {
    /// Создаёт документ со стандартными префиксами `OWL`/`RDF`/`RDFS`/`SKOS`/`XSD`, `nc`
    /// и `W3C` `JSON-LD` `1.1` `@type: @id` аннотациями ссылочных предикатов.
    pub(super) fn new(nc: &str, graph: &'a [JsonNode]) -> Self {
        let s = |v: &str| Value::String(v.to_owned());
        let id_ref = || json!({ "@type": "@id" });
        let map_id = |iri: &str| json!({ "@id": iri, "@type": "@id" });
        let json_lit = |iri: &str| json!({ "@id": iri, "@type": "@json" });
        Self {
            context: BTreeMap::from([
                ("@version", json!(1.1)),
                ("owl", s("http://www.w3.org/2002/07/owl#")),
                ("rdf", s("http://www.w3.org/1999/02/22-rdf-syntax-ns#")),
                ("rdfs", s("http://www.w3.org/2000/01/rdf-schema#")),
                ("skos", s("http://www.w3.org/2004/02/skos/core#")),
                ("xsd", s("http://www.w3.org/2001/XMLSchema#")),
                ("nc", s(nc)),
                ("rdfs:subClassOf", id_ref()),
                ("owl:disjointWith", id_ref()),
                ("owl:equivalentClass", id_ref()),
                ("owl:inverseOf", id_ref()),
                ("skos:exactMatch", id_ref()),
                ("nc:primaryParent", id_ref()),
                ("nc:ownerClass", id_ref()),
                ("nc:edgeProperties", id_ref()),
                ("nc:valueType", json_lit("nc:valueType")),
                ("nc:cardinality", json_lit("nc:cardinality")),
                ("nc:measurementMethod", json_lit("nc:measurementMethod")),
                ("nc:jurisdictionProfile", json_lit("nc:jurisdictionProfile")),
                ("property", map_id("nc:property")),
                ("required", s("nc:required")),
                ("defaultValue", json_lit("nc:defaultValue")),
                (
                    "overrideTypeConstraint",
                    json_lit("nc:overrideTypeConstraint"),
                ),
                ("includeClasses", map_id("nc:includeClasses")),
                ("excludeClasses", map_id("nc:excludeClasses")),
                ("includeSubclasses", s("nc:includeSubclasses")),
                ("requiredRoles", map_id("nc:requiredRoles")),
                ("excludedRoles", map_id("nc:excludedRoles")),
            ]),
            graph,
        }
    }
}

/// Представление метки `rdfs:label` (поддерживает `{ "@value": ... }` и простую строку).
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum JsonLabel {
    /// Языковой литерал `JSON-LD`.
    Lang {
        #[serde(rename = "@value")]
        value: String,
        #[serde(rename = "@language")]
        language: String,
    },
    /// Простая строковая метка (для внешнего `JSON-LD`).
    Plain(String),
}

impl JsonLabel {
    /// Создаёт русскоязычный литерал `JSON-LD`.
    pub(super) fn ru(text: &str) -> Self {
        Self::Lang {
            value: text.to_owned(),
            language: "ru".to_owned(),
        }
    }
    /// Извлекает текст метки независимо от формы представления.
    pub(super) fn into_text(self) -> String {
        match self {
            Self::Lang { value, .. } | Self::Plain(value) => value,
        }
    }
}

/// Сериализуемая привязка свойства `nc:ownProperties` в `JSON-LD`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct JsonPropBinding {
    pub(super) property: String,
    #[serde(default)]
    pub(super) required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) default_value: Option<PropertyValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) override_type_constraint: Option<PropertyType>,
}

impl JsonPropBinding {
    /// Восстанавливает `ClassPropertyBinding` со строгим резолвингом ссылки свойства.
    pub(super) fn into_binding(self, n: &str, pt: &IdTable<PropId>) -> Res<ClassPropertyBinding> {
        Ok(ClassPropertyBinding {
            prop_id: pt.get(n, "nc:ownProperties", &self.property)?,
            required: self.required,
            default_value: self.default_value,
            override_type_constraint: self.override_type_constraint,
        })
    }
}

/// Сериализуемая область применимости `OntologyScope` в `JSON-LD`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct JsonScope {
    #[serde(default)]
    pub(super) include_classes: Vec<String>,
    #[serde(default)]
    pub(super) exclude_classes: Vec<String>,
    #[serde(default = "def_true")]
    pub(super) include_subclasses: bool,
    #[serde(default)]
    pub(super) required_roles: Vec<String>,
    #[serde(default)]
    pub(super) excluded_roles: Vec<String>,
}

impl JsonScope {
    /// Восстанавливает `OntologyScope` со строгим резолвингом ссылок `@id`.
    pub(super) fn to_scope(
        &self,
        n: &str,
        f: &'static str,
        ct: &IdTable<ClassId>,
        rt: &IdTable<RoleId>,
    ) -> Res<OntologyScope> {
        Ok(OntologyScope {
            include_classes: ct.get_all(n, f, &self.include_classes)?,
            exclude_classes: ct.get_all(n, f, &self.exclude_classes)?,
            include_subclasses: self.include_subclasses,
            required_roles: rt.get_all(n, f, &self.required_roles)?,
            excluded_roles: rt.get_all(n, f, &self.excluded_roles)?,
        })
    }
}

/// Типизированная специфика узла `@graph` по тегу `@type`.
#[derive(Serialize, Deserialize)]
#[serde(tag = "@type")]
pub(super) enum JsonBody {
    /// Специфические поля `owl:Class`.
    #[serde(rename = "owl:Class")]
    Class {
        #[serde(rename = "nc:root")]
        root: UpperRootKind,
        #[serde(rename = "nc:mutability", default = "def_mut")]
        mutability: ClassMutability,
        #[serde(rename = "nc:lifecycle", default = "def_life")]
        lifecycle: ClassLifecycle,
        #[serde(rename = "nc:abstract", default)]
        is_abstract: bool,
        #[serde(rename = "nc:hasAttachedRules", default)]
        has_attached_rules: bool,
        #[serde(rename = "rdfs:subClassOf", default)]
        parents: Vec<String>,
        #[serde(rename = "nc:primaryParent", default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        primary_parent: Option<String>,
        #[serde(rename = "owl:disjointWith", default)]
        disjoint_with: Vec<String>,
        #[serde(rename = "owl:equivalentClass", default)]
        equivalent_to: Vec<String>,
        #[serde(rename = "nc:ownProperties", default)]
        own_properties: Vec<JsonPropBinding>,
    },
    /// Специфические поля `nc:Role`.
    #[serde(rename = "nc:Role")]
    Role {
        #[serde(rename = "nc:mutability", default = "def_mut")]
        mutability: ClassMutability,
        #[serde(rename = "nc:lifecycle", default = "def_life")]
        lifecycle: ClassLifecycle,
        #[serde(rename = "rdfs:subClassOf", default)]
        parents: Vec<String>,
        #[serde(rename = "owl:disjointWith", default)]
        disjoint_with: Vec<String>,
        #[serde(rename = "nc:applicableTo")]
        applicable_to: Box<JsonScope>,
    },
    /// Специфические поля `owl:DatatypeProperty`.
    #[serde(rename = "owl:DatatypeProperty")]
    Property {
        #[serde(rename = "nc:valueType")]
        value_type: PropertyType,
        #[serde(rename = "nc:measurementMethod", default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        measurement_method: Option<MeasurementMethod>,
        #[serde(rename = "nc:jurisdictionProfile", default = "def_jur")]
        jurisdiction_profile: JurisdictionProfile,
        #[serde(rename = "nc:ownerClass", default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        owner_class: Option<String>,
        #[serde(rename = "nc:isDerived", default)]
        is_derived: bool,
        #[serde(rename = "nc:deprecated", default)]
        deprecated: bool,
    },
    /// Специфические поля `owl:ObjectProperty`.
    #[serde(rename = "owl:ObjectProperty")]
    Relation {
        #[serde(rename = "nc:domainScope")]
        domain_scope: Box<JsonScope>,
        #[serde(rename = "nc:rangeScope")]
        range_scope: Box<JsonScope>,
        #[serde(rename = "nc:cardinality")]
        cardinality: Cardinality,
        #[serde(rename = "owl:inverseOf", default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        inverse: Option<String>,
        #[serde(rename = "nc:edgeProperties", default)]
        edge_properties: Vec<String>,
    },
}

/// Полный узел массива `@graph` с общими полями и встроенным типизированным телом.
#[derive(Serialize, Deserialize)]
pub(super) struct JsonNode {
    #[serde(rename = "@id")]
    pub(super) id: String,
    #[serde(rename = "nc:id", default)]
    pub(super) raw_id: Option<u32>,
    #[serde(rename = "nc:code")]
    pub(super) code: String,
    #[serde(rename = "rdfs:label")]
    pub(super) label: JsonLabel,
    #[serde(rename = "skos:exactMatch", default)]
    pub(super) external_uris: Vec<String>,
    #[serde(flatten)]
    pub(super) body: JsonBody,
}

impl JsonNode {
    /// Конструирует узел с отсортированными внешними URI и русскоязычной меткой.
    pub(super) fn new(id: String, raw: u32, meta: (&str, &str, &[String]), body: JsonBody) -> Self {
        let mut external_uris = meta.2.to_vec();
        external_uris.sort_unstable();
        external_uris.dedup();
        Self {
            id,
            raw_id: Some(raw),
            code: meta.0.to_owned(),
            label: JsonLabel::ru(meta.1),
            external_uris,
            body,
        }
    }
}

/// Таблица соответствий `@id -> Id` одной категории с контролем уникальности `nc:id`,
/// лимитом разреженных сегментов и защитой от `HashDoS` (`SipHash`) и исчерпания `u32`.
pub(super) struct IdTable<Id> {
    map: HashMap<String, Id>,
    used: HashSet<u32>,
    buckets: HashSet<u16>,
    next: u64,
}

impl<Id> Default for IdTable<Id> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            used: HashSet::new(),
            buckets: HashSet::new(),
            next: 0,
        }
    }
}

impl<Id: Copy> IdTable<Id> {
    /// Регистрирует `@id` с явным `nc:id` или автогенерацией свободного `u32` без риска зацикливания.
    pub(super) fn reg(
        &mut self,
        kind: &'static str,
        iri: &str,
        raw: Option<u32>,
        wrap: fn(u32) -> Id,
    ) -> Res<()> {
        let num = match raw {
            Some(n) if self.used.insert(n) => n,
            Some(n) => {
                return Err(ExportError::DuplicateId(format!(
                    "{} (nc:id={n})",
                    truncate_snippet(iri)
                )));
            }
            None => {
                let mut chosen = None;
                while let Ok(cand) = u32::try_from(self.next) {
                    self.next += 1;
                    if self.used.insert(cand) {
                        chosen = Some(cand);
                        break;
                    }
                }
                chosen.ok_or_else(|| ExportError::InvalidField {
                    node_id: truncate_snippet(iri),
                    field: "nc:id",
                    message: "исчерпан диапазон идентификаторов u32".to_owned(),
                })?
            }
        };
        let bucket = u16::try_from(num >> 16).unwrap_or(u16::MAX);
        self.buckets.insert(bucket);
        if self.buckets.len() > MAX_SPARSE_ID_BUCKETS {
            return Err(ExportError::TooManySparseIdBuckets {
                kind,
                count: self.buckets.len(),
                max: MAX_SPARSE_ID_BUCKETS,
            });
        }
        self.map.insert(iri.to_owned(), wrap(num));
        Ok(())
    }
    /// Резолвит обязательную ссылку `@id` или возвращает `ExportError::InvalidReference`.
    pub(super) fn get(&self, n: &str, f: &'static str, t: &str) -> Res<Id> {
        self.map
            .get(t)
            .copied()
            .ok_or_else(|| ExportError::InvalidReference {
                node_id: truncate_snippet(n),
                field: f,
                target: truncate_snippet(t),
            })
    }
    /// Резолвит опциональную ссылку `@id`.
    pub(super) fn get_opt(&self, n: &str, f: &'static str, t: Option<&str>) -> Res<Option<Id>> {
        t.map(|s| self.get(n, f, s)).transpose()
    }
    /// Резолвит список ссылок `@id`.
    pub(super) fn get_all(&self, n: &str, f: &'static str, ts: &[String]) -> Res<Vec<Id>> {
        ts.iter().map(|s| self.get(n, f, s)).collect()
    }
}
