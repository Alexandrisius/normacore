//! Календарная дата нормативного документа без зависимости на `chrono`.

use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// Максимальная длина фрагмента сырого ввода в сообщении об ошибке (защита логов).
const MAX_ERROR_SNIPPET_BYTES: usize = 64;

/// Ошибка создания или разбора календарной даты нормы.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DateError {
    /// Недопустимое значение года (допустим диапазон `1900..=2999`).
    #[error("недопустимый год нормативной даты: {0} (ожидается 1900..=2999)")]
    InvalidYear(u16),
    /// Недопустимое значение месяца (`1..=12`).
    #[error("недопустимый месяц нормативной даты: {0} (ожидается 1..=12)")]
    InvalidMonth(u8),
    /// Недопустимый день для указанного месяца и года.
    #[error("недопустимый день {day} для {year:04}-{month:02}")]
    InvalidDay {
        /// Год.
        year: u16,
        /// Месяц.
        month: u8,
        /// Переданный день.
        day: u8,
    },
    /// Некорректный строковый формат (ожидается `YYYY-MM-DD`).
    #[error("некорректный формат даты `{0}` (ожидается YYYY-MM-DD)")]
    InvalidFormat(String),
}

/// Валидированная календарная дата вступления или отмены ТНПА (`YYYY-MM-DD`).
///
/// Используется вместо `chrono::NaiveDate` ради нулевого дерева зависимостей и отсутствия CVE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NormDate {
    /// Календарный год (`1900..=2999`).
    year: u16,
    /// Номер месяца (`1..=12`).
    month: u8,
    /// День месяца (`1..=days_in_month`).
    day: u8,
}

impl NormDate {
    /// Создаёт валидированную дату с проверкой високосного года и числа дней в месяце.
    pub fn new(year: u16, month: u8, day: u8) -> Result<Self, DateError> {
        if !(1900..=2999).contains(&year) {
            return Err(DateError::InvalidYear(year));
        }
        if !(1..=12).contains(&month) {
            return Err(DateError::InvalidMonth(month));
        }
        let max_day = days_in_month(year, month);
        if day == 0 || day > max_day {
            return Err(DateError::InvalidDay { year, month, day });
        }
        Ok(Self { year, month, day })
    }

    /// Разбирает дату из строго канонической строки формата `YYYY-MM-DD` (только ASCII-цифры).
    pub fn parse_iso(raw: &str) -> Result<Self, DateError> {
        let fmt_err = || DateError::InvalidFormat(truncate_snippet(raw));
        if raw.len() != 10 {
            return Err(fmt_err());
        }
        let mut parts = raw.split('-');
        let (Some(y_str), Some(m_str), Some(d_str), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(fmt_err());
        };
        if y_str.len() != 4
            || m_str.len() != 2
            || d_str.len() != 2
            || !y_str.bytes().all(|b| b.is_ascii_digit())
            || !m_str.bytes().all(|b| b.is_ascii_digit())
            || !d_str.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(fmt_err());
        }
        let year = y_str.parse::<u16>().map_err(|_| fmt_err())?;
        let month = m_str.parse::<u8>().map_err(|_| fmt_err())?;
        let day = d_str.parse::<u8>().map_err(|_| fmt_err())?;
        Self::new(year, month, day)
    }

    /// Возвращает год даты.
    #[must_use]
    pub const fn year(self) -> u16 {
        self.year
    }

    /// Возвращает месяц даты (`1..=12`).
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// Возвращает день месяца (`1..=31`).
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }

    /// Возвращает компактное целое представление `YYYYMMDD` для индексации и SMT-кодирования.
    #[must_use]
    pub const fn to_yyyymmdd(self) -> u32 {
        (self.year as u32) * 10_000 + (self.month as u32) * 100 + (self.day as u32)
    }
}

/// Усекает произвольную строку для диагностики до 64 байт по границе символа UTF-8.
fn truncate_snippet(raw: &str) -> String {
    if raw.len() <= MAX_ERROR_SNIPPET_BYTES {
        return raw.to_owned();
    }
    let mut end = MAX_ERROR_SNIPPET_BYTES;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &raw[..end])
}

/// Проверяет, является ли год високосным по григорианскому календарю.
#[must_use]
const fn is_leap_year(year: u16) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// Возвращает число дней в указанном месяце и году.
#[must_use]
const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

impl fmt::Display for NormDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl Serialize for NormDate {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for NormDate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse_iso(&raw).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for NormDate {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("NormDate")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "format": "date",
            "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$",
            "description": "Календарная дата в формате YYYY-MM-DD."
        })
    }
}
