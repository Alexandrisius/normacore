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
    /// Превышен суммарный бюджет шагов вычисления (защита от экспоненциального DAG CPU `DoS`).
    #[error("превышен бюджет шагов вычисления (лимит {limit})")]
    EvalBudgetExceeded {
        /// Максимальное число шагов в бюджете.
        limit: usize,
    },
    /// Коэффициент масштабирования `Scale` в рантайме оказался неположительным (`Fail-Closed`).
    #[error("коэффициент модификатора Scale обязан быть строго положительным")]
    NonPositiveScale,
    /// Некорректные границы интервала (`min > max`) в рантайме (`Fail-Closed`).
    #[error("некорректные границы диапазона в рантайме (min > max)")]
    InvalidRangeBounds,
    /// Превышена максимальная битовая длина `BigRational` в модификаторе таблицы (защита от `DoS`).
    #[error("превышен лимит битности рационального числа ({max_bits} бит)")]
    RationalBitLimitExceeded {
        /// Верхняя граница битности числителя/знаменателя.
        max_bits: u64,
    },
    /// Онтологическая ось таблицы содержит непустые фильтры ролей (`Fail-Closed`).
    #[error(
        "онтологическая ось таблицы `{0}` не поддерживает фильтры ролей (используйте отдельную ось HasRole)"
    )]
    OntologyAxisRolesUnsupported(String),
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

/// Глобальный бюджет шагов вычисления выражения или цепочки `SmartTable` (защита от DAG `DoS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvalBudget {
    /// Исходный лимит шагов для диагностики при исчерпании.
    limit: usize,
    /// Оставшееся число доступных шагов.
    remaining: usize,
}

impl EvalBudget {
    /// Создаёт бюджет с заданным максимальным числом шагов вычисления.
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            remaining: limit,
        }
    }

    /// Возвращает оставшееся число шагов в бюджете.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.remaining
    }

    /// Списывает 1 шаг из бюджета или возвращает `EvalError::EvalBudgetExceeded`.
    pub fn consume(&mut self) -> Result<(), EvalError> {
        self.consume_units(1)
    }

    /// Списывает `units` шагов из бюджета (для пропорционального учёта обхода записей таблиц).
    pub fn consume_units(&mut self, units: usize) -> Result<(), EvalError> {
        if let Some(next) = self.remaining.checked_sub(units) {
            self.remaining = next;
            Ok(())
        } else {
            self.remaining = 0;
            Err(EvalError::EvalBudgetExceeded { limit: self.limit })
        }
    }
}

impl Default for EvalBudget {
    fn default() -> Self {
        Self::new(crate::ir::MAX_EVAL_STEPS)
    }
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

    /// Возвращает безопасное краткое имя типа значения (без сырого дампа пользовательских данных).
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Rational(_) => "Rational",
            Self::Quantity { .. } => "Quantity",
            Self::Int(_) => "Int",
            Self::Bool(_) => "Bool",
            Self::String(_) => "String",
            Self::Enum(_) => "Enum",
            Self::Date(_) => "Date",
            Self::FireRating(_) => "FireRating",
            Self::Class(_) => "Class",
        }
    }

    /// Переводит `Quantity` в указанную целевую единицу СИ (Fail-Closed проверка пары `(quantity, unit)`).
    pub fn convert_to_unit(&self, target: UnitOfMeasure) -> Result<ExactRational, EvalError> {
        match self {
            Self::Quantity {
                value,
                quantity,
                unit,
            } => {
                if !unit.is_compatible_with(*quantity) {
                    return Err(EvalError::Unit(UnitError::IncompatibleQuantities {
                        from: *quantity,
                        to: unit.quantity(),
                    }));
                }
                if !target.is_compatible_with(*quantity) {
                    return Err(EvalError::Unit(UnitError::IncompatibleQuantities {
                        from: *quantity,
                        to: target.quantity(),
                    }));
                }
                Ok(convert_exact(value, *unit, target)?)
            }
            Self::Rational(v)
                if matches!(
                    target.quantity(),
                    PhysicalQuantity::Dimensionless
                        | PhysicalQuantity::Slope
                        | PhysicalQuantity::Count
                ) =>
            {
                let from = if target.quantity() == PhysicalQuantity::Count {
                    UnitOfMeasure::Piece
                } else {
                    UnitOfMeasure::Ratio
                };
                convert_exact(v, from, target).map_err(EvalError::Unit)
            }
            Self::Int(n)
                if matches!(
                    target.quantity(),
                    PhysicalQuantity::Dimensionless
                        | PhysicalQuantity::Slope
                        | PhysicalQuantity::Count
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
                details: format!(
                    "ожидалась физическая величина, получено {}",
                    other.kind_name()
                ),
            }),
        }
    }

    /// Возвращает булево значение или `EvalError::TypeMismatch`.
    pub fn as_bool(&self, op: &'static str) -> Result<bool, EvalError> {
        match self {
            Self::Bool(b) => Ok(*b),
            other => Err(EvalError::TypeMismatch {
                op,
                details: format!("ожидалось Bool, получено {}", other.kind_name()),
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
