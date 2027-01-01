//! Типизированные направленные связи и унаследованные привязки свойств в T-Box онтологии.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{ClassId, PropId, RelationId};
use crate::ontology::types::{ClassPropertyBinding, OntologyScope};

/// Кардинальность типизированной связи `[min, max]` (`None` — верхняя граница не ограничена).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct Cardinality {
    /// Минимальное число исходящих связей.
    pub min: u32,
    /// Максимальное число исходящих связей (`None` — неограниченно).
    pub max: Option<u32>,
}

impl Cardinality {
    /// Создаёт кардинальность с указанными нижней и верхней границами.
    #[must_use]
    pub const fn new(min: u32, max: Option<u32>) -> Self {
        Self { min, max }
    }

    /// Проверяет корректность кардинальности (`min <= max` при наличии верхней границы).
    #[must_use]
    pub const fn is_valid(self) -> bool {
        let Some(max) = self.max else { return true };
        self.min <= max
    }
}

/// Определение типизированной направленной связи между объектами в T-Box онтологии.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RelationDefinition {
    /// Плотный идентификатор связи.
    pub id: RelationId,
    /// Уникальный машиночитаемый код связи (например, `"bounded_by"`, `"located_in"`).
    pub code: String,
    /// Отображаемое название связи на русском языке.
    pub label_ru: String,
    /// Область классов-источников (домен связи).
    pub domain_scope: OntologyScope,
    /// Область классов-приёмников (кодомен / диапазон связи).
    pub range_scope: OntologyScope,
    /// Кардинальность связи.
    pub cardinality: Cardinality,
    /// Опциональный идентификатор обратной связи (`inverse`).
    pub inverse: Option<RelationId>,
    /// Дополнительные атрибуты на самом ребре связи (например, площадь контакта).
    pub edge_properties: Vec<PropId>,
    /// Внешние справочные URI (IFC `IfcRel*`, `bSDD`, OWL).
    pub external_uris: Vec<String>,
}

/// Унаследованная или собственная привязка свойства с указанием класса-источника.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InheritedProperty {
    /// Привязка свойства (обязательность, значение по умолчанию, ограничение типа).
    pub binding: ClassPropertyBinding,
    /// Класс, определивший эту привязку (сам класс или один из его активных предков).
    pub source_class: ClassId,
}
