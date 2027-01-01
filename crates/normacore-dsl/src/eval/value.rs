//! Значения рантайма `RuntimeValue`, 3-значный `EvalVal<T>` и алгебра `K_3 + Err`.

use normacore_core::{
    ClassId, ExactRational, FireResistanceRating, MathError, NormDate, PhysicalQuantity,
    RelationId, UnitError, UnitOfMeasure, convert_exact,
};
use thiserror::Error;

use crate::ir::LiteralValue;

/// Ошибка вычисления выражения `Core IR` или таблицы `SmartTable` (Fail-Closed → `Indeterminate`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EvalError {
    /// Деление на ноль.
    #[error("деление на ноль")]
    DivisionByZero,
    /// Переполнение 64-битной знаковой целой арифметики (`i64`).
    #[error("переполнение 64-битной целой арифметики")]
    IntOverflow,
    /// Ошибка точной рациональной математики `ExactRational`.
    #[error("ошибка точной рациональной арифметики: {0}")]
    Math(#[from] MathError),
    /// Ошибка конвертации или несовместимости единиц СИ.
    #[error("ошибка единиц измерения СИ: {0}")]
    Unit(#[from] UnitError),
    /// Несовместимые типы операндов в рантайме.
    #[error("несовместимые типы операндов в операции {op}: {details}")]
    TypeMismatch {
        /// Имя операции.
        op: &'static str,
        /// Описание несоответствия.
        details: String,
    },
    /// Таблица `SmartTable` не найдена в контексте.
    #[error("таблица SmartTable `{0}` не найдена")]
    UnknownTable(String),
    /// Число переданных аргументов не совпадает с числом осей таблицы.
    #[error(
        "неверное число аргументов таблицы `{table_id}`: ожидалось {expected}, получено {actual}"
    )]
    WrongTableArity {
        /// Идентификатор таблицы.
        table_id: String,
        /// Ожидаемое число осей.
        expected: usize,
        /// Фактическое число аргументов.
        actual: usize,
    },
    /// Дыра внутри `TableDomain` (нет подходящей ячейки или узлов интерполяции).
    #[error("дыра в таблице SmartTable `{0}` внутри области определения")]
    TableGap(String),
    /// Неоднозначное перекрытие ячеек `SmartTable` для одних и тех же аргументов.
    #[error("перекрытие нескольких ячеек в таблице SmartTable `{0}`")]
    TableOverlap(String),
    /// Попытка интерполяции по нечисловой ячейке (`Prohibited`/`NotRegulated`/`Range`/`FireRating`).
    #[error("невозможна интерполяция по нечисловой ячейке таблицы `{0}`")]
    NonNumericInterpolation(String),
    /// `Expr::TableLookup` получил нескалярный исход (`NotRegulated`/`Prohibited`/`Range`/`OutOfDomain`/`CrossRef`).
    #[error("TableLookup в таблице `{0}` вернул нескалярный результат")]
    NonScalarTableLookup(String),
    /// Модификатор `Scale`/`Add`/`Clamp` неприменим к текущей ячейке таблицы.
    #[error("модификатор `{modifier_id}` неприменим к нечисловой ячейке таблицы `{table_id}`")]
    InvalidModifierForCell {
        /// Идентификатор таблицы.
        table_id: String,
        /// Идентификатор модификатора.
        modifier_id: String,
    },
    /// После применения `Clamp` к диапазону получился пустой интервал (`min > max`).
    #[error("модификатор Clamp в таблице `{0}` привёл к пустому диапазону")]
    EmptyClampedRange(String),
    /// В режиме `ModifierPolicy::BestOf` один из сработавших модификаторов вернул нечисловое значение.
    #[error("в режиме BestOf таблицы `{0}` сработал несравнимый нечисловой модификатор")]
    IncomparableBestOfModifier(String),
    /// Для `Ontology`-оси таблицы не предоставлено замыкание `OntologyClosure`.
    #[error("отсутствует OntologyClosure для вычисления онтологической оси таблицы `{0}`")]
    MissingOntologyClosure(String),
    /// Превышена максимальная глубина вычисления формул или перекрёстных ссылок `CrossRef`.
    #[error("превышена максимальная глубина вложенности вычисления ({max})")]
    MaxDepthExceeded {
        /// Предельно допустимая глубина.
        max: usize,
    },
    /// Несвязанная переменная в `Expr::VarProp`.
    #[error("несвязанная переменная `{0}` в выражении VarProp")]
    UnboundVariable(String),
    /// Связь в `Expr::RelatedProp` вернула более одной сущности (нарушение кардинальности ≤ 1).
    #[error("неоднозначная связь {relation:?} в RelatedProp: получено {count} сущностей")]
    AmbiguousRelatedEntity {
        /// Идентификатор связи.
        relation: RelationId,
        /// Количество связанных сущностей.
        count: usize,
    },
    /// Округление температуры в Кельвинах без явной целевой единицы (`Celsius`/`Fahrenheit`).
    #[error("округление абсолютной температуры требует явной шкалы (Celsius или Fahrenheit)")]
    TemperatureRoundRequiresUnit,
    /// Операция запрещена для аффинной шкалы температур.
    #[error("операция {0} запрещена для аффинной температуры")]
    InvalidTemperatureOp(&'static str),
    /// Группировка `group_by` применена к нелогическому агрегату.
    #[error("group_by поддерживается только для логических агрегатов All и Any")]
    InvalidGroupByAggregate,
    /// Внешний провайдер (3D-геометрия / оракул / cross-ref) вернул Fail-Closed ошибку.
    #[error("внешняя ошибка вычисления (Fail-Closed): {0}")]
    External(String),
}

/// Трёхзначный результат вычисления выражения `Core IR`: `Ok(T) | Missing | Err(EvalError)`.
///
/// Обеспечивает семантику Kleene `K_3 + Err`, идентичную `Rust VM` и `Z3` (`DRT-Full`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalVal<T> {
    /// Точное вычисленное значение.
    Ok(T),
    /// Отсутствуют входные данные (атрибут или связь не заполнены в BIM-модели).
    Missing,
    /// Ошибка вычисления, несовместимые типы или повреждённая геометрия (`Fail-Closed`).
    Err(EvalError),
}

impl<T> EvalVal<T> {
    /// Возвращает `true`, если результат — `EvalVal::Ok`.
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    /// Возвращает `true`, если результат — `EvalVal::Missing`.
    #[must_use]
    pub const fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    /// Возвращает `true`, если результат — `EvalVal::Err`.
    #[must_use]
    pub const fn is_err(&self) -> bool {
        matches!(self, Self::Err(_))
    }

    /// Применяет функцию преобразования к значению внутри `EvalVal::Ok`.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> EvalVal<U> {
        match self {
            Self::Ok(v) => EvalVal::Ok(f(v)),
            Self::Missing => EvalVal::Missing,
            Self::Err(e) => EvalVal::Err(e),
        }
    }
}

/// Типизированное скалярное значение рантайма `Core IR` (строго без `f64`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RuntimeValue {
    /// Безразмерное точное рациональное число.
    Rational(ExactRational),
    /// Физическая величина с размерностью СИ и единицей измерения.
    Quantity {
        /// Точное рациональное значение в единице `unit`.
        value: ExactRational,
        /// Физическая размерность величины.
        quantity: PhysicalQuantity,
        /// Единица измерения значения.
        unit: UnitOfMeasure,
    },
    /// Точное 64-битное целое число (для счётчиков, этажей и т.п.).
    Int(i64),
    /// Логическое значение.
    Bool(bool),
    /// Строковое значение.
    String(String),
    /// Код значения перечисления.
    Enum(String),
    /// Календарная дата (`NormDate`).
    Date(NormDate),
    /// Композитный предел огнестойкости конструкции (`R/E/I/W/S`).
    FireRating(FireResistanceRating),
    /// Идентификатор класса T-Box (для `Ontology`-осей `SmartTables`).
    Class(ClassId),
}

impl RuntimeValue {
    /// Конвертирует константный `LiteralValue` в значение рантайма `RuntimeValue`.
    #[must_use]
    pub fn from_literal(lit: &LiteralValue) -> Self {
        match lit {
            LiteralValue::Rational(v) => Self::Rational(v.clone()),
            LiteralValue::Quantity {
                value,
                quantity,
                unit,
            } => Self::Quantity {
                value: value.clone(),
                quantity: *quantity,
                unit: *unit,
            },
            LiteralValue::Int(v) => Self::Int(*v),
            LiteralValue::Bool(v) => Self::Bool(*v),
            LiteralValue::String(s) => Self::String(s.clone()),
            LiteralValue::Enum(s) => Self::Enum(s.clone()),
            LiteralValue::Date(d) => Self::Date(*d),
            LiteralValue::FireRating(f) => Self::FireRating(*f),
            LiteralValue::Class(c) => Self::Class(*c),
        }
    }

    /// Создаёт значение `Quantity` с размерностью, автоматически выведенной из `unit`.
    #[must_use]
    pub const fn quantity(value: ExactRational, unit: UnitOfMeasure) -> Self {
        Self::Quantity {
            value,
            quantity: unit.quantity(),
            unit,
        }
    }

    /// Переводит `Quantity` в указанную целевую единицу СИ (или возвращает `EvalError::Unit`).
    pub fn convert_to_unit(&self, target: UnitOfMeasure) -> Result<ExactRational, EvalError> {
        match self {
            Self::Quantity { value, unit, .. } => Ok(convert_exact(value, *unit, target)?),
            Self::Rational(v) if target.quantity() == PhysicalQuantity::Dimensionless => {
                convert_exact(v, UnitOfMeasure::Ratio, target).map_err(EvalError::Unit)
            }
            Self::Int(n)
                if matches!(
                    target.quantity(),
                    PhysicalQuantity::Dimensionless | PhysicalQuantity::Count
                ) =>
            {
                let r = ExactRational::from_i128(i128::from(*n));
                let from = if target.quantity() == PhysicalQuantity::Count {
                    UnitOfMeasure::Piece
                } else {
                    UnitOfMeasure::Ratio
                };
                convert_exact(&r, from, target).map_err(EvalError::Unit)
            }
            other => Err(EvalError::TypeMismatch {
                op: "convert_to_unit",
                details: format!("ожидалась физическая величина, получено {other:?}"),
            }),
        }
    }

    /// Возвращает булево значение или `EvalError::TypeMismatch`.
    pub fn as_bool(&self, op: &'static str) -> Result<bool, EvalError> {
        match self {
            Self::Bool(b) => Ok(*b),
            other => Err(EvalError::TypeMismatch {
                op,
                details: format!("ожидалось Bool, получено {other:?}"),
            }),
        }
    }
}

/// Логическое отрицание в алгебре `K_3 + Err`.
#[must_use]
pub fn eval_not(v: EvalVal<bool>) -> EvalVal<bool> {
    match v {
        EvalVal::Ok(b) => EvalVal::Ok(!b),
        EvalVal::Missing => EvalVal::Missing,
        EvalVal::Err(e) => EvalVal::Err(e),
    }
}

/// Конъюнкция в алгебре `K_3 + Err` (`Err` строго доминирует; левый `Err` побеждает правый).
///
/// Без `Err` соблюдается чистый Kleene `K_3`: `false && Missing == false`.
#[must_use]
pub fn eval_and(left: EvalVal<bool>, right: EvalVal<bool>) -> EvalVal<bool> {
    match (left, right) {
        (EvalVal::Err(e), _) | (_, EvalVal::Err(e)) => EvalVal::Err(e),
        (EvalVal::Ok(false), _) | (_, EvalVal::Ok(false)) => EvalVal::Ok(false),
        (EvalVal::Ok(true), EvalVal::Ok(true)) => EvalVal::Ok(true),
        (EvalVal::Missing, _) | (_, EvalVal::Missing) => EvalVal::Missing,
    }
}

/// Дизъюнкция в алгебре `K_3 + Err` (`Err` строго доминирует; левый `Err` побеждает правый).
///
/// Без `Err` соблюдается чистый Kleene `K_3`: `true || Missing == true`.
#[must_use]
pub fn eval_or(left: EvalVal<bool>, right: EvalVal<bool>) -> EvalVal<bool> {
    match (left, right) {
        (EvalVal::Err(e), _) | (_, EvalVal::Err(e)) => EvalVal::Err(e),
        (EvalVal::Ok(true), _) | (_, EvalVal::Ok(true)) => EvalVal::Ok(true),
        (EvalVal::Ok(false), EvalVal::Ok(false)) => EvalVal::Ok(false),
        (EvalVal::Missing, _) | (_, EvalVal::Missing) => EvalVal::Missing,
    }
}

/// Импликация `a -> b`, определённая строго как `eval_or(eval_not(a), b)`.
#[must_use]
pub fn eval_implies(left: EvalVal<bool>, right: EvalVal<bool>) -> EvalVal<bool> {
    eval_or(eval_not(left), right)
}
