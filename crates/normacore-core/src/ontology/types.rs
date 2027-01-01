//! Типы данных T-Box онтологии: свойства, методики измерения, классы, роли, связи и области.
//! Числовые значения представлены строго в `ExactRational` и целых типах (инвариант I8).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::context::Jurisdiction;
use crate::date::NormDate;
use crate::ids::{ClassId, PropId, RelationId, RoleId};
use crate::math::ExactRational;
use crate::ontology::roots::UpperRootKind;
use crate::units::{PhysicalQuantity, UnitOfMeasure};

/// Методика измерения свойства (дискриминатор против отравления T-Box омонимами, инвариант I7).
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementMethod {
    /// Ширина прохода или проёма в свету (между полотном/коробкой в открытом положении).
    ClearOpeningWidth,
    /// Ширина строительного проёма в несущей или ограждающей конструкции.
    StructuralOpeningWidth,
    /// Пожарно-техническая высота здания по методике РФ (СП 1.13130).
    FireHeightRuSp1,
    /// Пожарно-техническая высота здания по методике РБ (СН 2.02.05).
    FireHeightBySn20205,
    /// Высота здания до конька кровли / парапета.
    RidgeHeight,
    /// Общая площадь (с учётом всех включённых площадей).
    TotalArea,
    /// Приведённая площадь (с понижающими коэффициентами лоджий/балконов).
    ReducedArea,
    /// Чистая внутренняя площадь помещения в пределах внутренних граней стен.
    NetInternalArea,
    /// Класс пожарной опасности строительной конструкции РФ (`К0`–`К3`).
    FireHazardClassRuK,
    /// Класс конструктивной пожарной опасности здания РФ (`С0`–`С3`).
    StructuralFireClassRuS,
    /// Точный линейный габарит между гранями конструкции.
    ExactLinear,
    /// Расстояние по осям элементов (центрам тяжести / осям трасс).
    CenterlineDistance,
    /// Специализированная методика измерения, заданная кодом нормы.
    Custom(String),
}

/// Профиль юрисдикционной применимости определения свойства.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum JurisdictionProfile {
    /// Свойство имеет единый физический смысл во всех юрисдикциях.
    Global,
    /// Свойство и его методика измерения специфичны для конкретной юрисдикции.
    Specific(Jurisdiction),
}

/// Композитный предел огнестойкости конструкции (`R/E/I/W/S`, минуты).
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
pub struct FireResistanceRating {
    /// Предел по потере несущей способности (`R`, мин).
    pub r: Option<u16>,
    /// Предел по потере целостности (`E`, мин).
    pub e: Option<u16>,
    /// Предел по потере теплоизолирующей способности (`I`, мин).
    pub i: Option<u16>,
    /// Предел по ограничению плотности теплового потока (`W`, мин).
    pub w: Option<u16>,
    /// Предел по дымогазонепроницаемости (`S`, мин).
    pub s: Option<u16>,
}

impl FireResistanceRating {
    /// Возвращает `true`, если не задан ни один предел огнестойкости.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        matches!(
            [self.r, self.e, self.i, self.w, self.s],
            [None, None, None, None, None]
        )
    }
}

/// Описание одного слоя многослойной строительной конструкции (`MaterialLayerSet`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct MaterialLayer {
    /// Машиночитаемый код строительного материала.
    pub material_code: String,
    /// Толщина слоя в миллиметрах (точная рациональная дробь `ExactRational`).
    pub thickness_mm: ExactRational,
    /// Группа горючести материала (например, `"НГ"`, `"Г1"`–`"Г4"`).
    pub combustibility_group: Option<String>,
    /// Расчётный коэффициент теплопроводности материала `Вт/(м·К)` (`ExactRational`).
    pub thermal_conductivity: Option<ExactRational>,
}

/// Описание поля составного структурированного свойства (`PropertyType::Struct`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct StructFieldDef {
    /// Имя поля структуры.
    pub name: String,
    /// Тип значения поля.
    pub field_type: PropertyType,
    /// Признак обязательности поля.
    pub required: bool,
}

/// Типизация значения свойства в T-Box и тайпчекере Core IR.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PropertyType {
    /// Физическая скалярная величина с проверкой размерности СИ и канонической единицы.
    ScalarQuantity {
        /// Физическая размерность величины.
        quantity: PhysicalQuantity,
        /// Каноническая единица хранения и сравнения в Core IR.
        canonical_unit: UnitOfMeasure,
    },
    /// Точное 64-битное целое число (этаж, число людей, количество выходов).
    ScalarInt,
    /// Логическое значение (`true`/`false`).
    ScalarBool,
    /// Произвольное строковое значение.
    ScalarString,
    /// Перечисление с фиксированным списком допустимых строковых кодов.
    ScalarEnum {
        /// Допустимые значения перечисления.
        allowed_values: Vec<String>,
    },
    /// Календарная дата нормативного документа или события (`NormDate`).
    ScalarDate,
    /// Диапазон физической величины `[min, max]` с контролем размерности СИ.
    Range {
        /// Физическая размерность границ диапазона.
        quantity: PhysicalQuantity,
        /// Каноническая единица измерения границ диапазона.
        canonical_unit: UnitOfMeasure,
    },
    /// Однородный массив элементов заданного типа.
    Array {
        /// Тип элемента массива.
        item_type: Box<Self>,
    },
    /// Составная структура с именованными типизированными полями.
    Struct {
        /// Описания полей структуры.
        fields: Vec<StructFieldDef>,
    },
}

impl PropertyType {
    /// Максимальная глубина рекурсии при проверке единиц измерения в `PropertyType`.
    const MAX_PROPERTY_TYPE_DEPTH: usize = 32;

    /// Проверяет согласованность единиц СИ; при глубине > `MAX_PROPERTY_TYPE_DEPTH` возвращает `false`.
    #[must_use]
    pub fn has_valid_units(&self) -> bool {
        self.valid_at(0)
    }

    /// Рекурсивно проверяет совместимость единиц измерения с контролем глубины `d`.
    fn valid_at(&self, d: usize) -> bool {
        use PropertyType as T;
        if d > Self::MAX_PROPERTY_TYPE_DEPTH {
            return false;
        }
        match self {
            T::ScalarQuantity {
                quantity: q,
                canonical_unit: u,
            }
            | T::Range {
                quantity: q,
                canonical_unit: u,
            } => u.is_compatible_with(*q),
            T::Array { item_type } => item_type.valid_at(d + 1),
            T::Struct { fields } => fields.iter().all(|f| f.field_type.valid_at(d + 1)),
            T::ScalarInt
            | T::ScalarBool
            | T::ScalarString
            | T::ScalarEnum { .. }
            | T::ScalarDate => true,
        }
    }
}

/// Типизированное значение свойства (для значений по умолчанию и сериализуемых данных).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PropertyValue {
    /// Точное рациональное число (`ExactRational`).
    Rational(ExactRational),
    /// Точное 64-битное целое число.
    Int(i64),
    /// Логическое значение.
    Bool(bool),
    /// Строковое значение.
    String(String),
    /// Значение перечисления.
    Enum(String),
    /// Календарная дата (`NormDate`).
    Date(NormDate),
    /// Замкнутый интервал `[min, max]` точных рациональных значений.
    Range {
        /// Нижняя граница диапазона.
        min: ExactRational,
        /// Верхняя граница диапазона.
        max: ExactRational,
    },
    /// Массив типизированных значений.
    Array(Vec<Self>),
    /// Детерминированный словарь полей составной структуры (`BTreeMap`).
    Struct(BTreeMap<String, Self>),
    /// Композитный предел огнестойкости `R/E/I/W/S`.
    FireRating(FireResistanceRating),
    /// Упорядоченный набор слоёв материалов конструкции.
    MaterialLayers(Vec<MaterialLayer>),
}

/// Определение свойства в T-Box онтологии.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PropertyDefinition {
    /// Плотный идентификатор свойства.
    pub id: PropId,
    /// Уникальный машиночитаемый код свойства (без модальности, например `"clear_width"`).
    pub code: String,
    /// Отображаемое название свойства на русском языке.
    pub label_ru: String,
    /// Типизация и размерность значения свойства.
    pub value_type: PropertyType,
    /// Дискриминатор методики измерения (защита от омонимов, инвариант I7).
    pub measurement_method: Option<MeasurementMethod>,
    /// Профиль юрисдикционной применимости.
    pub jurisdiction_profile: JurisdictionProfile,
    /// Опциональный класс-владелец, на уровне которого введено свойство.
    pub owner_class: Option<ClassId>,
    /// Признак вычисляемого (производного) свойства (`DerivedProperties`).
    pub is_derived: bool,
    /// Внешние справочные URI (`bSDD`, IFC `Pset`, КСИ, ГОСТ).
    pub external_uris: Vec<String>,
    /// Признак устаревшего свойства (сохраняется для совместимости архивных норм).
    pub deprecated: bool,
}

/// Ориентированное ребро наследования в DAG классов T-Box.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ParentEdge {
    /// Идентификатор родительского класса.
    pub parent: ClassId,
    /// Признак основной (приоритетной) ветки наследования (не более одного `true` на класс).
    pub is_primary: bool,
}

/// Статус жизненного цикла класса или роли в T-Box (без каскадного удаления).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClassLifecycle {
    /// Активный элемент таксономии.
    Active,
    /// Осиротевший элемент (все родители мягко удалены; требует ревью в Staging).
    Orphan,
    /// Мягко удалённый элемент (исключён из `OntologyClosure` и наследования).
    Deleted,
}

/// Политика изменяемости элемента T-Box.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ClassMutability {
    /// Замороженный корень Upper Ontology (удаление и перепривязка родителей запрещены).
    FrozenRoot,
    /// Расширяемый доменный класс или роль, созданный в рамках `ChangeSet`.
    Extensible,
}

/// Привязка определения свойства к конкретному классу T-Box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClassPropertyBinding {
    /// Идентификатор привязываемого свойства.
    pub prop_id: PropId,
    /// Признак обязательности свойства для экземпляров данного класса.
    pub required: bool,
    /// Значение свойства по умолчанию (если применимо).
    pub default_value: Option<PropertyValue>,
    /// Локальное сужение типа свойства на данном классе (например, `ScalarEnum`).
    pub override_type_constraint: Option<PropertyType>,
}

/// Определение класса в DAG T-Box онтологии.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClassDefinition {
    /// Плотный идентификатор класса.
    pub id: ClassId,
    /// Уникальный машиночитаемый код класса.
    pub code: String,
    /// Отображаемое название класса на русском языке.
    pub label_ru: String,
    /// Замороженный корень Upper Ontology, в котором укоренён данный класс.
    pub root: UpperRootKind,
    /// Список непосредственных родителей в DAG наследования.
    pub parents: Vec<ParentEdge>,
    /// Собственные привязки свойств на данном классе.
    pub own_properties: Vec<ClassPropertyBinding>,
    /// Список классов, попарно непересекающихся с данным (`DisjointWith`).
    pub disjoint_with: Vec<ClassId>,
    /// Список логически эквивалентных классов (`EquivalentClasses`).
    pub equivalent_to: Vec<ClassId>,
    /// Внешние справочные URI (IFC, `bSDD`, OWL, SKOS, КСИ).
    pub external_uris: Vec<String>,
    /// Политика изменяемости (`FrozenRoot` или `Extensible`).
    pub mutability: ClassMutability,
    /// Статус жизненного цикла (`Active`, `Orphan` или `Deleted`).
    pub lifecycle: ClassLifecycle,
    /// Признак абстрактного класса (не имеет прямых экземпляров в A-Box).
    pub is_abstract: bool,
    /// Признак наличия привязанных к классу нормативных правил (защита от обёрток).
    pub has_attached_rules: bool,
}

impl ClassDefinition {
    /// Возвращает `true`, если класс является замороженным корнем Upper Ontology.
    #[must_use]
    pub const fn is_frozen(&self) -> bool {
        matches!(self.mutability, ClassMutability::FrozenRoot)
    }

    /// Возвращает `true`, если класс мягко удалён.
    #[must_use]
    pub const fn is_deleted(&self) -> bool {
        matches!(self.lifecycle, ClassLifecycle::Deleted)
    }

    /// Возвращает идентификатор основного (`is_primary`) родителя, если он назначен.
    #[must_use]
    pub fn primary_parent(&self) -> Option<ClassId> {
        self.parents.iter().find(|e| e.is_primary).map(|e| e.parent)
    }
}

/// Область применимости правила, роли или конца типизированной связи в T-Box.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OntologyScope {
    /// Включаемые классы области.
    pub include_classes: Vec<ClassId>,
    /// Исключаемые классы области.
    pub exclude_classes: Vec<ClassId>,
    /// Распространять ли включения и исключения на все подклассы в DAG.
    pub include_subclasses: bool,
    /// Нормативные роли, которыми объект обязан обладать одновременно.
    pub required_roles: Vec<RoleId>,
    /// Нормативные роли, наличие любой из которых исключает объект из области.
    pub excluded_roles: Vec<RoleId>,
}

impl OntologyScope {
    /// Создаёт область применимости для одного класса и всех его подклассов.
    #[must_use]
    pub fn for_class(class_id: ClassId) -> Self {
        Self::for_classes([class_id])
    }

    /// Создаёт область применимости для набора классов и всех их подклассов.
    #[must_use]
    pub fn for_classes(classes: impl IntoIterator<Item = ClassId>) -> Self {
        Self {
            include_classes: classes.into_iter().collect(),
            include_subclasses: true,
            ..Self::default()
        }
    }
}

/// Определение нормативной роли / фасета в T-Box онтологии (отдельно от физических классов).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoleDefinition {
    /// Плотный идентификатор роли.
    pub id: RoleId,
    /// Уникальный машиночитаемый код роли.
    pub code: String,
    /// Отображаемое название роли на русском языке.
    pub label_ru: String,
    /// Непосредственные родительские роли в DAG ролей.
    pub parents: Vec<RoleId>,
    /// Область физических классов, к которым допустимо применять эту роль.
    pub applicable_to: OntologyScope,
    /// Список ролей, несовместимых с данной (`DisjointWith`).
    pub disjoint_with: Vec<RoleId>,
    /// Внешние справочные URI.
    pub external_uris: Vec<String>,
    /// Политика изменяемости (`FrozenRoot` или `Extensible`).
    pub mutability: ClassMutability,
    /// Статус жизненного цикла роли.
    pub lifecycle: ClassLifecycle,
}

impl RoleDefinition {
    /// Возвращает `true`, если роль является замороженной базовой ролью Upper Ontology.
    #[must_use]
    pub const fn is_frozen(&self) -> bool {
        matches!(self.mutability, ClassMutability::FrozenRoot)
    }

    /// Возвращает `true`, если роль мягко удалена.
    #[must_use]
    pub const fn is_deleted(&self) -> bool {
        matches!(self.lifecycle, ClassLifecycle::Deleted)
    }
}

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
