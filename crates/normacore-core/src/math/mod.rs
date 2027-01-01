//! Точная рациональная арифметика (`ExactRational == Z3 Real`), явное округление (`RoundMode`)
//! и компактное хранение для Sparse Typed CSC (`ScaledI64`, `ColumnScale`).

pub mod codec;
mod ops;
pub mod rational;
pub mod rounding;
pub mod scaled;

pub use rational::ExactRational;
pub use rounding::RoundMode;
pub use scaled::{ColumnScale, ScaledColumnValue, ScaledI64};
use thiserror::Error;

/// Ошибки точной арифметики, округления, разбора и упаковки CSC.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MathError {
    /// Деление на ноль (включая создание дроби с нулевым знаменателем).
    #[error("деление на ноль запрещено в точной арифметике")]
    DivisionByZero,
    /// Передан неположительный шаг округления (`step <= 0`).
    #[error("шаг округления должен быть строго положительным")]
    NonPositiveRoundStep,
    /// Масштаб колонки CSC вышел за допустимый диапазон `[-18..=18]`.
    #[error("масштаб колонки CSC {0} выходит за допустимый диапазон -18..=18")]
    InvalidColumnScale(i8),
    /// Переполнение `i64` при упаковке в `ScaledI64`.
    #[error("число переполняет диапазон i64 при заданном масштабе")]
    ScaledOverflow,
    /// Число не представимо точно в заданном десятичном масштабе без округления.
    #[error("дробь не представима точно при данном масштабе без округления")]
    InexactScaling,
    /// Ошибка разбора строкового представления рационального или десятичного числа.
    #[error("некорректная запись рационального числа `{0}`")]
    InvalidNumberFormat(String),
    /// Превышен безопасный лимит длины строки или числа цифр (защита от `DoS`).
    #[error("длина записи числа ({len}) превышает допустимый предел ({max})")]
    InputTooLong {
        /// Фактическая длина в байтах или цифрах.
        len: usize,
        /// Предельно допустимое значение.
        max: usize,
    },
    /// Слишком большая экспонента в научной нотации (защита от OOM).
    #[error("экспонента `{0}` превышает допустимый предел ±1000")]
    ExponentOutOfRange(i32),
}
