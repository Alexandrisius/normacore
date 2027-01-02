//! Текстовый язык `Rule DSL` (`.ncdsl`): парсер (`winnow 1.0`), компилятор AST → `Core IR`,
//! канонический форматировщик и детерминированный перевод в контролируемый русский язык (CNL).

pub mod ast;
mod ast_expr;
pub mod cnl;
mod expr_parser;
pub mod formatter;
mod lexer;
pub mod lower;
pub mod parser;
mod units;

use normacore_core::{OntologyClosure, OntologyGraph};
use thiserror::Error;

use crate::ir::limits::{MAX_IDENTIFIER_LEN, sanitize_error_snippet};
use crate::ir::{IrValidationError, RulePackageIr};
use crate::scope::ScopeError;
use crate::typecheck::{PackageTypeReport, TypeError, typecheck_package};

pub use ast::{
    DslAlternatives, DslAxis, DslAxisKey, DslCell, DslChapter, DslClause, DslDerived, DslDocument,
    DslDocumentScope, DslDomain, DslEntry, DslExpr, DslLit, DslModifier, DslModifierOp,
    DslOntologyScope, DslOutputType, DslPackage, DslPartialScope, DslRule, DslRuleBody, DslTable,
};
pub use cnl::{expr_to_cnl_ru, rule_to_cnl_ru, to_cnl_ru};
pub use formatter::format_dsl;
pub use lower::lower_package;
pub use parser::parse_dsl;

/// Ошибка разбора, резолвинга онтологии или компиляции текстового `Rule DSL` → `Core IR`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SyntaxError {
    /// Превышен максимальный размер исходного текста `MAX_SOURCE_BYTES` (2 MiB).
    #[error("размер исходного текста DSL ({actual} байт) превышает лимит {max} байт")]
    SourceTooLarge {
        /// Фактический размер входа в байтах.
        actual: usize,
        /// Максимально допустимый размер.
        max: usize,
    },
    /// Синтаксическая ошибка разбора `winnow` с позицией `(line, col)` и безопасным фрагментом.
    #[error("синтаксическая ошибка DSL ({line}:{col}): {message} (возле `{snippet}`)")]
    Parse {
        /// Номер строки (1-индексированный).
        line: usize,
        /// Номер столбца в символах (1-индексированный).
        col: usize,
        /// Описание ошибки на русском языке.
        message: String,
        /// Санитизированный фрагмент текста около ошибки.
        snippet: String,
    },
    /// Превышена максимальная глубина вложенности выражения `MAX_EXPR_DEPTH`.
    #[error("превышена максимальная глубина вложенности выражения ({max})")]
    ExprDepthExceeded {
        /// Предельно допустимая глубина.
        max: usize,
    },
    /// Превышено максимальное число узлов выражения `MAX_EXPR_NODES`.
    #[error("превышено максимальное число узлов выражения ({max})")]
    ExprNodesExceeded {
        /// Предельно допустимое число узлов.
        max: usize,
    },
    /// Неизвестный код класса в `OntologyGraph`.
    #[error("неизвестный код класса онтологии `{0}`")]
    UnknownClass(String),
    /// Неизвестный код роли в `OntologyGraph`.
    #[error("неизвестный код нормативной роли `{0}`")]
    UnknownRole(String),
    /// Неизвестный код свойства в `OntologyGraph`.
    #[error("неизвестный код свойства онтологии `{0}`")]
    UnknownProperty(String),
    /// Неизвестный код связи в `OntologyGraph`.
    #[error("неизвестный код связи онтологии `{0}`")]
    UnknownRelation(String),
    /// Некорректная семантика конструкции DSL (например, дублирующееся поле или неверный тип).
    #[error("семантическая ошибка DSL: {0}")]
    InvalidConstruct(String),
    /// Ошибка слияния `Scope Inheritance` или стратификации `DerivedProperties`.
    #[error("ошибка области применения / стратификации: {0}")]
    Scope(#[from] ScopeError),
    /// Ошибка структурной валидации `Core IR`.
    #[error("ошибка валидации Core IR: {0}")]
    Ir(#[from] IrValidationError),
    /// Ошибки статической типизации `typecheck_package`.
    #[error("ошибки статической типизации пакета ({} шт.)", .0.len())]
    TypeCheck(Vec<TypeError>),
}

impl SyntaxError {
    /// Санитизирует идентификатор при конструировании диагностической ошибки.
    #[must_use]
    pub(crate) fn san(raw: &str) -> String {
        sanitize_error_snippet(raw, MAX_IDENTIFIER_LEN)
    }
}

/// Полный конвейер компиляции текстового `Rule DSL` → AST → `RulePackageIr` + `typecheck_package`.
///
/// Выполняет Fail-Closed разбор, резолвинг кодов онтологии, 4-уровневое наследование
/// `Scope Inheritance`, извлечение `RuleSelector`, стратификацию `DerivedProperties`,
/// вывод `DecidabilityProfile` и полную проверку типов и размерностей СИ.
pub fn compile_dsl(
    source: &str,
    graph: &OntologyGraph,
    closure: &OntologyClosure,
) -> Result<(RulePackageIr, PackageTypeReport), SyntaxError> {
    let ast = parse_dsl(source)?;
    let pkg = lower_package(&ast, graph, closure)?;
    let report = typecheck_package(&pkg, graph, closure).map_err(SyntaxError::TypeCheck)?;
    Ok((pkg, report))
}
