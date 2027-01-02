//! Символический AST текстового языка `Rule DSL` (`.ncdsl`) до резолвинга `OntologyGraph`.

use normacore_core::{
    DeonticModality, ExactRational, Jurisdiction, LifecycleScope, NormDate, PhysicalQuantity,
    SubstantiationKind, UnitOfMeasure,
};

pub use super::ast_expr::{DslExpr, DslLit};

use crate::ir::{
    AxisMatchMode, ClauseVerifiability, InterpolationMode, MandatoryLevel, ModifierPolicy,
    TableCmpOp,
};

/// Корневой AST файла `Rule DSL` (до резолвинга кодов онтологии и слияния областей).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslPackage {
    /// Метаданные нормативного документа.
    pub document: DslDocument,
    /// Корневая область применения документа (`DocumentScope`).
    pub document_scope: DslDocumentScope,
    /// Производные свойства пакета (`DerivedProperties`).
    pub derived: Vec<DslDerived>,
    /// Таблицы `SmartTables v3`.
    pub tables: Vec<DslTable>,
    /// Разделы документа (`ChapterScope`), содержащие пункты и правила.
    pub chapters: Vec<DslChapter>,
    /// Пункты верхнего уровня (`ClauseScope`), не вложенные в `chapter`.
    pub clauses: Vec<DslClause>,
    /// Правила верхнего уровня (`RuleIr`), не вложенные в `chapter`/`clause`.
    pub rules: Vec<DslRule>,
}

/// Метаданные нормативного документа в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslDocument {
    /// Машиночитаемый идентификатор документа.
    pub doc_id: String,
    /// Нормативный шифр документа (`СН 4.02.03-2019`, `СП 2.13130.2020`).
    pub code: String,
    /// Наименование документа на русском языке.
    pub title_ru: String,
    /// Список шифров ссылочных ТНПА.
    pub references: Vec<String>,
}

/// Символическая область онтологии (`include - exclude with req without exc`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DslOntologyScope {
    /// Включаемые коды классов онтологии.
    pub include_classes: Vec<String>,
    /// Исключаемые коды классов онтологии.
    pub exclude_classes: Vec<String>,
    /// Обязательные коды нормативных ролей.
    pub required_roles: Vec<String>,
    /// Исключённые коды нормативных ролей.
    pub excluded_roles: Vec<String>,
}

/// Корневая область документа в AST (`DocumentScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslDocumentScope {
    /// Юрисдикция документа (`BY`, `RU`, `EAEU`).
    pub jurisdiction: Jurisdiction,
    /// Уровень обязательности норм документа.
    pub mandatory_level: MandatoryLevel,
    /// Допустимые этапы жизненного цикла (`[]` — все).
    pub lifecycle_scope: Vec<LifecycleScope>,
    /// Дата вступления в силу (включительно).
    pub effective_from: Option<NormDate>,
    /// Дата окончания действия (включительно).
    pub effective_until: Option<NormDate>,
    /// Ограничение по классу здания/сооружения (`facility_scope`).
    pub facility_scope: Option<DslOntologyScope>,
    /// Базовая область проверяемых элементов (`subject_scope`).
    pub subject_scope: Option<DslOntologyScope>,
}

/// Частичное сужение области на уровне раздела, пункта или правила.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DslPartialScope {
    /// Сужение юрисдикции.
    pub jurisdiction: Option<Jurisdiction>,
    /// Сужение уровня обязательности.
    pub mandatory_level: Option<MandatoryLevel>,
    /// Сужение этапов жизненного цикла.
    pub lifecycle_scope: Option<Vec<LifecycleScope>>,
    /// Сужение нижней границы окна действия.
    pub effective_from: Option<NormDate>,
    /// Сужение верхней границы окна действия.
    pub effective_until: Option<NormDate>,
    /// Сужение области здания/объекта.
    pub facility_scope: Option<DslOntologyScope>,
    /// Сужение области проверяемых элементов.
    pub subject_scope: Option<DslOntologyScope>,
}

/// Раздел нормативного документа (`ChapterScope`) в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslChapter {
    /// Идентификатор раздела.
    pub id: String,
    /// Опциональное сужение области раздела.
    pub scope: Option<DslPartialScope>,
    /// Вложенные пункты раздела.
    pub clauses: Vec<DslClause>,
    /// Прямые правила раздела.
    pub rules: Vec<DslRule>,
}

/// Пункт нормативного документа (`ClauseScope`) в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslClause {
    /// Идентификатор пункта.
    pub id: String,
    /// Опциональное сужение области пункта.
    pub scope: Option<DslPartialScope>,
    /// Правила пункта.
    pub rules: Vec<DslRule>,
}

/// Производное свойство (`DerivedPropertyDef`) в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslDerived {
    /// Код производного свойства в `OntologyGraph`.
    pub prop_code: String,
    /// Область сущностей-владельцев свойства.
    pub owner_scope: DslOntologyScope,
    /// Ссылка на пункт/таблицу документа.
    pub source_span: String,
    /// Выражение расчёта производного свойства.
    pub expr: DslExpr,
}

/// Таблица `SmartTables v3` в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslTable {
    /// Уникальный идентификатор таблицы.
    pub id: String,
    /// Ссылка на таблицу в нормативном документе.
    pub source_span: String,
    /// Оси таблицы.
    pub axes: Vec<DslAxis>,
    /// Режим интерполяции.
    pub interpolation: InterpolationMode,
    /// Тип результата таблицы.
    pub output_type: DslOutputType,
    /// Политика комбинирования модификаторов.
    pub modifier_policy: ModifierPolicy,
    /// Записи (ячейки) таблицы.
    pub entries: Vec<DslEntry>,
    /// Сноски-модификаторы таблицы.
    pub modifiers: Vec<DslModifier>,
}

/// Ось таблицы в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslAxis {
    /// Имя оси.
    pub name: String,
    /// Режим сопоставления оси.
    pub match_mode: AxisMatchMode,
    /// Область определения оси.
    pub domain: DslDomain,
    /// Опциональная единица СИ оси.
    pub unit: Option<UnitOfMeasure>,
}

/// Область определения оси `TableDomain` в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslDomain {
    /// Непрерывный рациональный диапазон.
    RationalRange {
        /// Нижняя граница.
        min: ExactRational,
        /// Верхняя граница.
        max: ExactRational,
        /// Включена ли нижняя граница.
        inclusive_min: bool,
        /// Включена ли верхняя граница.
        inclusive_max: bool,
    },
    /// Дискретный целочисленный диапазон `[min..max]`.
    IntRange {
        /// Нижняя граница.
        min: i64,
        /// Верхняя граница.
        max: i64,
    },
    /// Конечное множество кодов перечисления.
    EnumSet {
        /// Допустимые коды перечисления.
        values: Vec<String>,
    },
    /// Булева ось.
    BoolDomain,
    /// Онтологическая ось по классам `OntologyScope`.
    Ontology(DslOntologyScope),
}

/// Тип результата таблицы в AST (`PropertyType` + `output_unit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslOutputType {
    /// Физическая величина СИ (`quantity(length, m)`).
    Quantity {
        /// Размерность СИ.
        quantity: PhysicalQuantity,
        /// Каноническая/выходная единица СИ.
        unit: UnitOfMeasure,
    },
    /// Диапазон физической величины (`range(length, m)`).
    Range {
        /// Размерность СИ границ.
        quantity: PhysicalQuantity,
        /// Единица СИ границ.
        unit: UnitOfMeasure,
    },
    /// Точное целое `ScalarInt`.
    Int,
    /// Булево `ScalarBool`.
    Bool,
    /// Строка `ScalarString`.
    String,
    /// Календарная дата `ScalarDate`.
    Date,
    /// Предел огнестойкости `FireRating`.
    FireRating,
    /// Перечисление `ScalarEnum`.
    Enum {
        /// Допустимые коды перечисления (пусто — любой код).
        allowed_values: Vec<String>,
    },
}

/// Запись таблицы `SmartTable` в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslEntry {
    /// Ключи по каждой оси таблицы.
    pub keys: Vec<DslAxisKey>,
    /// Значение ячейки.
    pub cell: DslCell,
}

/// Ключ оси таблицы в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslAxisKey {
    /// Точное значение.
    Exact(DslLit),
    /// Рациональный интервал.
    RationalRange {
        /// Нижняя граница.
        min: ExactRational,
        /// Верхняя граница.
        max: ExactRational,
        /// Включена ли нижняя граница.
        inclusive_min: bool,
        /// Включена ли верхняя граница.
        inclusive_max: bool,
    },
    /// Целочисленный интервал `[min..max]`.
    IntRange {
        /// Нижняя граница.
        min: i64,
        /// Верхняя граница.
        max: i64,
    },
    /// Онтологический класс/поддерево.
    Ontology(DslOntologyScope),
}

/// Значение ячейки `CellValue` в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslCell {
    /// Скалярный литерал.
    Value(DslLit),
    /// Допустимый диапазон `[min..max]`.
    Range {
        /// Нижняя граница.
        min: ExactRational,
        /// Верхняя граница.
        max: ExactRational,
    },
    /// «Н.Н.» — не нормируется.
    NotRegulated,
    /// «–» — запрещено.
    Prohibited,
    /// Вычисляемая формула.
    Formula(DslExpr),
    /// Перекрёстная ссылка на другой пункт.
    CrossRef(String),
}

/// Сноска-модификатор таблицы в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslModifier {
    /// Идентификатор сноски.
    pub id: String,
    /// Текст ссылки на примечание.
    pub source_note: String,
    /// Условие активации сноски.
    pub when: DslExpr,
    /// Выполняемая модификация.
    pub op: DslModifierOp,
}

/// Операция модификатора таблицы в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslModifierOp {
    /// Масштабирование `× factor`.
    Scale(ExactRational),
    /// Аддитивная поправка `+ delta`.
    Add(ExactRational),
    /// Подмена ячейки.
    OverrideCell(DslCell),
    /// Ограничение снизу/сверху.
    Clamp {
        /// Нижняя граница.
        min: Option<ExactRational>,
        /// Верхняя граница.
        max: Option<ExactRational>,
    },
}

/// Нормативное правило в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DslRule {
    /// Уникальный идентификатор правила.
    pub id: String,
    /// Номер пункта нормы (`clause_id`).
    pub clause_id: String,
    /// Ссылка на текст/страницу документа.
    pub source_span: String,
    /// Категория проверяемости пункта.
    pub verifiability: ClauseVerifiability,
    /// Деонтическая модальность (`MUST`/`MUST_NOT`/`MAY`/`RECOMMENDED`).
    pub modality: DeonticModality,
    /// Ранг юридической силы (`lex superior`).
    pub authority_rank: u16,
    /// Опциональное сужение области правила.
    pub scope: Option<DslPartialScope>,
    /// Контекстное условие применимости (`when`).
    pub context: Option<DslExpr>,
    /// Условие исключения (`exclude_when`).
    pub exclude_when: Option<DslExpr>,
    /// Переопределяемые правила (`lex specialis`).
    pub overrides: Vec<String>,
    /// Тело правила.
    pub body: DslRuleBody,
}

/// Альтернативное выполнение и допустимые обоснования (ФЗ-384/653) в AST.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DslAlternatives {
    /// Альтернативные булевы ветки (`A ∨ B ∨ C`).
    pub branches: Vec<DslExpr>,
    /// Допустимые виды обоснований отступления.
    pub allowed_substantiations: Vec<SubstantiationKind>,
}

/// Тело правила в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslRuleBody {
    /// Булево утверждение `assert`.
    Assertion {
        /// Нормируемое выражение `target`.
        target: DslExpr,
        /// Альтернативы и обоснования.
        alternatives: DslAlternatives,
    },
    /// Проверка по таблице `check_table`.
    TableCheck {
        /// Идентификатор таблицы.
        table_id: String,
        /// Аргументы осей.
        args: Vec<DslExpr>,
        /// Оператор сравнения.
        cmp: TableCmpOp,
        /// Проверяемое проектное выражение.
        target_expr: DslExpr,
        /// Альтернативы и обоснования.
        alternatives: DslAlternatives,
    },
    /// Ручная проверка человеком (`HumanRequired`).
    ManualCheck {
        /// Инструкция эксперту на русском языке.
        instruction_ru: String,
        /// Требуемые доказательства/документы.
        required_evidence: Vec<String>,
    },
}
