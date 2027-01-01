//! Типы отчёта и находок Closed-World `T-Box` валидатора (`Pitfall Gate`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::ontology::closure::OntologyClosure;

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
    /// Цикл строгого наследования в `parents` классов (отсортированная `SCC`).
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
    /// Цикл в иерархии нормативных ролей (отсортированная `SCC`).
    RoleCycle(Vec<RoleId>),
    /// Неудовлетворимый класс, одновременно наследующий непересекающуюся пару `DisjointWith`.
    UnsatisfiableClass(DisjointExplanation),
    /// Неудовлетворимая роль, одновременно наследующая несовместимую пару `DisjointWith`.
    UnsatisfiableRole(RoleDisjointExplanation),
    /// Неразрешимый ромбовидный конфликт унаследованного свойства без явного переопределения.
    DiamondPropertyConflict {
        /// Корневой класс, на котором возник конфликт наследования свойства.
        class_id: ClassId,
        /// Идентификатор конфликтующего свойства.
        prop_id: PropId,
    },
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
    /// Ребро `parents` роли ссылается на несуществующий в графе `RoleId`.
    UnknownRoleParentReference {
        /// Дочерняя роль с некорректной ссылкой на родителя.
        role_id: RoleId,
        /// Отсутствующий идентификатор родительской роли.
        missing_parent: RoleId,
    },
    /// Привязка `own_properties` класса ссылается на несуществующий `PropId`.
    UnknownPropertyReference {
        /// Класс с некорректной ссылкой на свойство.
        class_id: ClassId,
        /// Отсутствующий идентификатор свойства.
        missing_prop: PropId,
    },
    /// Поле `owner_class` определения свойства ссылается на несуществующий в графе `ClassId`.
    UnknownPropertyOwnerClass {
        /// Свойство с некорректным классом-владельцем.
        prop_id: PropId,
        /// Отсутствующий идентификатор класса-владельца.
        missing_class: ClassId,
    },
    /// Объявление `disjoint_with` класса ссылается на несуществующий в графе `ClassId`.
    UnknownDisjointClassReference {
        /// Класс с некорректной ссылкой `disjoint_with`.
        class_id: ClassId,
        /// Отсутствующий идентификатор непересекающегося класса.
        missing_target: ClassId,
    },
    /// Объявление `disjoint_with` роли ссылается на несуществующий в графе `RoleId`.
    UnknownDisjointRoleReference {
        /// Роль с некорректной ссылкой `disjoint_with`.
        role_id: RoleId,
        /// Отсутствующий идентификатор несовместимой роли.
        missing_target: RoleId,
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
    /// (инвертированный `Range`, неположительная толщина слоя, невалидное сужение или несовпадение типа).
    InvalidPropertyDefaultValue {
        /// Класс с некорректной привязкой свойства.
        class_id: ClassId,
        /// Идентификатор проблемного свойства.
        prop_id: PropId,
    },
    /// Область `domain_scope` или `range_scope` связи ссылается на несуществующий `ClassId`.
    UnknownRelationScopeClass {
        /// Связь с висячей ссылкой в области применимости.
        relation_id: RelationId,
        /// Признак домена (`true` — `domain_scope`, `false` — `range_scope`).
        is_domain: bool,
        /// Отсутствующий идентификатор класса.
        missing_class: ClassId,
    },
    /// Область `domain_scope` или `range_scope` связи ссылается на несуществующий `RoleId`.
    UnknownRelationScopeRole {
        /// Связь с висячей ссылкой на роль в области применимости.
        relation_id: RelationId,
        /// Признак домена (`true` — `domain_scope`, `false` — `range_scope`).
        is_domain: bool,
        /// Отсутствующий идентификатор роли.
        missing_role: RoleId,
    },
    /// Область `applicable_to` роли ссылается на несуществующий `ClassId`.
    UnknownRoleScopeClass {
        /// Роль с висячей ссылкой на класс.
        role_id: RoleId,
        /// Отсутствующий идентификатор класса.
        missing_class: ClassId,
    },
    /// Область `applicable_to` роли ссылается на несуществующий `RoleId`.
    UnknownRoleScopeRole {
        /// Роль с висячей ссылкой на другую роль.
        role_id: RoleId,
        /// Отсутствующий идентификатор роли.
        missing_role: RoleId,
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

/// Итоговый отчёт Closed-World `T-Box` валидатора (`Pitfall Gate`).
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
