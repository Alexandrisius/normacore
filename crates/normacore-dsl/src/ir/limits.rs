//! Лимиты `DoS`, ошибки валидации `IrValidationError` и общие защитные проверки `Core IR`.

use normacore_core::{OntologyScope, PhysicalQuantity, UnitOfMeasure};
use thiserror::Error;

/// Текущая версия схемы `Core IR` (`contracts/core-ir.schema.json`).
pub const CORE_IR_SCHEMA_VERSION: u32 = 1;
/// Максимальная глубина вложенности выражения `Expr` (защита от переполнения стека).
pub const MAX_EXPR_DEPTH: usize = 64;
/// Максимальное число узлов в одном дереве выражения `Expr`.
pub const MAX_EXPR_NODES: usize = 4_096;
/// Максимальное число осей одной таблицы `SmartTable`.
pub const MAX_TABLE_AXES: usize = 8;
/// Максимальное число записей в одной таблице `SmartTable`.
pub const MAX_TABLE_ENTRIES: usize = 100_000;
/// Максимальное число модификаторов (сносок) на одну таблицу `SmartTable`.
pub const MAX_MODIFIERS_PER_TABLE: usize = 256;
/// Максимальное число таблиц в одном пакете `RulePackageIr`.
pub const MAX_TABLES_PER_PKG: usize = 1_000;
/// Максимальное число правил в одном пакете `RulePackageIr`.
pub const MAX_RULES_PER_PKG: usize = 10_000;
/// Максимальное число производных свойств `DerivedProperties` в одном пакете.
pub const MAX_DERIVED_PER_PKG: usize = 2_000;
/// Максимальное число слоёв стратификации `DerivedProperties`.
pub const MAX_DERIVED_LAYERS: u16 = 64;
/// Максимальная глубина цепочки перекрёстных ссылок `CellValue::CrossRef`.
pub const MAX_CROSS_REF_DEPTH: usize = 8;
/// Максимальный размер исходного текста правила `Rule DSL` или `JSON` в байтах (`2 MiB`).
pub const MAX_SOURCE_BYTES: usize = 2_097_152;
/// Максимальное число элементов в множестве `Expr::InSet`, `PropIn`, `EnumSet` и `ScalarEnum`.
pub const MAX_IN_SET_ITEMS: usize = 1_024;
/// Максимальное число альтернативных веток `AlternativeCompliance.branches` в одном правиле.
pub const MAX_ALTERNATIVE_BRANCHES: usize = 64;
/// Максимальное число предикатов `RuleSelector.context_predicates` в одном правиле.
pub const MAX_SELECTOR_PREDICATES: usize = 128;
/// Максимальное число классов/ролей в одном списке `OntologyScope`.
pub const MAX_SCOPE_ITEMS: usize = 512;
/// Максимальное число параметров одного вызова `Expr::SpatialCall`.
pub const MAX_SPATIAL_PARAMS: usize = 32;
/// Максимальное число элементов в мета-списках (`overrides`, `references`, `depends_on`, `required_evidence`).
pub const MAX_META_LIST_ITEMS: usize = 256;
/// Стандартный бюджет шагов вычисления для защиты от экспоненциального DAG CPU `DoS`.
pub const MAX_EVAL_STEPS: usize = 65_536;
/// Максимальная длина строкового идентификатора/имени в байтах (защита от log flooding).
pub const MAX_IDENTIFIER_LEN: usize = 256;
/// Максимальная длина текстовых полей (`source_span`, `source_note`, `LiteralValue::String`).
pub const MAX_TEXT_FIELD_LEN: usize = 512;
/// Максимальная битовая длина числителя/знаменателя `BigRational` в таблицах и интерполяции.
pub const MAX_MODIFIER_RATIONAL_BITS: u64 = 16_384;

/// Ошибка структурной валидации `Core IR` при десериализации или проверке инвариантов.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IrValidationError {
    /// Неподдерживаемая версия схемы `Core IR`.
    #[error("неподдерживаемая версия схемы Core IR: {found}, ожидается {expected}")]
    UnsupportedSchemaVersion {
        /// Обнаруженная версия.
        found: u32,
        /// Ожидаемая версия.
        expected: u32,
    },
    /// Превышена максимальная глубина вложенности выражения.
    #[error("превышена максимальная глубина выражения ({max})")]
    ExprDepthExceeded {
        /// Предельно допустимая глубина.
        max: usize,
    },
    /// Превышено максимальное число узлов в выражении.
    #[error("превышено максимальное число узлов выражения ({max})")]
    ExprNodesExceeded {
        /// Предельно допустимое число узлов.
        max: usize,
    },
    /// Шаг округления `Round` не является строго положительным.
    #[error("шаг округления Round обязан быть строго положительным")]
    NonPositiveRoundStep,
    /// Превышен лимит элементов в коллекции `Core IR`.
    #[error("превышен лимит коллекции {kind}: {actual} > {max}")]
    CollectionLimitExceeded {
        /// Имя ограниченной коллекции.
        kind: &'static str,
        /// Фактическое число элементов.
        actual: usize,
        /// Максимально допустимое число.
        max: usize,
    },
    /// Нарушен инвариант границ диапазона (`min > max`).
    #[error("некорректный диапазон: нижняя граница больше верхней")]
    InvalidRangeBounds,
    /// Модификатор `Scale` имеет неположительный коэффициент.
    #[error("коэффициент модификатора Scale обязан быть строго положительным")]
    NonPositiveModifierScale,
    /// Модификатор `Clamp` не задаёт ни одной границы (`min` и `max` оба `None`).
    #[error("модификатор Clamp обязан задавать хотя бы одну границу (min или max)")]
    EmptyClampBounds,
    /// Некорректное описание таблицы `SmartTable`.
    #[error("некорректная структура SmartTable `{table_id}`: {reason}")]
    InvalidTable {
        /// Идентификатор таблицы.
        table_id: String,
        /// Причина ошибки.
        reason: String,
    },
    /// Некорректное значение единицы измерения в литерале `Quantity` или таблице.
    #[error("единица измерения {unit:?} несовместима с размерностью {quantity:?}")]
    IncompatibleLiteralUnit {
        /// Размерность.
        quantity: PhysicalQuantity,
        /// Единица измерения.
        unit: UnitOfMeasure,
    },
    /// Дублирующийся идентификатор в пакете `RulePackageIr`.
    #[error("дублирующийся идентификатор {kind}: `{id}`")]
    DuplicateId {
        /// Категория сущности (`rule`, `table`, `derived_property`, `table_modifier`).
        kind: &'static str,
        /// Повторяющийся идентификатор.
        id: String,
    },
    /// Некорректный идентификатор (пустой, длиннее `MAX_IDENTIFIER_LEN` или с управляющими символами).
    #[error("некорректный идентификатор {kind}")]
    InvalidIdentifier {
        /// Имя поля идентификатора.
        kind: &'static str,
    },
    /// Недопустимый номер слоя `DerivedPropertyDef` (разрешены строго `1..=MAX_DERIVED_LAYERS`).
    #[error("недопустимый слой производного свойства {layer} (ожидается 1..={max})")]
    InvalidDerivedLayer {
        /// Заданный номер слоя.
        layer: u16,
        /// Верхняя граница слоя.
        max: u16,
    },
    /// Структурная ошибка узла выражения `Expr`.
    #[error("некорректное выражение Core IR: {0}")]
    InvalidExpr(&'static str),
    /// Структурная ошибка области применимости или селектора правила.
    #[error("некорректная область применимости / селектор: {0}")]
    InvalidScope(&'static str),
    /// Входной `JSON`-буфер превышает лимит `MAX_SOURCE_BYTES`.
    #[error("размер входного документа ({actual} байт) превышает лимит {max} байт")]
    SourceTooLarge {
        /// Фактический размер в байтах.
        actual: usize,
        /// Предельно допустимый размер.
        max: usize,
    },
    /// Ошибка разбора `JSON` при ограниченной десериализации пакета (усечена и санитизирована).
    #[error("ошибка разбора JSON Core IR: {0}")]
    JsonParse(String),
}

/// Проверяет, что длина коллекции `actual` не превышает верхний предел `max`.
pub(crate) const fn check_limit(
    kind: &'static str,
    actual: usize,
    max: usize,
) -> Result<(), IrValidationError> {
    if actual > max {
        Err(IrValidationError::CollectionLimitExceeded { kind, actual, max })
    } else {
        Ok(())
    }
}

/// Проверяет идентификатор: непустой, `<= MAX_IDENTIFIER_LEN` байт и без управляющих символов.
pub(crate) fn validate_ident(kind: &'static str, value: &str) -> Result<(), IrValidationError> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_LEN
        || value.trim().is_empty()
        || value.chars().any(char::is_control)
    {
        Err(IrValidationError::InvalidIdentifier { kind })
    } else {
        Ok(())
    }
}

/// Проверяет текстовое поле: длина `<= MAX_TEXT_FIELD_LEN` байт и без управляющих символов.
pub(crate) fn validate_text(kind: &'static str, value: &str) -> Result<(), IrValidationError> {
    if value.len() > MAX_TEXT_FIELD_LEN || value.chars().any(char::is_control) {
        Err(IrValidationError::InvalidIdentifier { kind })
    } else {
        Ok(())
    }
}

/// Десериализует `T` из `JSON`-байтов с Fail-Closed лимитом `MAX_SOURCE_BYTES` и санитизацией.
pub(crate) fn parse_json_bounded<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, IrValidationError> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(IrValidationError::SourceTooLarge {
            actual: bytes.len(),
            max: MAX_SOURCE_BYTES,
        });
    }
    serde_json::from_slice(bytes).map_err(|e| {
        IrValidationError::JsonParse(sanitize_error_snippet(&e.to_string(), MAX_IDENTIFIER_LEN))
    })
}

/// Усекает и санитизирует строку внешней ошибки (защита от log flooding и CRLF injection).
pub(crate) fn sanitize_error_snippet(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > max_bytes {
            break;
        }
        out.push(safe);
    }
    out
}

/// Проверяет лимиты списков `OntologyScope` (защита от `DoS`).
pub(crate) fn validate_ontology_scope(scope: &OntologyScope) -> Result<(), IrValidationError> {
    check_limit(
        "scope.include_classes",
        scope.include_classes.len(),
        MAX_SCOPE_ITEMS,
    )?;
    check_limit(
        "scope.exclude_classes",
        scope.exclude_classes.len(),
        MAX_SCOPE_ITEMS,
    )?;
    check_limit(
        "scope.required_roles",
        scope.required_roles.len(),
        MAX_SCOPE_ITEMS,
    )?;
    check_limit(
        "scope.excluded_roles",
        scope.excluded_roles.len(),
        MAX_SCOPE_ITEMS,
    )
}
