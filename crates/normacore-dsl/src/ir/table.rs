//! Модель нормативных таблиц `SmartTables v3` с `TableDomain`, 1D/2D интерполяцией и модификаторами.

use normacore_core::{ExactRational, OntologyScope, PhysicalQuantity, PropertyType, UnitOfMeasure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::eval::value::RuntimeValue;
use crate::ir::expr::Expr;
use crate::ir::table_validate::RawSmartTable;
use crate::ir::types::{
    IrValidationError, LiteralValue, MAX_IN_SET_ITEMS, check_limit, validate_ident,
    validate_ontology_scope,
};

/// Режим сопоставления аргумента по одной оси таблицы `SmartTable`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AxisMatchMode {
    /// Точное совпадение значения (`Enum`, `Int`, `Bool`, `Class`/подкласс).
    Exact,
    /// Попадание значения в интервал `[min, max]`.
    Range,
    /// Узлы числовой сетки для точной 1D или 2D интерполяции.
    Interpolate,
}

/// Ориентация диагонали триангуляции для `Interpolate2DSimplicial` (`QF_LRA`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SimplicialDiagonal {
    /// Главная диагональ ячейки `(x0, y0) -- (x1, y1)`.
    Main,
    /// Побочная диагональ ячейки `(x1, y0) -- (x0, y1)`.
    Anti,
}

/// Режим интерполяции таблицы `SmartTable` (идентичен в `Rust VM` и `Z3`, инвариант I9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InterpolationMode {
    /// Без интерполяции (только точные совпадения и диапазоны).
    ExactMatch,
    /// Линейная 1D-интерполяция по указанной оси (`QF_LRA`).
    Interpolate1D {
        /// Индекс интерполируемой оси в `SmartTable.axes`.
        axis: usize,
    },
    /// Кусочно-линейная 2D-интерполяция на триангулированной сетке (`QF_LRA`).
    Interpolate2DSimplicial {
        /// Индекс первой интерполируемой оси (`X`).
        axis_x: usize,
        /// Индекс второй интерполируемой оси (`Y`).
        axis_y: usize,
        /// Ориентация диагонали внутри каждой прямоугольной ячейки сетки.
        diagonal: SimplicialDiagonal,
    },
    /// Билинейная 2D-интерполяция (`QF_NRA`, повышает профиль до `NonlinearBestEffort`).
    Interpolate2DBilinear {
        /// Индекс первой интерполируемой оси (`X`).
        axis_x: usize,
        /// Индекс второй интерполируемой оси (`Y`).
        axis_y: usize,
    },
}

/// Обязательная область определения оси `SmartTable` (отделяет `OutOfDomain` от дыры таблицы).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TableDomain {
    /// Рациональный или физический интервал `[min, max]` (в единице `TableAxis.unit`).
    RationalRange {
        /// Нижняя граница области определения.
        min: ExactRational,
        /// Верхняя граница области определения.
        max: ExactRational,
        /// Включена ли нижняя граница.
        inclusive_min: bool,
        /// Включена ли верхняя граница.
        inclusive_max: bool,
    },
    /// Целочисленный замкнутый интервал `[min, max]`.
    IntRange {
        /// Нижняя граница.
        min: i64,
        /// Верхняя граница.
        max: i64,
    },
    /// Конечный перечень допустимых строковых кодов (`Enum`).
    EnumSet {
        /// Допустимые значения оси.
        values: Vec<String>,
    },
    /// Булева ось (`true` / `false`).
    BoolDomain,
    /// Онтологическая ось классов T-Box (проверяется через `OntologyClosure`).
    Ontology(OntologyScope),
}

impl TableDomain {
    /// Проверяет внутренние инварианты области определения оси.
    pub fn validate(&self, table_id: &str) -> Result<(), IrValidationError> {
        match self {
            Self::RationalRange {
                min,
                max,
                inclusive_min,
                inclusive_max,
            } => {
                if min > max || (min == max && (!*inclusive_min || !*inclusive_max)) {
                    return Err(IrValidationError::InvalidRangeBounds);
                }
            }
            Self::IntRange { min, max } => {
                if min > max {
                    return Err(IrValidationError::InvalidRangeBounds);
                }
            }
            Self::EnumSet { values } if values.is_empty() => {
                return Err(IrValidationError::InvalidTable {
                    table_id: table_id.to_owned(),
                    reason: "домен EnumSet не может быть пустым".to_owned(),
                });
            }
            Self::EnumSet { values } => {
                check_limit("table_enum_set", values.len(), MAX_IN_SET_ITEMS)?;
                for v in values {
                    validate_ident("enum_set.value", v)?;
                }
            }
            Self::Ontology(scope) => {
                if !scope.required_roles.is_empty() || !scope.excluded_roles.is_empty() {
                    return Err(IrValidationError::InvalidTable {
                        table_id: table_id.to_owned(),
                        reason: "Ontology-домен таблицы не поддерживает фильтры ролей (используйте отдельную ось HasRole)".to_owned(),
                    });
                }
                validate_ontology_scope(scope)?;
            }
            Self::BoolDomain => {}
        }
        Ok(())
    }
}

/// Ключ сопоставления ячейки по одной оси таблицы.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AxisKey {
    /// Точное значение (`Enum`, `Int`, `Bool`, узел сетки `Rational`/`Quantity`, `Class`).
    Exact(LiteralValue),
    /// Рациональный/физический интервал (в единице оси `TableAxis.unit`).
    RationalRange {
        /// Нижняя граница ключа.
        min: ExactRational,
        /// Верхняя граница ключа.
        max: ExactRational,
        /// Включена ли нижняя граница.
        inclusive_min: bool,
        /// Включена ли верхняя граница.
        inclusive_max: bool,
    },
    /// Целочисленный замкнутый интервал `[min, max]`.
    IntRange {
        /// Нижняя граница.
        min: i64,
        /// Верхняя граница.
        max: i64,
    },
    /// Онтологическая область классов для `Ontology`-оси.
    OntologyScope(OntologyScope),
}

impl AxisKey {
    /// Возвращает безопасное краткое имя варианта ключа (без дампа пользовательских данных).
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Exact(_) => "Exact",
            Self::RationalRange { .. } => "RationalRange",
            Self::IntRange { .. } => "IntRange",
            Self::OntologyScope(_) => "OntologyScope",
        }
    }

    /// Проверяет локальную корректность ключа оси.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        match self {
            Self::Exact(lit) => lit.validate(),
            Self::RationalRange {
                min,
                max,
                inclusive_min,
                inclusive_max,
            } => {
                if min > max || (min == max && (!*inclusive_min || !*inclusive_max)) {
                    Err(IrValidationError::InvalidRangeBounds)
                } else {
                    Ok(())
                }
            }
            Self::IntRange { min, max } => {
                if min > max {
                    Err(IrValidationError::InvalidRangeBounds)
                } else {
                    Ok(())
                }
            }
            Self::OntologyScope(scope) => {
                if !scope.required_roles.is_empty() || !scope.excluded_roles.is_empty() {
                    return Err(IrValidationError::InvalidScope(
                        "AxisKey::OntologyScope не поддерживает фильтры ролей (используйте отдельную ось HasRole)",
                    ));
                }
                validate_ontology_scope(scope)
            }
        }
    }
}

/// Описание одной входной оси таблицы `SmartTable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableAxis {
    /// Машиночитаемое имя оси (например, `"fire_resistance_degree"`, `"area"`).
    pub name: String,
    /// Обязательная область определения значений оси.
    pub domain: TableDomain,
    /// Режим сопоставления ключа (`Exact`, `Range`, `Interpolate`).
    pub match_mode: AxisMatchMode,
    /// Единица измерения СИ для числовой оси (если применимо).
    pub unit: Option<UnitOfMeasure>,
}

/// Алгебраическое значение ячейки таблицы `SmartTable` (без строковых хаков `"Н.Н."`/`"–"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CellValue {
    /// Конкретное скалярное значение (число, величина СИ, `FireRating`, `Enum` и т.д.).
    Value(LiteralValue),
    /// Допустимый числовой интервал `[min, max]` (в `unit` или `SmartTable.output_unit`).
    Range {
        /// Нижняя граница интервала.
        min: ExactRational,
        /// Верхняя граница интервала.
        max: ExactRational,
        /// Опциональное переопределение единицы СИ.
        unit: Option<UnitOfMeasure>,
    },
    /// Требование не нормируется (`"Н.Н."` в СН/СП — всегда `Compliant`).
    NotRegulated,
    /// Размещение или решение запрещено (`"–"` в СН/СП — `NonCompliant`, если нет альтернатив).
    Prohibited,
    /// Вычисляемая формула в ячейке (например, `"по расчёту"` или линейная зависимость).
    Formula(Expr),
    /// Перекрёстная ссылка на другой пункт нормативного документа (`"см. п. 5.4.2"`).
    CrossRef(String),
}

impl CellValue {
    /// Проверяет инварианты содержимого ячейки.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        match self {
            Self::Value(lit) => lit.validate(),
            Self::Range { min, max, .. } => {
                if min > max {
                    Err(IrValidationError::InvalidRangeBounds)
                } else {
                    Ok(())
                }
            }
            Self::Formula(expr) => expr.validate(),
            Self::CrossRef(clause) => validate_ident("cell.cross_ref", clause),
            Self::NotRegulated | Self::Prohibited => Ok(()),
        }
    }
}

/// Одна строка (ячейка) таблицы `SmartTable` с ключами по всем осям.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableEntry {
    /// Ключи сопоставления (длина строго равна `SmartTable.axes.len()`).
    pub keys: Vec<AxisKey>,
    /// Алгебраическое значение ячейки.
    pub cell: CellValue,
}

/// Направление выбора лучшего модификатора при политике `ModifierPolicy::BestOf`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BonusDirection {
    /// Выбирать максимальное значение (например, наибольшая допустимая площадь пожарного отсека).
    Maximize,
    /// Выбирать минимальное значение (например, наименьший требуемый предел / расстояние).
    Minimize,
}

/// Политика комбинирования одновременно сработавших сносок-модификаторов таблицы.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModifierPolicy {
    /// Все сработавшие модификаторы применяются последовательно в порядке объявления.
    Cumulative,
    /// Каждый сработавший модификатор применяется к базе независимо, выбирается лучший.
    BestOf(BonusDirection),
    /// Применяется только первый сработавший модификатор из списка `modifiers`.
    FirstMatch,
}

/// Операция модификатора-сноски таблицы (например, «увеличить в 2 раза при АУПТ»).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModifierOp {
    /// Умножение числового результата на строго положительный рациональный коэффициент (`k > 0`).
    Scale(ExactRational),
    /// Прибавление рационального смещения (в единице `SmartTable.output_unit` или канонической).
    Add(ExactRational),
    /// Полная замена ячейки таблицы на новое значение `CellValue`.
    OverrideCell(CellValue),
    /// Ограничение числового результата снизу и/или сверху (в `SmartTable.output_unit`).
    Clamp {
        /// Опциональная нижняя граница.
        min: Option<ExactRational>,
        /// Опциональная верхняя граница.
        max: Option<ExactRational>,
    },
}

impl ModifierOp {
    /// Проверяет инварианты операции модификатора.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        match self {
            Self::Scale(k) => {
                if !k.is_positive() {
                    return Err(IrValidationError::NonPositiveModifierScale);
                }
            }
            Self::Add(_) => {}
            Self::OverrideCell(cell) => cell.validate()?,
            Self::Clamp { min, max } => {
                if min.is_none() && max.is_none() {
                    return Err(IrValidationError::EmptyClampBounds);
                }
                if let (Some(lo), Some(hi)) = (min, max)
                    && lo > hi
                {
                    return Err(IrValidationError::InvalidRangeBounds);
                }
            }
        }
        Ok(())
    }
}

/// Первоклассная сноска-модификатор таблицы `SmartTable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableModifier {
    /// Уникальный идентификатор сноски внутри таблицы.
    pub id: String,
    /// Ссылка на текст примечания в нормативном документе.
    pub source_note: String,
    /// Булево условие активации сноски (оценивается в `K_3 + Err`).
    pub when: Expr,
    /// Выполняемая модификация результата ячейки.
    pub op: ModifierOp,
}

/// Нормативная таблица `SmartTables v3` с явным `TableDomain`, интерполяцией и сносками.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawSmartTable")]
pub struct SmartTable {
    /// Уникальный идентификатор таблицы в пакете.
    pub id: String,
    /// Ссылка на номер таблицы в нормативном документе.
    pub source_span: String,
    /// Оси входных параметров таблицы (`1..=MAX_TABLE_AXES`).
    pub axes: Vec<TableAxis>,
    /// Режим интерполяции (единый в VM и `Z3`).
    pub interpolation: InterpolationMode,
    /// Ожидаемый тип результата ячейки.
    pub output_type: PropertyType,
    /// Единица измерения СИ для числовых ячеек и модификаторов `Add`/`Clamp`.
    pub output_unit: Option<UnitOfMeasure>,
    /// Список ячеек таблицы (`<= MAX_TABLE_ENTRIES`).
    pub entries: Vec<TableEntry>,
    /// Политика комбинирования сработавших модификаторов.
    pub modifier_policy: ModifierPolicy,
    /// Список сносок-модификаторов (`<= MAX_MODIFIERS_PER_TABLE`).
    pub modifiers: Vec<TableModifier>,
}

/// Итог вычисления таблицы `SmartTable` (до сравнения в `RuleBody::TableCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableEvalOutcome {
    /// Скалярное вычисленное значение (уже с учётом интерполяции и модификаторов).
    Value(RuntimeValue),
    /// Допустимый диапазон `[min, max]` с опциональной размерностью и единицей СИ.
    Range {
        /// Нижняя граница интервала.
        min: ExactRational,
        /// Верхняя граница интервала.
        max: ExactRational,
        /// Физическая размерность границ (если величина СИ).
        quantity: Option<PhysicalQuantity>,
        /// Единица измерения границ (если величина СИ).
        unit: Option<UnitOfMeasure>,
    },
    /// Ячейка `"Н.Н."` — требование не нормируется.
    NotRegulated,
    /// Ячейка `"–"` — решение запрещено.
    Prohibited,
    /// Аргументы вышли за пределы `TableDomain` (не дыра, а `NotApplicable`).
    OutOfDomain,
    /// Перекрёстная ссылка на другой пункт нормы.
    CrossRef(String),
}
