//! Замороженный каркас Upper Ontology: категории корней, неизменяемые корни классов,
//! базовые нормативные роли и структура идентификаторов `StandardProps` (инвариант I7).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::PropId;
use crate::ontology::seed::{DEFAULT_DISJOINT_ROLE_PAIRS, DEFAULT_DISJOINT_ROOT_PAIRS};

/// Крупная смысловая категория замороженного корня Upper Ontology.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RootCategory {
    /// Нормативный контекст проекта и строительной площадки.
    Context,
    /// Документ-обоснование или нормативный документ (ТНПА).
    Artifact,
    /// Пространственная и функциональная макроструктура объекта.
    PhysicalMacro,
    /// Физический строительный или инженерный элемент.
    PhysicalElement,
    /// Строительный материал или многослойный набор слоёв.
    Material,
    /// Нормативная роль или фасет (строго отделена от физической сущности).
    RegulatoryRole,
}

/// Замороженные неизменяемые корни T-Box Upper Ontology (инвариант I7).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UpperRootKind {
    /// Нормативный контекст проекта строительства.
    ProjectContext,
    /// Контекст строительной площадки и генплана.
    SiteContext,
    /// Артефакт обоснования законного отступления (расчёт риска, СТУ, протокол).
    SubstantiationArtifact,
    /// Нормативный документ (СН, СП, ГОСТ, ТКП, ТР ЕАЭС).
    NormativeDocument,
    /// Абстрактный корень всех физических и пространственных сущностей.
    PhysicalEntity,
    /// Земельный участок / территория застройки.
    Site,
    /// Абстрактный корень капитального объекта (здание или сооружение).
    Facility,
    /// Здание.
    Building,
    /// Инженерное сооружение.
    Structure,
    /// Секция здания.
    BuildingSection,
    /// Этаж / строительный уровень.
    Level,
    /// Пожарный отсек.
    FireCompartment,
    /// Дымовая зона / зона противодымной защиты.
    SmokeZone,
    /// Квартира (жилая ячейка).
    Apartment,
    /// Лестничная клетка (Л1/Л2/Н1/Н2/Н3).
    Stairwell,
    /// Помещение / выделенное пространство.
    Space,
    /// Функциональная или нормативная зона (группа помещений).
    Zone,
    /// Инженерная система здания (П1/В1/Т1/К1/АУПТ и др.).
    EngineeringSystem,
    /// Абстрактный корень ограждающих строительных конструкций.
    EnvelopeElement,
    /// Стена или перегородка.
    Wall,
    /// Перекрытие или плита покрытия.
    Slab,
    /// Кровля / крыша.
    Roof,
    /// Строительный проём в ограждающей конструкции.
    Opening,
    /// Дверь / дверной блок.
    Door,
    /// Окно / оконный блок.
    Window,
    /// Абстрактный корень несущих каркасных и фундаментных конструкций.
    StructuralElement,
    /// Колонна / стойка.
    Column,
    /// Балка / ригель.
    Beam,
    /// Фундамент.
    Foundation,
    /// Абстрактный корень элементов вертикальных и горизонтальных коммуникаций.
    CirculationElement,
    /// Лестница / лестничный марш.
    Stair,
    /// Пандус.
    Ramp,
    /// Ограждение / перила / поручень.
    Railing,
    /// Абстрактный корень элементов инженерных сетей и оборудования.
    DistributionElement,
    /// Трубопровод / участок трубы.
    Pipe,
    /// Воздуховод.
    Duct,
    /// Кабель / кабельная трасса.
    Cable,
    /// Запорно-регулирующая или противопожарная арматура / клапан.
    Valve,
    /// Оконечное устройство (решётка, диффузор, ороситель, прибор).
    Terminal,
    /// Инженерное оборудование / агрегат.
    Equipment,
    /// Строительный материал.
    Material,
    /// Упорядоченный многослойный состав конструкции.
    MaterialLayerSet,
}

/// Упорядоченный список всех 42 замороженных корней (родители строго раньше потомков).
const ALL_UPPER_ROOTS: [UpperRootKind; 42] = {
    use UpperRootKind as R;
    [
        R::ProjectContext,
        R::SiteContext,
        R::SubstantiationArtifact,
        R::NormativeDocument,
        R::PhysicalEntity,
        R::Site,
        R::Facility,
        R::Building,
        R::Structure,
        R::BuildingSection,
        R::Level,
        R::Zone,
        R::FireCompartment,
        R::SmokeZone,
        R::Apartment,
        R::Space,
        R::Stairwell,
        R::EngineeringSystem,
        R::EnvelopeElement,
        R::Wall,
        R::Slab,
        R::Roof,
        R::Opening,
        R::Door,
        R::Window,
        R::StructuralElement,
        R::Column,
        R::Beam,
        R::Foundation,
        R::CirculationElement,
        R::Stair,
        R::Ramp,
        R::Railing,
        R::DistributionElement,
        R::Pipe,
        R::Duct,
        R::Cable,
        R::Valve,
        R::Terminal,
        R::Equipment,
        R::Material,
        R::MaterialLayerSet,
    ]
};

/// Кортеж статических метаданных корня: `(code, label_ru, category, parent, is_abstract)`.
type RootTuple = (
    &'static str,
    &'static str,
    RootCategory,
    Option<UpperRootKind>,
    bool,
);

impl UpperRootKind {
    /// Возвращает неизменяемый срез всех замороженных корней Upper Ontology.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &ALL_UPPER_ROOTS
    }

    /// Возвращает статический кортеж метаданных для конкретного замороженного корня.
    const fn meta(self) -> RootTuple {
        use RootCategory as C;
        use UpperRootKind as R;
        const CTX: C = C::Context;
        const ART: C = C::Artifact;
        const PM: C = C::PhysicalMacro;
        const EL: C = C::PhysicalElement;
        const PE: Option<R> = Some(R::PhysicalEntity);
        const FAC: Option<R> = Some(R::Facility);
        const ZN: Option<R> = Some(R::Zone);
        const ENV: Option<R> = Some(R::EnvelopeElement);
        const STR: Option<R> = Some(R::StructuralElement);
        const CIR: Option<R> = Some(R::CirculationElement);
        const DST: Option<R> = Some(R::DistributionElement);
        match self {
            R::ProjectContext => ("ProjectContext", "Контекст проекта", CTX, None, false),
            R::SiteContext => ("SiteContext", "Контекст площадки", CTX, None, false),
            R::SubstantiationArtifact => (
                "SubstantiationArtifact",
                "Артефакт обоснования",
                ART,
                None,
                false,
            ),
            R::NormativeDocument => (
                "NormativeDocument",
                "Нормативный документ",
                ART,
                None,
                false,
            ),
            R::PhysicalEntity => ("PhysicalEntity", "Физическая сущность", PM, None, true),
            R::Site => ("Site", "Участок застройки", PM, PE, false),
            R::Facility => ("Facility", "Капитальный объект", PM, PE, true),
            R::Building => ("Building", "Здание", PM, FAC, false),
            R::Structure => ("Structure", "Сооружение", PM, FAC, false),
            R::BuildingSection => ("BuildingSection", "Секция здания", PM, PE, false),
            R::Level => ("Level", "Этаж (уровень)", PM, PE, false),
            R::FireCompartment => ("FireCompartment", "Пожарный отсек", PM, ZN, false),
            R::SmokeZone => ("SmokeZone", "Дымовая зона", PM, ZN, false),
            R::Apartment => ("Apartment", "Квартира", PM, ZN, false),
            R::Stairwell => ("Stairwell", "Лестничная клетка", PM, Some(R::Space), false),
            R::Space => ("Space", "Помещение", PM, PE, false),
            R::Zone => ("Zone", "Зона", PM, PE, false),
            R::EngineeringSystem => ("EngineeringSystem", "Инженерная система", PM, PE, false),
            R::EnvelopeElement => ("EnvelopeElement", "Ограждающий элемент", EL, PE, true),
            R::Wall => ("Wall", "Стена", EL, ENV, false),
            R::Slab => ("Slab", "Перекрытие", EL, ENV, false),
            R::Roof => ("Roof", "Кровля", EL, ENV, false),
            R::Opening => ("Opening", "Проём", EL, ENV, false),
            R::Door => ("Door", "Дверь", EL, ENV, false),
            R::Window => ("Window", "Окно", EL, ENV, false),
            R::StructuralElement => ("StructuralElement", "Несущий элемент", EL, PE, true),
            R::Column => ("Column", "Колонна", EL, STR, false),
            R::Beam => ("Beam", "Балка", EL, STR, false),
            R::Foundation => ("Foundation", "Фундамент", EL, STR, false),
            R::CirculationElement => ("CirculationElement", "Элемент коммуникаций", EL, PE, true),
            R::Stair => ("Stair", "Лестница", EL, CIR, false),
            R::Ramp => ("Ramp", "Пандус", EL, CIR, false),
            R::Railing => ("Railing", "Ограждение (перила)", EL, CIR, false),
            R::DistributionElement => ("DistributionElement", "Элемент сетей", EL, PE, true),
            R::Pipe => ("Pipe", "Трубопровод", EL, DST, false),
            R::Duct => ("Duct", "Воздуховод", EL, DST, false),
            R::Cable => ("Cable", "Кабель", EL, DST, false),
            R::Valve => ("Valve", "Арматура (клапан)", EL, DST, false),
            R::Terminal => ("Terminal", "Оконечное устройство", EL, DST, false),
            R::Equipment => ("Equipment", "Оборудование", EL, DST, false),
            R::Material => ("Material", "Материал", C::Material, None, false),
            R::MaterialLayerSet => ("MaterialLayerSet", "Набор слоёв", C::Material, None, false),
        }
    }

    /// Возвращает канонический машиночитаемый код корня.
    #[must_use]
    pub const fn code(self) -> &'static str {
        self.meta().0
    }

    /// Возвращает отображаемое название корня на русском языке.
    #[must_use]
    pub const fn label_ru(self) -> &'static str {
        self.meta().1
    }

    /// Возвращает смысловую категорию корня.
    #[must_use]
    pub const fn category(self) -> RootCategory {
        self.meta().2
    }

    /// Возвращает непосредственного родителя корня в замороженном каркасе.
    #[must_use]
    pub const fn parent(self) -> Option<Self> {
        self.meta().3
    }

    /// Возвращает `true`, если корень абстрактный (не инстанцируется напрямую в A-Box).
    #[must_use]
    pub const fn is_abstract(self) -> bool {
        self.meta().4
    }

    /// Возвращает встроенный список попарно непересекающихся корней (`DisjointWith`).
    #[must_use]
    pub const fn default_disjoint_pairs() -> &'static [(Self, Self)] {
        &DEFAULT_DISJOINT_ROOT_PAIRS
    }
}

/// Замороженные базовые нормативные роли и фасеты Upper Ontology (инвариант I7).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UpperRoleKind {
    /// Наружная (внешняя по отношению к оболочке здания) конструкция или элемент.
    External,
    /// Внутренняя конструкция или элемент.
    Internal,
    /// Несущий элемент конструкции.
    LoadBearing,
    /// Противопожарная преграда.
    FireBarrier,
    /// Огнестойкий элемент с нормируемым пределом огнестойкости.
    FireResistant,
    /// Элемент или пространство на пути эвакуации.
    EscapeRoute,
    /// Элемент или путь доступности для маломобильных групп населения (МГН).
    AccessibleRoute,
    /// Помещение с влажным или мокрым режимом эксплуатации.
    WetZone,
    /// Жилое помещение.
    HabitableSpace,
    /// Электрощитовое помещение.
    ElectricalRoom,
}

impl UpperRoleKind {
    /// Возвращает неизменяемый срез всех замороженных базовых ролей.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::External,
            Self::Internal,
            Self::LoadBearing,
            Self::FireBarrier,
            Self::FireResistant,
            Self::EscapeRoute,
            Self::AccessibleRoute,
            Self::WetZone,
            Self::HabitableSpace,
            Self::ElectricalRoom,
        ]
    }

    /// Возвращает статические метаданные роли: `(code, label_ru, допустимые корни)`.
    const fn meta(self) -> (&'static str, &'static str, &'static [UpperRootKind]) {
        use UpperRootKind as R;
        const PHYS: &[R] = &[R::PhysicalEntity];
        const ROUTES: &[R] = &[R::Space, R::CirculationElement, R::Door];
        const SPACES: &[R] = &[R::Space];
        match self {
            Self::External => ("External", "Наружный элемент", PHYS),
            Self::Internal => ("Internal", "Внутренний элемент", PHYS),
            Self::LoadBearing => ("LoadBearing", "Несущий элемент", PHYS),
            Self::FireBarrier => ("FireBarrier", "Противопожарная преграда", PHYS),
            Self::FireResistant => ("FireResistant", "Огнестойкий элемент", PHYS),
            Self::EscapeRoute => ("EscapeRoute", "Путь эвакуации", ROUTES),
            Self::AccessibleRoute => ("AccessibleRoute", "Путь движения МГН", ROUTES),
            Self::WetZone => ("WetZone", "Влажное или мокрое помещение", SPACES),
            Self::HabitableSpace => ("HabitableSpace", "Жилое помещение", SPACES),
            Self::ElectricalRoom => ("ElectricalRoom", "Электрощитовое помещение", SPACES),
        }
    }

    /// Возвращает канонический машиночитаемый код базовой роли.
    #[must_use]
    pub const fn code(self) -> &'static str {
        self.meta().0
    }

    /// Возвращает отображаемое название базовой роли на русском языке.
    #[must_use]
    pub const fn label_ru(self) -> &'static str {
        self.meta().1
    }

    /// Возвращает встроенный список попарно несовместимых ролей (`DisjointWith`).
    #[must_use]
    pub const fn default_disjoint_pairs() -> &'static [(Self, Self)] {
        &DEFAULT_DISJOINT_ROLE_PAIRS
    }

    /// Возвращает корни классов, к которым применима базовая роль при заселении T-Box.
    pub(super) const fn default_scope_roots(self) -> &'static [UpperRootKind] {
        self.meta().2
    }
}

/// Идентификаторы 11 стандартных свойств, создаваемых в `OntologyGraph::with_upper_ontology()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct StandardProps {
    /// Общая площадь объекта (м²).
    pub area: PropId,
    /// Чистая (полезная внутренняя) площадь помещения (м²).
    pub net_area: PropId,
    /// Общая (брутто) площадь объекта с учётом конструкций (м²).
    pub gross_area: PropId,
    /// Высота помещения от пола до потолка в свету (м).
    pub ceiling_height: PropId,
    /// Ширина прохода или проёма в свету (м, `ClearOpeningWidth`).
    pub clear_width: PropId,
    /// Ширина строительного проёма (м, `StructuralOpeningWidth`).
    pub opening_width: PropId,
    /// Толщина ограждающей конструкции (м).
    pub thickness: PropId,
    /// Целочисленный индекс этажа (`0` — первый наземный, `< 0` — подземные).
    pub floor_index: PropId,
    /// Пожарно-техническая высота здания (м).
    pub fire_height: PropId,
    /// Линейная длина элемента или участка пути (м).
    pub length: PropId,
    /// Уклон элемента или пандуса (безразмерное отношение `Ratio`).
    pub slope: PropId,
}
