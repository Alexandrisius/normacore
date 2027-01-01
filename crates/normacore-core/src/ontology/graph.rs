//! Детерминированный граф T-Box онтологии (`OntologyGraph`), ошибки `OntologyError`,
//! мягкое удаление без каскада и точка входа для `effective_properties` и `OntologyClosure`.

use rustc_hash::FxHashMap;
use thiserror::Error;

use crate::ids::{ClassId, PropId, RelationId, RoleId};
pub(crate) use crate::ontology::seed::IndexedStore;
use crate::ontology::{
    inheritance::{reaches_upward, rebalance_after_delete},
    roots::{StandardProps, UpperRoleKind, UpperRootKind},
    seed::{new_class_def, new_property_def, new_relation_def, new_role_def, seed_upper_ontology},
    types::{
        Cardinality, ClassDefinition, ClassLifecycle, ClassPropertyBinding, JurisdictionProfile,
        MeasurementMethod, OntologyScope, ParentEdge, PropertyDefinition, PropertyType,
        RelationDefinition, RoleDefinition,
    },
};

use self::OntologyError as E;

pub use super::OntologyClosure;
pub use crate::ontology::types::InheritedProperty;

/// Ошибки операций над графом T-Box онтологии и построения его замыкания.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OntologyError {
    /// Запрошен несуществующий класс онтологии.
    #[error("неизвестный класс онтологии: ClassId({})", .0.0)]
    UnknownClass(ClassId),
    /// Запрошена несуществующая роль онтологии.
    #[error("неизвестная роль онтологии: RoleId({})", .0.0)]
    UnknownRole(RoleId),
    /// Запрошено несуществующее свойство онтологии.
    #[error("неизвестное свойство онтологии: PropId({})", .0.0)]
    UnknownProperty(PropId),
    /// Запрошена несуществующая связь онтологии.
    #[error("неизвестная связь онтологии: RelationId({})", .0.0)]
    UnknownRelation(RelationId),
    /// Класс с таким машиночитаемым кодом уже зарегистрирован.
    #[error("дублирующийся код класса онтологии: `{0}`")]
    DuplicateClassCode(String),
    /// Роль с таким машиночитаемым кодом уже зарегистрирована.
    #[error("дублирующийся код роли онтологии: `{0}`")]
    DuplicateRoleCode(String),
    /// Свойство с таким машиночитаемым кодом уже зарегистрировано.
    #[error("дублирующийся код свойства онтологии: `{0}`")]
    DuplicatePropertyCode(String),
    /// Связь с таким машиночитаемым кодом уже зарегистрирована.
    #[error("дублирующийся код связи онтологии: `{0}`")]
    DuplicateRelationCode(String),
    /// Попытка удалить или перестроить иерархию замороженного корня Upper Ontology.
    #[error("запрещена мутация замороженного корня Upper Ontology: ClassId({})", .0.0)]
    FrozenRootMutation(ClassId),
    /// Попытка назначить классу более одного основного (`is_primary`) родителя.
    #[error("класс ClassId({}) уже имеет основного (is_primary) родителя", .0.0)]
    MultiplePrimaryParents(ClassId),
    /// Обнаружен цикл в иерархии наследования или эквивалентности классов.
    #[error("обнаружен цикл наследования с участием ClassId({})", .0.0)]
    CycleDetected(ClassId),
    /// Обнаружен цикл в иерархии наследования ролей.
    #[error("обнаружен цикл наследования ролей с участием {0:?}")]
    RoleCycleDetected(RoleId),
    /// Исчерпано плотное 32-битное пространство идентификаторов сущностей T-Box.
    #[error("исчерпано плотное пространство u32-идентификаторов T-Box")]
    IdSpaceExhausted,
    /// Попытка сослаться на мягко удалённый родительский класс.
    #[error("нельзя ссылаться на удалённый родительский класс {0:?}")]
    DeletedParent(ClassId),
    /// Неразрешимый ромбовидный конфликт унаследованного свойства без переопределения.
    #[error("конфликт PropId({}) на ClassId({})", .prop_id.0, .class_id.0)]
    DiamondPropertyConflict {
        /// Класс, на котором возник конфликт наследования.
        class_id: ClassId,
        /// Конфликтующее свойство.
        prop_id: PropId,
        /// Первый не-доминируемый класс-источник привязки.
        left_source: ClassId,
        /// Второй не-доминируемый класс-источник привязки.
        right_source: ClassId,
    },
}

/// Детерминированный граф T-Box онтологии `NormaCore`: хранилища классов, ролей,
/// свойств и связей, а также карты замороженных корней Upper Ontology и `StandardProps`.
#[derive(Debug, Clone, Default)]
pub struct OntologyGraph {
    classes: IndexedStore<ClassId, ClassDefinition>,
    pub(crate) roles: IndexedStore<RoleId, RoleDefinition>,
    properties: IndexedStore<PropId, PropertyDefinition>,
    relations: IndexedStore<RelationId, RelationDefinition>,
    pub(crate) root_classes: FxHashMap<UpperRootKind, ClassId>,
    pub(crate) root_roles: FxHashMap<UpperRoleKind, RoleId>,
    pub(crate) standard_props: Option<StandardProps>,
}

impl OntologyGraph {
    /// Создаёт пустой граф онтологии (для синтетического импорта и модульных тестов).
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Создаёт граф, заселённый замороженной Upper Ontology, базовыми ролями и `StandardProps`.
    #[must_use]
    pub fn with_upper_ontology() -> Self {
        let mut graph = Self::empty();
        seed_upper_ontology(&mut graph);
        graph
    }

    /// Возвращает срез всех классов онтологии в детерминированном порядке хранения.
    #[must_use]
    pub fn classes(&self) -> &[ClassDefinition] {
        &self.classes.items
    }

    /// Возвращает срез всех нормативных ролей онтологии.
    #[must_use]
    pub fn roles(&self) -> &[RoleDefinition] {
        &self.roles.items
    }

    /// Возвращает срез всех определений свойств онтологии.
    #[must_use]
    pub fn properties(&self) -> &[PropertyDefinition] {
        &self.properties.items
    }

    /// Возвращает срез всех определений связей онтологии.
    #[must_use]
    pub fn relations(&self) -> &[RelationDefinition] {
        &self.relations.items
    }

    /// Возвращает класс по его `ClassId`.
    #[must_use]
    pub fn class(&self, id: ClassId) -> Option<&ClassDefinition> {
        self.classes.get(id)
    }

    /// Возвращает изменяемую ссылку на класс по его `ClassId` (только внутри крейта).
    #[must_use]
    pub(crate) fn class_mut(&mut self, id: ClassId) -> Option<&mut ClassDefinition> {
        self.classes.get_mut(id)
    }

    /// Привязывает или обновляет собственное свойство `binding` у класса `class_id`.
    pub fn bind_class_property(
        &mut self,
        class_id: ClassId,
        binding: ClassPropertyBinding,
    ) -> Result<(), OntologyError> {
        let has_prop = self.property(binding.prop_id).is_some();
        let cls = self.class_mut(class_id).ok_or(E::UnknownClass(class_id))?;
        if !has_prop {
            return Err(E::UnknownProperty(binding.prop_id));
        }
        let existing = cls
            .own_properties
            .iter_mut()
            .find(|b| b.prop_id == binding.prop_id);
        if let Some(ex) = existing {
            *ex = binding;
        } else {
            cls.own_properties.push(binding);
        }
        Ok(())
    }

    /// Устанавливает флаг наличия привязанных нормативных правил у класса `class_id`.
    pub fn set_class_has_attached_rules(
        &mut self,
        class_id: ClassId,
        attached: bool,
    ) -> Result<(), OntologyError> {
        self.class_mut(class_id)
            .ok_or(E::UnknownClass(class_id))?
            .has_attached_rules = attached;
        Ok(())
    }

    /// Возвращает класс по его уникальному коду.
    #[must_use]
    pub fn class_by_code(&self, code: &str) -> Option<&ClassDefinition> {
        self.classes.get_by_code(code)
    }

    /// Возвращает роль по её `RoleId`.
    #[must_use]
    pub fn role(&self, id: RoleId) -> Option<&RoleDefinition> {
        self.roles.get(id)
    }

    /// Возвращает роль по её уникальному коду.
    #[must_use]
    pub fn role_by_code(&self, code: &str) -> Option<&RoleDefinition> {
        self.roles.get_by_code(code)
    }

    /// Возвращает определение свойства по его `PropId`.
    #[must_use]
    pub fn property(&self, id: PropId) -> Option<&PropertyDefinition> {
        self.properties.get(id)
    }

    /// Возвращает определение свойства по его уникальному коду.
    #[must_use]
    pub fn property_by_code(&self, code: &str) -> Option<&PropertyDefinition> {
        self.properties.get_by_code(code)
    }

    /// Возвращает определение связи по её `RelationId`.
    #[must_use]
    pub fn relation(&self, id: RelationId) -> Option<&RelationDefinition> {
        self.relations.get(id)
    }

    /// Возвращает `ClassId` замороженного корня Upper Ontology, если граф им заселён.
    #[must_use]
    pub fn root_class_id(&self, root: UpperRootKind) -> Option<ClassId> {
        self.root_classes.get(&root).copied()
    }

    /// Возвращает `RoleId` замороженной базовой роли Upper Ontology, если граф ею заселён.
    #[must_use]
    pub fn root_role_id(&self, role: UpperRoleKind) -> Option<RoleId> {
        self.root_roles.get(&role).copied()
    }

    /// Возвращает идентификаторы стандартных базовых свойств (`StandardProps`).
    #[must_use]
    pub const fn standard_props(&self) -> Option<StandardProps> {
        self.standard_props
    }

    /// Добавляет расширяемый класс с проверкой уникальности кода и существования родителя.
    pub fn add_class(
        &mut self,
        code: impl Into<String>,
        label_ru: impl Into<String>,
        root: UpperRootKind,
        primary_parent: Option<ClassId>,
        is_abstract: bool,
    ) -> Result<ClassId, OntologyError> {
        let mut parents = Vec::new();
        if let Some(parent) = primary_parent {
            let p_cls = self.class(parent).ok_or(E::UnknownClass(parent))?;
            if p_cls.is_deleted() {
                return Err(E::DeletedParent(parent));
            }
            parents.push(ParentEdge {
                parent,
                is_primary: true,
            });
        }
        self.classes.insert_new(
            code.into(),
            E::DuplicateClassCode,
            ClassId,
            |c| &c.code,
            |id, code| new_class_def(id, code, label_ru.into(), root, parents, is_abstract),
        )
    }

    /// Вставляет готовое определение класса без валидации (для импорта и тестов Pitfall Gate).
    pub fn add_class_unchecked(&mut self, def: ClassDefinition) {
        self.classes.upsert(def.id, def.id.0, def, |c| &c.code);
    }

    /// Добавляет ребро `child -> parent`, проверяя циклы, статус родителя, `FrozenRoot` и `is_primary`.
    pub fn add_parent_edge(
        &mut self,
        child: ClassId,
        parent: ClassId,
        is_primary: bool,
    ) -> Result<(), OntologyError> {
        if child == parent {
            return Err(E::CycleDetected(child));
        }
        let p_cls = self.class(parent).ok_or(E::UnknownClass(parent))?;
        if p_cls.is_deleted() {
            return Err(E::DeletedParent(parent));
        }
        let child_cls = self.class(child).ok_or(E::UnknownClass(child))?;
        if child_cls.is_frozen() {
            return Err(E::FrozenRootMutation(child));
        }
        if is_primary
            && child_cls
                .parents
                .iter()
                .any(|e| e.is_primary && e.parent != parent)
        {
            return Err(E::MultiplePrimaryParents(child));
        }
        if reaches_upward(self, parent, child) {
            return Err(E::CycleDetected(child));
        }
        let cls = self.class_mut(child).ok_or(E::UnknownClass(child))?;
        if let Some(edge) = cls.parents.iter_mut().find(|e| e.parent == parent) {
            edge.is_primary |= is_primary;
        } else {
            cls.parents.push(ParentEdge { parent, is_primary });
        }
        if cls.lifecycle == ClassLifecycle::Orphan {
            cls.lifecycle = ClassLifecycle::Active;
        }
        Ok(())
    }

    /// Добавляет ребро наследования без проверок (для импорта и негативных тестов валидатора).
    pub fn add_parent_edge_unchecked(
        &mut self,
        child: ClassId,
        edge: ParentEdge,
    ) -> Result<(), OntologyError> {
        self.class_mut(child)
            .ok_or(E::UnknownClass(child))?
            .parents
            .push(edge);
        Ok(())
    }

    /// Симметрично объявляет классы `a` и `b` попарно непересекающимися (`DisjointWith`).
    pub fn add_disjoint_classes(&mut self, a: ClassId, b: ClassId) -> Result<(), OntologyError> {
        self.link_pair(a, b, false)
    }

    /// Симметрично объявляет классы `a` и `b` эквивалентными (`EquivalentClasses`).
    pub fn add_equivalent_classes(&mut self, a: ClassId, b: ClassId) -> Result<(), OntologyError> {
        self.link_pair(a, b, true)
    }

    /// Вспомогательная симметричная связка двух классов в `disjoint_with` или `equivalent_to`.
    fn link_pair(&mut self, a: ClassId, b: ClassId, equiv: bool) -> Result<(), OntologyError> {
        self.class(a).ok_or(E::UnknownClass(a))?;
        self.class(b).ok_or(E::UnknownClass(b))?;
        if equiv && a == b {
            return Ok(());
        }
        for (src, dst) in [(a, b), (b, a)] {
            if let Some(cls) = self.class_mut(src) {
                let list = if equiv {
                    &mut cls.equivalent_to
                } else {
                    &mut cls.disjoint_with
                };
                if !list.contains(&dst) {
                    list.push(dst);
                }
            }
        }
        Ok(())
    }

    /// Добавляет расширяемую нормативную роль с проверкой уникальности кода и родителей.
    pub fn add_role(
        &mut self,
        code: impl Into<String>,
        label_ru: impl Into<String>,
        parents: Vec<RoleId>,
        applicable_to: OntologyScope,
    ) -> Result<RoleId, OntologyError> {
        for &pid in &parents {
            self.role(pid).ok_or(E::UnknownRole(pid))?;
        }
        self.roles.insert_new(
            code.into(),
            E::DuplicateRoleCode,
            RoleId,
            |r| &r.code,
            |id, code| new_role_def(id, code, label_ru.into(), parents, applicable_to),
        )
    }

    /// Вставляет готовое определение роли без валидации (для импорта и тестов).
    pub fn add_role_unchecked(&mut self, def: RoleDefinition) {
        self.roles.upsert(def.id, def.id.0, def, |r| &r.code);
    }

    /// Регистрирует новое определение свойства в T-Box.
    pub fn add_property(
        &mut self,
        code: impl Into<String>,
        label_ru: impl Into<String>,
        value_type: PropertyType,
        measurement_method: Option<MeasurementMethod>,
        jurisdiction_profile: JurisdictionProfile,
        owner_class: Option<ClassId>,
    ) -> Result<PropId, OntologyError> {
        if let Some(owner) = owner_class {
            self.class(owner).ok_or(E::UnknownClass(owner))?;
        }
        self.properties.insert_new(
            code.into(),
            E::DuplicatePropertyCode,
            PropId,
            |p| &p.code,
            |id, code| {
                new_property_def(
                    id,
                    code,
                    label_ru.into(),
                    value_type,
                    measurement_method,
                    jurisdiction_profile,
                    owner_class,
                )
            },
        )
    }

    /// Вставляет готовое определение свойства без валидации (для импорта и тестов).
    pub fn add_property_unchecked(&mut self, def: PropertyDefinition) {
        self.properties.upsert(def.id, def.id.0, def, |p| &p.code);
    }

    /// Регистрирует новое определение типизированной связи в T-Box.
    pub fn add_relation(
        &mut self,
        code: impl Into<String>,
        label_ru: impl Into<String>,
        domain_scope: OntologyScope,
        range_scope: OntologyScope,
        cardinality: Cardinality,
        inverse: Option<RelationId>,
    ) -> Result<RelationId, OntologyError> {
        if let Some(inv) = inverse {
            self.relation(inv).ok_or(E::UnknownRelation(inv))?;
        }
        self.relations.insert_new(
            code.into(),
            E::DuplicateRelationCode,
            RelationId,
            |r| &r.code,
            |id, code| {
                new_relation_def(
                    id,
                    code,
                    label_ru.into(),
                    domain_scope,
                    range_scope,
                    cardinality,
                    inverse,
                )
            },
        )
    }

    /// Вставляет готовое определение связи без валидации (для импорта и тестов).
    pub fn add_relation_unchecked(&mut self, def: RelationDefinition) {
        self.relations.upsert(def.id, def.id.0, def, |r| &r.code);
    }

    /// Мягко удаляет расширяемый класс без каскада (идемпотентно; `FrozenRoot` запрещён;
    /// осиротевшие переходят в `Orphan`, `is_primary` переназначается минимальному активному).
    pub fn soft_delete_class(&mut self, id: ClassId) -> Result<Vec<ClassId>, OntologyError> {
        let cls = self.class_mut(id).ok_or(E::UnknownClass(id))?;
        if cls.is_frozen() {
            return Err(E::FrozenRootMutation(id));
        }
        if cls.is_deleted() {
            return Ok(Vec::new());
        }
        cls.lifecycle = ClassLifecycle::Deleted;
        Ok(rebalance_after_delete(&mut self.classes, id))
    }

    /// Вычисляет эффективные свойства класса с проверкой циклов, учётом `equivalent_to`
    /// и монотонным объединением `required` (`any` по LSP) при согласованном diamond.
    pub fn effective_properties(
        &self,
        class_id: ClassId,
    ) -> Result<Vec<InheritedProperty>, OntologyError> {
        super::compute_effective_properties(self, class_id)
    }

    /// Строит предвычисленное замыкание `OntologyClosure` для текущего графа.
    pub fn build_closure(&self) -> Result<OntologyClosure, OntologyError> {
        OntologyClosure::build_from_graph(self)
    }
}
