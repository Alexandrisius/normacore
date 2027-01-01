//! Заселение `OntologyGraph` замороженной Upper Ontology, встроенные таблицы `DisjointWith`
//! и плотное индексированное хранилище `IndexedStore` для сущностей T-Box (инвариант I7).

use std::collections::HashMap;
use std::hash::Hash;

use rustc_hash::FxHashMap;

use crate::context::Jurisdiction;
use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::ontology::graph::{OntologyError, OntologyGraph};
use crate::ontology::roots::{StandardProps, UpperRoleKind, UpperRootKind};
use crate::ontology::types::{
    Cardinality, ClassDefinition, ClassLifecycle, ClassMutability, ClassPropertyBinding,
    JurisdictionProfile, MeasurementMethod, OntologyScope, ParentEdge, PropertyDefinition,
    PropertyType, RelationDefinition, RoleDefinition,
};
use crate::units::{PhysicalQuantity, UnitOfMeasure};

/// Плотный вектор записей с $O(1)$-индексами по идентификатору и уникальному коду.
#[derive(Debug, Clone)]
pub(crate) struct IndexedStore<Id: Copy + Eq + Hash, T> {
    /// Плотный список записей в детерминированном порядке добавления.
    pub(crate) items: Vec<T>,
    /// Индекс позиции записи по её плотному числовому идентификатору.
    by_id: FxHashMap<Id, usize>,
    /// Индекс уникальности и поиска идентификатора по строковому коду (`SipHash` от `HashDoS`).
    by_code: HashMap<String, Id>,
    /// Следующий свободный сырой числовой идентификатор (`u64` исключает переполнение `u32`).
    next_id: u64,
}

impl<Id: Copy + Eq + Hash, T> Default for IndexedStore<Id, T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            by_id: FxHashMap::default(),
            by_code: HashMap::new(),
            next_id: 0,
        }
    }
}

impl<Id: Copy + Eq + Hash, T> IndexedStore<Id, T> {
    /// Возвращает неизменяемую ссылку на запись по её идентификатору.
    pub(crate) fn get(&self, id: Id) -> Option<&T> {
        self.by_id.get(&id).and_then(|&idx| self.items.get(idx))
    }

    /// Возвращает изменяемую ссылку на запись по её идентификатору.
    pub(crate) fn get_mut(&mut self, id: Id) -> Option<&mut T> {
        self.items.get_mut(*self.by_id.get(&id)?)
    }

    /// Возвращает неизменяемую ссылку на запись по её уникальному коду.
    pub(crate) fn get_by_code(&self, code: &str) -> Option<&T> {
        self.by_code.get(code).and_then(|&id| self.get(id))
    }

    /// Проверяет уникальность кода, выделяет новый `Id` и сохраняет запись через `build`.
    pub(crate) fn insert_new(
        &mut self,
        code: String,
        dup_err: fn(String) -> OntologyError,
        make_id: fn(u32) -> Id,
        code_of: fn(&T) -> &str,
        build: impl FnOnce(Id, String) -> T,
    ) -> Result<Id, OntologyError> {
        if self.by_code.contains_key(&code) {
            return Err(dup_err(code));
        }
        let raw = u32::try_from(self.next_id).map_err(|_| OntologyError::IdSpaceExhausted)?;
        let id = make_id(raw);
        if self.by_id.contains_key(&id) {
            return Err(OntologyError::IdSpaceExhausted);
        }
        self.next_id += 1;
        self.upsert(id, raw, build(id, code), code_of);
        Ok(id)
    }

    /// Вставляет или заменяет запись по явно заданному `id`, обновляя оба индекса и `next_id`.
    pub(crate) fn upsert(&mut self, id: Id, raw_id: u32, item: T, code_of: fn(&T) -> &str) {
        let code = code_of(&item).to_owned();
        self.next_id = self.next_id.max(u64::from(raw_id) + 1);
        if let Some(&idx) = self.by_id.get(&id) {
            let prev = code_of(&self.items[idx]);
            if prev != code && self.by_code.get(prev) == Some(&id) {
                self.by_code.remove(prev);
            }
            self.items[idx] = item;
        } else {
            let idx = self.items.len();
            self.by_id.insert(id, idx);
            self.items.push(item);
        }
        self.by_code.insert(code, id);
    }
}

/// Создаёт расширяемое определение класса `ClassDefinition` для `OntologyGraph::add_class`.
pub(super) fn new_class_def(
    id: ClassId,
    code: String,
    label_ru: String,
    root: UpperRootKind,
    parents: Vec<ParentEdge>,
    is_abstract: bool,
) -> ClassDefinition {
    ClassDefinition {
        id,
        code,
        label_ru,
        root,
        parents,
        own_properties: Vec::new(),
        disjoint_with: Vec::new(),
        equivalent_to: Vec::new(),
        external_uris: Vec::new(),
        mutability: ClassMutability::Extensible,
        lifecycle: ClassLifecycle::Active,
        is_abstract,
        has_attached_rules: false,
    }
}

/// Создаёт расширяемое определение роли `RoleDefinition` для `OntologyGraph::add_role`.
pub(super) fn new_role_def(
    id: RoleId,
    code: String,
    label_ru: String,
    parents: Vec<RoleId>,
    applicable_to: OntologyScope,
) -> RoleDefinition {
    RoleDefinition {
        id,
        code,
        label_ru,
        parents,
        applicable_to,
        disjoint_with: Vec::new(),
        external_uris: Vec::new(),
        mutability: ClassMutability::Extensible,
        lifecycle: ClassLifecycle::Active,
    }
}

/// Создаёт определение свойства `PropertyDefinition` для `OntologyGraph::add_property`.
pub(super) fn new_property_def(
    id: PropId,
    code: String,
    label_ru: String,
    value_type: PropertyType,
    measurement_method: Option<MeasurementMethod>,
    jurisdiction_profile: JurisdictionProfile,
    owner_class: Option<ClassId>,
) -> PropertyDefinition {
    PropertyDefinition {
        id,
        code,
        label_ru,
        value_type,
        measurement_method,
        jurisdiction_profile,
        owner_class,
        is_derived: false,
        external_uris: Vec::new(),
        deprecated: false,
    }
}

/// Создаёт определение связи `RelationDefinition` для `OntologyGraph::add_relation`.
pub(super) fn new_relation_def(
    id: RelationId,
    code: String,
    label_ru: String,
    domain_scope: OntologyScope,
    range_scope: OntologyScope,
    cardinality: Cardinality,
    inverse: Option<RelationId>,
) -> RelationDefinition {
    RelationDefinition {
        id,
        code,
        label_ru,
        domain_scope,
        range_scope,
        cardinality,
        inverse,
        edge_properties: Vec::new(),
        external_uris: Vec::new(),
    }
}

/// Встроенные пары непересекающихся корней (`DisjointWith`) Upper Ontology.
pub(super) const DEFAULT_DISJOINT_ROOT_PAIRS: [(UpperRootKind, UpperRootKind); 42] = {
    use UpperRootKind as R;
    [
        (R::PhysicalEntity, R::ProjectContext),
        (R::PhysicalEntity, R::SiteContext),
        (R::PhysicalEntity, R::SubstantiationArtifact),
        (R::PhysicalEntity, R::NormativeDocument),
        (R::Material, R::PhysicalEntity),
        (R::MaterialLayerSet, R::PhysicalEntity),
        (R::Material, R::MaterialLayerSet),
        (R::ProjectContext, R::SiteContext),
        (R::ProjectContext, R::SubstantiationArtifact),
        (R::ProjectContext, R::NormativeDocument),
        (R::SiteContext, R::SubstantiationArtifact),
        (R::SiteContext, R::NormativeDocument),
        (R::SubstantiationArtifact, R::NormativeDocument),
        (R::Space, R::EnvelopeElement),
        (R::Space, R::StructuralElement),
        (R::Space, R::CirculationElement),
        (R::Space, R::DistributionElement),
        (R::Space, R::EngineeringSystem),
        (R::Wall, R::Slab),
        (R::Wall, R::Roof),
        (R::Wall, R::Opening),
        (R::Wall, R::Door),
        (R::Wall, R::Window),
        (R::Wall, R::Pipe),
        (R::Wall, R::Duct),
        (R::Slab, R::Door),
        (R::Slab, R::Window),
        (R::Door, R::Window),
        (R::Opening, R::Door),
        (R::Opening, R::Window),
        (R::Column, R::Beam),
        (R::Column, R::Foundation),
        (R::Beam, R::Foundation),
        (R::Stair, R::Ramp),
        (R::Stair, R::Railing),
        (R::Ramp, R::Railing),
        (R::Pipe, R::Duct),
        (R::Pipe, R::Cable),
        (R::Duct, R::Cable),
        (R::Pipe, R::Equipment),
        (R::Duct, R::Equipment),
        (R::Building, R::Structure),
    ]
};

/// Встроенные пары несовместимых базовых ролей (`DisjointWith`).
pub(super) const DEFAULT_DISJOINT_ROLE_PAIRS: [(UpperRoleKind, UpperRoleKind); 1] =
    [(UpperRoleKind::External, UpperRoleKind::Internal)];

/// Создаёт скалярный размерный тип свойства с физической величиной и канонической единицей.
const fn qty(quantity: PhysicalQuantity, canonical_unit: UnitOfMeasure) -> PropertyType {
    PropertyType::ScalarQuantity {
        quantity,
        canonical_unit,
    }
}

/// Заселяет пустой `OntologyGraph` замороженными корнями, ролями и `StandardProps`.
pub(crate) fn seed_upper_ontology(graph: &mut OntologyGraph) {
    for &root in UpperRootKind::all() {
        let p_id = root.parent().and_then(|p| graph.root_class_id(p));
        let abs = root.is_abstract();
        if let Ok(id) = graph.add_class(root.code(), root.label_ru(), root, p_id, abs) {
            if let Some(cls) = graph.class_mut(id) {
                cls.mutability = ClassMutability::FrozenRoot;
            }
            graph.root_classes.insert(root, id);
        }
    }
    for &(l, r) in UpperRootKind::default_disjoint_pairs() {
        if let (Some(a), Some(b)) = (graph.root_class_id(l), graph.root_class_id(r)) {
            let _ = graph.add_disjoint_classes_unchecked(a, b);
        }
    }
    for &role in UpperRoleKind::all() {
        let scope = OntologyScope::for_classes(
            role.default_scope_roots()
                .iter()
                .filter_map(|&r| graph.root_class_id(r)),
        );
        if let Ok(id) = graph.add_role(role.code(), role.label_ru(), Vec::new(), scope) {
            if let Some(def) = graph.roles.get_mut(id) {
                def.mutability = ClassMutability::FrozenRoot;
            }
            graph.root_roles.insert(role, id);
        }
    }
    for &(l, r) in UpperRoleKind::default_disjoint_pairs() {
        if let (Some(a), Some(b)) = (graph.root_role_id(l), graph.root_role_id(r)) {
            if let Some(ra) = graph.roles.get_mut(a) {
                ra.disjoint_with.push(b);
            }
            if let Some(rb) = graph.roles.get_mut(b) {
                rb.disjoint_with.push(a);
            }
        }
    }
    if let Ok(props) = seed_standard_props(graph) {
        graph.standard_props = Some(props);
    }
}

/// Регистрирует стандартные свойства `Upper Ontology` и привязывает их к корням `own_properties`.
fn seed_standard_props(graph: &mut OntologyGraph) -> Result<StandardProps, OntologyError> {
    use JurisdictionProfile as JP;
    use MeasurementMethod as M;
    use PhysicalQuantity as Q;
    use UnitOfMeasure as U;
    use UpperRootKind as R;

    let ar = qty(Q::Area, U::SquareMeter);
    let ln = qty(Q::Length, U::Meter);
    let sl = qty(Q::Slope, U::Ratio);
    let mut reg = |code: &str,
                   lbl: &str,
                   vt: PropertyType,
                   m: Option<M>,
                   jp: JP,
                   owner: R,
                   at: &[R]|
     -> Result<PropId, OntologyError> {
        let own = graph.root_class_id(owner);
        let pid = graph.add_property(code, lbl, vt, m, jp, own)?;
        for &target in at {
            if let Some(cid) = graph.root_class_id(target)
                && let Some(cls) = graph.class_mut(cid)
            {
                cls.own_properties.push(ClassPropertyBinding {
                    prop_id: pid,
                    required: false,
                    default_value: None,
                    override_type_constraint: None,
                });
            }
        }
        Ok(pid)
    };

    let gl = JP::Global;
    let by = JP::Specific(Jurisdiction::By);
    let ru = JP::Specific(Jurisdiction::Ru);
    let sp_at: &[R] = &[R::Space];
    let pe_at: &[R] = &[R::PhysicalEntity];
    let op_at: &[R] = &[R::Opening, R::Door, R::Window];
    let cw_at: &[R] = &[
        R::Space,
        R::Opening,
        R::Door,
        R::Window,
        R::CirculationElement,
    ];
    let (pe, sp, op, el) = (R::PhysicalEntity, R::Space, R::Opening, R::EnvelopeElement);
    let (lv, bl, ci) = (R::Level, R::Building, R::CirculationElement);
    let gross_m = Some(M::Custom(String::from("gross_external_area")));
    let slope_m = Some(M::Custom(String::from("rise_over_run")));
    let ex = Some(M::ExactLinear);

    let area = reg(
        "area",
        "Площадь",
        ar.clone(),
        Some(M::TotalArea),
        gl,
        sp,
        sp_at,
    )?;
    let net_area = reg(
        "net_area",
        "Полезная площадь",
        ar.clone(),
        Some(M::NetInternalArea),
        gl,
        sp,
        sp_at,
    )?;
    let gross_area = reg(
        "gross_area",
        "Общая площадь",
        ar,
        gross_m,
        gl,
        pe,
        &[pe, sp],
    )?;
    let ceiling_height = reg(
        "ceiling_height",
        "Высота в свету",
        ln.clone(),
        ex.clone(),
        gl,
        sp,
        sp_at,
    )?;
    let clear_width = reg(
        "clear_width",
        "Ширина в свету",
        ln.clone(),
        Some(M::ClearOpeningWidth),
        gl,
        pe,
        cw_at,
    )?;
    let opening_width = reg(
        "opening_width",
        "Ширина проёма",
        ln.clone(),
        Some(M::StructuralOpeningWidth),
        gl,
        op,
        op_at,
    )?;
    let thickness = reg(
        "thickness",
        "Толщина",
        ln.clone(),
        ex.clone(),
        gl,
        el,
        &[el],
    )?;
    let floor_index = reg(
        "floor_index",
        "Индекс этажа",
        PropertyType::ScalarInt,
        None,
        gl,
        lv,
        &[lv, sp],
    )?;
    let fire_height = reg(
        "fire_height",
        "Пожарно-техническая высота (СН 2.02.05)",
        ln.clone(),
        Some(M::FireHeightBySn20205),
        by,
        bl,
        &[bl],
    )?;
    // Дополнительное юрисдикционно-специфичное свойство РФ — демонстрация разделения омонимов (I7).
    let _ = reg(
        "fire_height_ru",
        "Пожарно-техническая высота (СП 1.13130)",
        ln.clone(),
        Some(M::FireHeightRuSp1),
        ru,
        bl,
        &[bl],
    )?;
    let length = reg("length", "Длина", ln, ex, gl, pe, pe_at)?;
    let slope = reg("slope", "Уклон", sl, slope_m, gl, ci, &[ci])?;

    Ok(StandardProps {
        area,
        net_area,
        gross_area,
        ceiling_height,
        clear_width,
        opening_width,
        thickness,
        floor_index,
        fire_height,
        length,
        slope,
    })
}
