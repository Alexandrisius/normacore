//! Трейт-контекст `EvalContext` для независимой оценки `Core IR` без привязки к `normacore-engine`.

use normacore_core::{
    ClassId, ComplianceStatus, EntityId, OntologyClosure, OntologyScope, ProjectContextData,
    PropId, RelationId, RoleId, SiteContextData,
};

use crate::eval::value::{EvalBudget, EvalVal, RuntimeValue};
use crate::ir::{AggregationScope, SmartTable, SpatialLocality, SpatialPredicateKind};

/// Интерфейс доступа к данным объекта, онтологии, связям, таблицам и 3D-оракулу.
///
/// Позволяет `normacore-formal` (Волна 5) и юнит-тестам оценивать контрпримеры `Z3`
/// напрямую через `normacore-dsl`, не нарушая DAG крейтов (`normacore-engine` / `normacore-geo`).
pub trait EvalContext {
    /// Возвращает значение свойства `prop` сущности `entity` (либо `Missing`, если не заполнено).
    fn get_prop(&self, entity: EntityId, prop: PropId) -> EvalVal<RuntimeValue>;

    /// Возвращает первичный класс `ClassId` сущности `entity` (для `Expr::SelfClass` и `Ontology`-осей).
    fn entity_class(&self, entity: EntityId) -> EvalVal<ClassId>;

    /// Проверяет, принадлежит ли сущность `entity` классу `class_id` (с учётом наследования).
    fn has_class(&self, entity: EntityId, class_id: ClassId) -> EvalVal<bool>;

    /// Проверяет, назначена ли сущности `entity` нормативная роль `role_id` (с учётом иерархии ролей).
    fn has_role(&self, entity: EntityId, role_id: RoleId) -> EvalVal<bool>;

    /// Проверяет, попадает ли сущность `entity` в область проверяемого элемента `scope`.
    fn matches_subject_scope(&self, entity: EntityId, scope: &OntologyScope) -> EvalVal<bool>;

    /// Проверяет, попадает ли проверяемый объект/здание проекта в область `facility_scope`.
    fn matches_facility_scope(&self, scope: &OntologyScope) -> EvalVal<bool>;

    /// Возвращает список сущностей, связанных с `entity` по направленной связи `relation`.
    fn related_entities(&self, entity: EntityId, relation: RelationId) -> EvalVal<Vec<EntityId>>;

    /// Возвращает выборку сущностей для агрегации `Expr::Aggregate` в пределах `agg_scope`.
    fn aggregate_entities(
        &self,
        entity: EntityId,
        target_scope: &OntologyScope,
        via_relation: Option<RelationId>,
        agg_scope: AggregationScope,
    ) -> EvalVal<Vec<EntityId>>;

    /// Вызывает геометрический 3D-предикат (`SpatialOracle`); при сбое геометрии возвращает `Err`.
    fn eval_spatial(
        &self,
        entity: EntityId,
        predicate: SpatialPredicateKind,
        locality: SpatialLocality,
        target_scope: Option<&OntologyScope>,
        params: &[(String, RuntimeValue)],
    ) -> EvalVal<RuntimeValue>;

    /// Ищет таблицу `SmartTable` по её строковому идентификатору.
    fn get_table(&self, table_id: &str) -> Option<&SmartTable>;

    /// Возвращает опциональное замыкание T-Box `OntologyClosure` для `Ontology`-осей таблиц.
    fn ontology_closure(&self) -> Option<&OntologyClosure>;

    /// Оценивает перекрёстную ссылку `CellValue::CrossRef(clause_id)` с контролем `depth` и `budget`.
    fn eval_cross_ref(
        &self,
        entity: EntityId,
        clause_id: &str,
        depth: usize,
        budget: &mut EvalBudget,
    ) -> EvalVal<ComplianceStatus>;

    /// Возвращает нормативный контекст проекта строительства.
    fn project_context(&self) -> &ProjectContextData;

    /// Возвращает контекст земельного участка и окружающей застройки.
    fn site_context(&self) -> &SiteContextData;
}
