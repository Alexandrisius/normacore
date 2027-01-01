//! In-memory реализация `MapEvalContext` для тестов, валидации контрпримеров `Z3`
//! (`normacore-formal`) и послойного расчёта `DerivedProperties`.

use std::collections::{BTreeMap, HashMap, HashSet};

use normacore_core::{
    ClassId, ComplianceStatus as Cs, EntityId, OntologyClosure, OntologyScope, ProjectContextData,
    PropId, RelationId, RoleId, SiteContextData,
};

use crate::eval::context::EvalContext;
use crate::eval::evaluator::evaluate_expr;
use crate::eval::rule_eval::evaluate_rule_with_budget;
use crate::eval::value::{EvalBudget, EvalError as Ee, EvalVal as Ev, RuntimeValue as Rv};
use crate::ir::limits::sanitize_error_snippet;
use crate::ir::{
    AggregationScope as Ag, DerivedPropertyDef, MAX_CROSS_REF_DEPTH, MAX_DERIVED_LAYERS,
    MAX_IDENTIFIER_LEN, RuleIr, RulePackageIr, SmartTable, SpatialLocality, SpatialPredicateKind,
};

/// Запись об одной сущности `A-Box` в памяти для `MapEvalContext`.
#[derive(Debug, Clone)]
pub struct EntityRecord {
    /// Первичный класс сущности в `T-Box` онтологии.
    pub class_id: ClassId,
    /// Назначенные нормативные роли сущности.
    pub roles: HashSet<RoleId>,
    /// Значения свойств сущности (включая `Missing` и `Err`).
    pub props: HashMap<PropId, Ev<Rv>>,
    /// Исходящие направленные связи к другим сущностям.
    pub relations: HashMap<RelationId, Vec<EntityId>>,
    /// Контейнер этажа (`AggregationScope::PerStorey`).
    pub storey: Option<EntityId>,
    /// Контейнер помещения (`AggregationScope::PerSpace`).
    pub space: Option<EntityId>,
    /// Контейнер пожарного отсека (`AggregationScope::PerFireCompartment`).
    pub fire_compartment: Option<EntityId>,
    /// Контейнер секции/зоны здания (`AggregationScope::PerSection`).
    pub section: Option<EntityId>,
}

impl EntityRecord {
    /// Создаёт пустую запись сущности с первичным классом `ClassId`.
    #[must_use]
    pub fn new(class_id: ClassId) -> Self {
        Self {
            class_id,
            roles: HashSet::new(),
            props: HashMap::new(),
            relations: HashMap::new(),
            storey: None,
            space: None,
            fire_compartment: None,
            section: None,
        }
    }
    /// Добавляет нормативную роль сущности в builder-стиле.
    #[must_use]
    pub fn with_role(mut self, role_id: RoleId) -> Self {
        self.roles.insert(role_id);
        self
    }
    /// Записывает точное значение свойства `EvalVal::Ok(value)` в builder-стиле.
    #[must_use]
    pub fn with_prop(mut self, prop_id: PropId, value: Rv) -> Self {
        self.props.insert(prop_id, Ev::Ok(value));
        self
    }
    /// Записывает произвольный 3-значный результат свойства `EvalVal<RuntimeValue>`.
    #[must_use]
    pub fn with_prop_val(mut self, prop_id: PropId, value: Ev<Rv>) -> Self {
        self.props.insert(prop_id, value);
        self
    }
    /// Задаёт список целевых сущностей по направленной связи `RelationId`.
    #[must_use]
    pub fn with_relation(mut self, relation_id: RelationId, targets: Vec<EntityId>) -> Self {
        self.relations.insert(relation_id, targets);
        self
    }
}

/// In-memory контекст оценки `Core IR` для тестов, `Z3`-контрпримеров и `DerivedProperties`.
#[derive(Debug, Clone)]
pub struct MapEvalContext {
    /// Сущности `A-Box` по плотному идентификатору `EntityId`.
    pub entities: HashMap<EntityId, EntityRecord>,
    /// Корневая сущность здания/объекта для проверки `facility_scope`.
    pub facility_entity: Option<EntityId>,
    /// Опциональное замыкание `T-Box` (`OntologyClosure`) для наследования классов и ролей.
    pub closure: Option<OntologyClosure>,
    /// Таблицы `SmartTables` по строковому идентификатору.
    pub tables: HashMap<String, SmartTable>,
    /// Нормативный контекст проекта строительства (`ProjectContextData`).
    pub project_context: ProjectContextData,
    /// Контекст земельного участка и окружающей застройки (`SiteContextData`).
    pub site_context: SiteContextData,
    /// Правила по `clause_id` для разрешения перекрёстных ссылок `CrossRef`.
    pub cross_ref_rules: HashMap<String, Vec<RuleIr>>,
    /// Предзаданные результаты 3D-предикатов `SpatialCall` (оракул для тестов и `Z3`).
    pub spatial_results: HashMap<(EntityId, SpatialPredicateKind), Ev<Rv>>,
}

impl MapEvalContext {
    /// Создаёт пустой in-memory контекст с заданными контекстами проекта и площадки.
    #[must_use]
    pub fn new(project_context: ProjectContextData, site_context: SiteContextData) -> Self {
        Self {
            entities: HashMap::new(),
            facility_entity: None,
            closure: None,
            tables: HashMap::new(),
            project_context,
            site_context,
            cross_ref_rules: HashMap::new(),
            spatial_results: HashMap::new(),
        }
    }
    /// Назначает предвычисленное замыкание `OntologyClosure`.
    #[must_use]
    pub fn with_closure(mut self, closure: OntologyClosure) -> Self {
        self.closure = Some(closure);
        self
    }
    /// Назначает корневую сущность здания/объекта для проверки `facility_scope`.
    #[must_use]
    pub const fn with_facility_entity(mut self, entity: EntityId) -> Self {
        self.facility_entity = Some(entity);
        self
    }
    /// Добавляет или обновляет сущность `EntityRecord` в контексте.
    pub fn insert_entity(&mut self, id: EntityId, record: EntityRecord) {
        self.entities.insert(id, record);
    }
    /// Регистрирует таблицу `SmartTable` по её идентификатору `table.id`.
    pub fn insert_table(&mut self, table: SmartTable) {
        self.tables.insert(table.id.clone(), table);
    }
    /// Регистрирует правило в реестре `CrossRef` по `rule.clause_id` (обновляя по `rule.id`).
    pub fn insert_cross_ref_rule(&mut self, rule: RuleIr) {
        let list = self
            .cross_ref_rules
            .entry(rule.clause_id.clone())
            .or_default();
        if let Some(slot) = list.iter_mut().find(|r| r.id == rule.id) {
            *slot = rule;
        } else {
            list.push(rule);
        }
    }
    /// Регистрирует все таблицы `SmartTables` и правила `CrossRef` из пакета `RulePackageIr`.
    pub fn register_package(&mut self, pkg: &RulePackageIr) {
        pkg.tables.iter().for_each(|t| self.insert_table(t.clone()));
        pkg.rules
            .iter()
            .for_each(|r| self.insert_cross_ref_rule(r.clone()));
    }
    /// Подставляет ответ 3D-геометрического оракула для пары `(entity, predicate)`.
    pub fn set_spatial_result(&mut self, id: EntityId, pred: SpatialPredicateKind, val: Ev<Rv>) {
        self.spatial_results.insert((id, pred), val);
    }
    /// Послойно вычисляет производные свойства `DerivedProperties` (`1..=MAX_DERIVED_LAYERS`).
    ///
    /// Результаты каждого слоя собираются в буфер и записываются батчем (включая `Missing`/`Err`)
    /// с чистым `EvalBudget` на каждое свойство/сущность, чтобы локальный сбой не ронял пакет.
    pub fn evaluate_derived_layers(&mut self, derived: &[DerivedPropertyDef]) {
        let mut layers: BTreeMap<u16, Vec<&DerivedPropertyDef>> = BTreeMap::new();
        for def in derived {
            if (1..=MAX_DERIVED_LAYERS).contains(&def.layer) {
                layers.entry(def.layer).or_default().push(def);
            }
        }
        let mut ids: Vec<EntityId> = self.entities.keys().copied().collect();
        ids.sort_unstable();
        for defs in layers.into_values() {
            let mut batch = Vec::new();
            for def in defs {
                for &eid in &ids {
                    if self.matches_subject_scope(eid, &def.owner_scope) == Ev::Ok(true) {
                        batch.push((eid, def.prop_id, evaluate_expr(&def.expr, eid, self)));
                    }
                }
            }
            for (eid, pid, val) in batch {
                if let Some(rec) = self.entities.get_mut(&eid) {
                    rec.props.insert(pid, val);
                }
            }
        }
    }
    /// Проверяет наличие нормативной роли у сущности (с учётом иерархии `OntologyClosure`).
    fn record_has_role(&self, rec: &EntityRecord, rid: RoleId) -> bool {
        let Some(cl) = self.closure.as_ref() else {
            return rec.roles.contains(&rid);
        };
        rec.roles
            .iter()
            .any(|&r| r == rid || cl.role_ancestors_of(r).is_some_and(|a| a.contains(rid.0)))
    }
    /// Извлекает контейнерное поле записи сущности для области `AggregationScope`.
    const fn container_field(rec: &EntityRecord, scope: Ag) -> Option<EntityId> {
        match scope {
            Ag::PerFederation => None,
            Ag::PerSpace => rec.space,
            Ag::PerStorey => rec.storey,
            Ag::PerFireCompartment => rec.fire_compartment,
            Ag::PerSection => rec.section,
        }
    }
    /// Проверяет, выступает ли сущность `id` контейнером области `sc` для других сущностей.
    fn is_container_entity(&self, id: EntityId, sc: Ag) -> bool {
        self.entities
            .values()
            .any(|o| Self::container_field(o, sc) == Some(id))
    }
    /// Определяет контейнер агрегации сущности (учитывая случай, когда сущность сама — контейнер).
    fn effective_container(&self, id: EntityId, rec: &EntityRecord, sc: Ag) -> Option<EntityId> {
        Self::container_field(rec, sc).or_else(|| self.is_container_entity(id, sc).then_some(id))
    }
    /// Проверяет принадлежность подходящей сущности `cid` контейнеру `c` со строгой монотонностью `K_3`.
    fn entity_in_container(
        &self,
        cid: EntityId,
        rec: &EntityRecord,
        sc: Ag,
        c: EntityId,
    ) -> Ev<bool> {
        match Self::container_field(rec, sc) {
            Some(tc) => Ev::Ok(tc == c),
            None if cid == c => Ev::Ok(true),
            None if self.is_container_entity(cid, sc) => Ev::Ok(false),
            None => Ev::Missing,
        }
    }
}

/// Возвращает строгий приоритет статуса для свёртки нескольких правил одного `clause_id`.
const fn status_priority(status: Cs) -> u8 {
    match status {
        Cs::NotApplicable => 0,
        Cs::Compliant => 1,
        Cs::HumanRequired => 2,
        Cs::InsufficientInformation => 3,
        Cs::NonCompliant => 4,
        Cs::Indeterminate => 5,
    }
}

impl EvalContext for MapEvalContext {
    fn get_prop(&self, id: EntityId, prop: PropId) -> Ev<Rv> {
        self.entities
            .get(&id)
            .and_then(|r| r.props.get(&prop))
            .cloned()
            .unwrap_or(Ev::Missing)
    }
    fn entity_class(&self, id: EntityId) -> Ev<ClassId> {
        self.entities
            .get(&id)
            .map_or(Ev::Missing, |r| Ev::Ok(r.class_id))
    }
    fn has_class(&self, id: EntityId, cid: ClassId) -> Ev<bool> {
        self.entities.get(&id).map_or(Ev::Missing, |r| {
            let ok = self
                .closure
                .as_ref()
                .map_or(r.class_id == cid, |c| c.is_subclass_of(r.class_id, cid));
            Ev::Ok(ok)
        })
    }
    fn has_role(&self, id: EntityId, rid: RoleId) -> Ev<bool> {
        self.entities
            .get(&id)
            .map_or(Ev::Missing, |r| Ev::Ok(self.record_has_role(r, rid)))
    }
    fn matches_subject_scope(&self, id: EntityId, sc: &OntologyScope) -> Ev<bool> {
        let Some(r) = self.entities.get(&id) else {
            return Ev::Missing;
        };
        let ok = self.closure.as_ref().map_or_else(
            || {
                sc.include_classes.contains(&r.class_id)
                    && !sc.exclude_classes.contains(&r.class_id)
            },
            |c| c.scope_matches_class(sc, r.class_id),
        );
        let has = |&rid| self.record_has_role(r, rid);
        Ev::Ok(ok && sc.required_roles.iter().all(has) && !sc.excluded_roles.iter().any(has))
    }
    fn matches_facility_scope(&self, sc: &OntologyScope) -> Ev<bool> {
        self.facility_entity
            .map_or(Ev::Missing, |fac| self.matches_subject_scope(fac, sc))
    }
    fn related_entities(&self, id: EntityId, rel: RelationId) -> Ev<Vec<EntityId>> {
        self.entities.get(&id).map_or(Ev::Missing, |r| {
            Ev::Ok(r.relations.get(&rel).cloned().unwrap_or_default())
        })
    }
    fn aggregate_entities(
        &self,
        id: EntityId,
        target: &OntologyScope,
        via: Option<RelationId>,
        sc: Ag,
    ) -> Ev<Vec<EntityId>> {
        let Some(rec) = self.entities.get(&id) else {
            return Ev::Missing;
        };
        let mut req_container: Option<EntityId> = None;
        let mut cands: Vec<EntityId> = if let Some(rel) = via {
            let linked = rec.relations.get(&rel).cloned().unwrap_or_default();
            if linked.is_empty() {
                return Ev::Ok(Vec::new());
            }
            linked
        } else {
            if sc != Ag::PerFederation {
                let Some(c) = self.effective_container(id, rec, sc) else {
                    return Ev::Missing;
                };
                req_container = Some(c);
            }
            self.entities.keys().copied().collect()
        };
        cands.sort_unstable();
        cands.dedup();
        let mut matched = Vec::with_capacity(cands.len());
        for cid in cands {
            match self.matches_subject_scope(cid, target) {
                Ev::Ok(true) => {
                    if sc == Ag::PerFederation {
                        matched.push(cid);
                        continue;
                    }
                    let c = if let Some(c) = req_container {
                        c
                    } else {
                        let Some(c) = self.effective_container(id, rec, sc) else {
                            return Ev::Missing;
                        };
                        req_container = Some(c);
                        c
                    };
                    let Some(target_rec) = self.entities.get(&cid) else {
                        return Ev::Missing;
                    };
                    match self.entity_in_container(cid, target_rec, sc, c) {
                        Ev::Ok(true) => matched.push(cid),
                        Ev::Ok(false) => {}
                        Ev::Missing => return Ev::Missing,
                        Ev::Err(e) => return Ev::Err(e),
                    }
                }
                Ev::Ok(false) => {}
                Ev::Missing => return Ev::Missing,
                Ev::Err(e) => return Ev::Err(e),
            }
        }
        Ev::Ok(matched)
    }
    fn eval_spatial(
        &self,
        id: EntityId,
        pred: SpatialPredicateKind,
        _loc: SpatialLocality,
        _target: Option<&OntologyScope>,
        _params: &[(String, Rv)],
    ) -> Ev<Rv> {
        self.spatial_results
            .get(&(id, pred))
            .cloned()
            .unwrap_or_else(|| {
                Ev::Err(Ee::External(format!(
                    "нет результата 3D-предиката {pred:?}"
                )))
            })
    }
    fn get_table(&self, table_id: &str) -> Option<&SmartTable> {
        self.tables.get(table_id)
    }
    fn ontology_closure(&self) -> Option<&OntologyClosure> {
        self.closure.as_ref()
    }
    fn eval_cross_ref(&self, id: EntityId, cid: &str, depth: usize, b: &mut EvalBudget) -> Ev<Cs> {
        if let Err(e) = b.consume() {
            return Ev::Err(e);
        }
        if depth > MAX_CROSS_REF_DEPTH {
            return Ev::Err(Ee::MaxDepthExceeded {
                max: MAX_CROSS_REF_DEPTH,
            });
        }
        let Some(rules) = self.cross_ref_rules.get(cid).filter(|v| !v.is_empty()) else {
            let safe = sanitize_error_snippet(cid, MAX_IDENTIFIER_LEN);
            return Ev::Err(Ee::External(format!(
                "не найдено правило для перекрёстной ссылки `{safe}`"
            )));
        };
        let mut merged = Cs::NotApplicable;
        for rule in rules {
            let st = evaluate_rule_with_budget(rule, id, self, depth, b).status;
            if status_priority(st) > status_priority(merged) {
                merged = st;
            }
            if merged == Cs::Indeterminate {
                break;
            }
        }
        Ev::Ok(merged)
    }
    fn project_context(&self) -> &ProjectContextData {
        &self.project_context
    }
    fn site_context(&self) -> &SiteContextData {
        &self.site_context
    }
}
