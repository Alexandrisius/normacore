//! Лексические примитивы парсера `Rule DSL` на `winnow 1.0` (пробелы, комментарии, числа, даты,
//! `FireRating`, единицы СИ и диагностика позиции ошибки).

use normacore_core::{ExactRational, FireResistanceRating, NormDate, UnitOfMeasure};
use winnow::ModalResult;
use winnow::combinator::{alt, opt};
use winnow::error::{ContextError, ErrMode, StrContext, StrContextValue};
use winnow::prelude::*;
use winnow::token::{literal, take_until, take_while};

use crate::ir::limits::{MAX_IDENTIFIER_LEN, MAX_TEXT_FIELD_LEN, sanitize_error_snippet};
use crate::syntax::units::{UNIT_TABLE, parse_unit_code};
use crate::tables::axis_ops::check_rational_bits;

/// Вычисляет 1-индексированные `(line, col)` по байтовому смещению `offset` в исходнике.
#[must_use]
pub(crate) fn line_col(src: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(src.len());
    let prefix = src.get(..clamped).unwrap_or(src);
    let mut line = 1usize;
    let mut col = 1usize;
    for ch in prefix.chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Строит безопасный усечённый фрагмент контекста ошибки парсера (без управляющих символов).
#[must_use]
pub(crate) fn error_snippet(src: &str, offset: usize) -> String {
    let clamped = offset.min(src.len());
    let tail = src.get(clamped..).unwrap_or("");
    let preview: String = tail.chars().take(48).collect();
    sanitize_error_snippet(preview.trim(), 64)
}

/// Создаёт `ErrMode::Cut` с русскоязычным контекстом для `winnow`.
pub(crate) fn cut_msg(msg: &'static str) -> ErrMode<ContextError> {
    let mut err = ContextError::new();
    err.push(StrContext::Expected(StrContextValue::Description(msg)));
    ErrMode::Cut(err)
}

/// Создаёт `ErrMode::Backtrack` с русскоязычным контекстом для `winnow`.
pub(crate) fn backtrack_msg(msg: &'static str) -> ErrMode<ContextError> {
    let mut err = ContextError::new();
    err.push(StrContext::Expected(StrContextValue::Description(msg)));
    ErrMode::Backtrack(err)
}

/// Пропускает пробелы, переносы строк, однострочные `//` и блочные `/* ... */` комментарии.
pub(crate) fn ws(input: &mut &str) -> ModalResult<()> {
    loop {
        let before = input.len();
        take_while(0.., |c: char| c.is_ascii_whitespace()).parse_next(input)?;
        if input.starts_with("//") {
            let _ = take_while(0.., |c: char| c != '\n').parse_next(input)?;
            continue;
        }
        if input.starts_with("/*") {
            let _ = literal("/*").parse_next(input)?;
            let _ =
                take_until(0.., "*/")
                    .parse_next(input)
                    .map_err(|_: ErrMode<ContextError>| {
                        cut_msg("незакрытый блочный комментарий `*/`")
                    })?;
            let _ = literal("*/").parse_next(input)?;
            continue;
        }
        if input.len() == before {
            break;
        }
    }
    Ok(())
}

/// Возвращает `true`, если символ может входить в продолжение идентификатора `Rule DSL`.
#[must_use]
pub(crate) fn is_ident_cont(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Разбирает ключевое слово `word` с обязательной границей слова (не префикс идентификатора).
pub(crate) fn kw<'a>(word: &'static str) -> impl FnMut(&mut &'a str) -> ModalResult<()> {
    move |input: &mut &'a str| {
        ws(input)?;
        let saved = *input;
        literal(word).parse_next(input)?;
        if input.chars().next().is_some_and(is_ident_cont) {
            *input = saved;
            return Err(backtrack_msg(word));
        }
        Ok(())
    }
}

/// Разбирает пунктуацию/оператор с предварительным пропуском пробелов и комментариев.
pub(crate) fn sym<'a>(token: &'static str) -> impl FnMut(&mut &'a str) -> ModalResult<()> {
    move |input: &mut &'a str| {
        ws(input)?;
        literal(token).parse_next(input)?;
        Ok(())
    }
}

/// Разбирает идентификатор (`[A-Za-z_][A-Za-z0-9_]*`, длина `<= MAX_IDENTIFIER_LEN`).
pub(crate) fn ident(input: &mut &str) -> ModalResult<String> {
    ws(input)?;
    let saved = *input;
    let first = input
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic() || *c == '_')
        .ok_or_else(|| backtrack_msg("идентификатор"))?;
    let mut len = first.len_utf8();
    for ch in input[len..].chars() {
        if is_ident_cont(ch) {
            len += ch.len_utf8();
        } else {
            break;
        }
    }
    if len > MAX_IDENTIFIER_LEN {
        *input = saved;
        return Err(cut_msg("превышена максимальная длина идентификатора"));
    }
    let out = input[..len].to_owned();
    *input = &input[len..];
    Ok(out)
}

/// Разбирает код перечисления после `@` (`[A-Za-z0-9_А-Яа-яЁё.-]+`, длина `<= MAX_IDENTIFIER_LEN`).
///
/// Точка `.` допускается внутри кода (например, `@Ф1.3`), но не захватывает оператор диапазона `..`
/// и не остаётся висячей в конце кода.
pub(crate) fn enum_code(input: &mut &str) -> ModalResult<String> {
    ws(input)?;
    literal("@").parse_next(input)?;
    let mut len = 0usize;
    for (idx, ch) in input.char_indices() {
        let ok = if ch == '.' {
            // Запрещаем захват `..` и висячую точку в конце: после `.` обязан идти символ кода.
            let next = input.get(idx + 1..).and_then(|s| s.chars().next());
            next.is_some_and(|n| n.is_alphanumeric() || matches!(n, '_' | '-'))
        } else {
            ch.is_alphanumeric() || matches!(ch, '_' | '-')
        };
        if !ok {
            break;
        }
        len = idx + ch.len_utf8();
        if len > MAX_IDENTIFIER_LEN {
            return Err(cut_msg("превышена максимальная длина кода перечисления"));
        }
    }
    if len == 0 {
        return Err(cut_msg("код перечисления после `@`"));
    }
    let out = input[..len].to_owned();
    *input = &input[len..];
    Ok(out)
}

/// Разбирает строковый литерал в двойных кавычках с экранированием `\"`, `\\`, `\n`, `\t`, `\r`.
pub(crate) fn string_lit(input: &mut &str) -> ModalResult<String> {
    ws(input)?;
    literal("\"").parse_next(input)?;
    let mut out = String::new();
    let mut chars = input.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => {
                *input = &input[idx + 1..];
                return Ok(out);
            }
            '\\' => {
                let Some((_, esc)) = chars.next() else {
                    return Err(cut_msg("незавершённая escape-последовательность в строке"));
                };
                let decoded = match esc {
                    '"' => '"',
                    '\\' => '\\',
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    _ => return Err(cut_msg("неизвестная escape-последовательность")),
                };
                out.push(decoded);
            }
            '\n' | '\r' => {
                return Err(cut_msg(
                    "недопустимый перевод строки внутри строкового литерала",
                ));
            }
            other => out.push(other),
        }
        if out.len() > MAX_TEXT_FIELD_LEN {
            return Err(cut_msg("превышена максимальная длина строкового литерала"));
        }
    }
    Err(cut_msg("незакрытый строковый литерал `\"`"))
}

/// Разбирает знаковое целое `i64` (для целочисленных осей, `IntRange` и индексов).
pub(crate) fn int_lit(input: &mut &str) -> ModalResult<i64> {
    ws(input)?;
    let saved = *input;
    let sign = opt(alt(("-", "+"))).parse_next(input)?;
    let digits = take_while(1.., |c: char| c.is_ascii_digit()).parse_next(input)?;
    let mut s = String::with_capacity(digits.len() + 1);
    if let Some(sg) = sign {
        s.push_str(sg);
    }
    s.push_str(digits);
    s.parse::<i64>().map_err(|_| {
        *input = saved;
        cut_msg("переполнение 64-битного целого")
    })
}

/// Разбирает беззнаковое целое `u32` (для `halo_mm` и т.п.).
pub(crate) fn u32_lit(input: &mut &str) -> ModalResult<u32> {
    ws(input)?;
    let digits = take_while(1.., |c: char| c.is_ascii_digit()).parse_next(input)?;
    digits
        .parse::<u32>()
        .map_err(|_| cut_msg("переполнение беззнакового целого u32"))
}

/// Разбирает точное рациональное число (`12`, `-3.5`, `3/4`, `-7/2`) с проверкой битности
/// и сообщает, является ли оно синтаксически «чистым целым» (без `.` и `/`).
///
/// Знак `-` захватывается только если сразу за ним без пробела идёт цифра (чтобы `-20 C` был
/// отрицательным литералом температуры, а `- 5` или `-self.x` — унарным `UnaryOp::Neg`).
pub(crate) fn number_token(input: &mut &str) -> ModalResult<(ExactRational, Option<i64>)> {
    ws(input)?;
    let saved = *input;
    let neg = if input.starts_with('-') && input.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        let _ = literal("-").parse_next(input)?;
        true
    } else {
        false
    };
    let int_part = take_while(1.., |c: char| c.is_ascii_digit()).parse_next(input)?;

    // Ветка рациональной дроби `num/den` (только если за `/` сразу идёт цифра без пробела,
    // чтобы не перехватить бинарный оператор деления `a / b`).
    if input.starts_with('/') && input.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        let _ = literal("/").parse_next(input)?;
        let den_part = take_while(1.., |c: char| c.is_ascii_digit()).parse_next(input)?;
        let mut s = String::with_capacity(int_part.len() + den_part.len() + 2);
        if neg {
            s.push('-');
        }
        s.push_str(int_part);
        s.push('/');
        s.push_str(den_part);
        let r = ExactRational::from_decimal_str(&s).map_err(|_| {
            *input = saved;
            cut_msg("некорректная рациональная дробь (возможно, знаменатель 0)")
        })?;
        check_rational_bits(&r).map_err(|_| {
            *input = saved;
            cut_msg("превышен лимит битности рационального числа")
        })?;
        return Ok((r, None));
    }

    // Ветка десятичной дроби `12.34` (не путать с оператором диапазона `..`!).
    if input.starts_with('.') && input.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        let _ = literal(".").parse_next(input)?;
        let frac_part = take_while(1.., |c: char| c.is_ascii_digit()).parse_next(input)?;
        let mut s = String::with_capacity(int_part.len() + frac_part.len() + 2);
        if neg {
            s.push('-');
        }
        s.push_str(int_part);
        s.push('.');
        s.push_str(frac_part);
        let r = ExactRational::from_decimal_str(&s).map_err(|_| {
            *input = saved;
            cut_msg("некорректное десятичное число")
        })?;
        check_rational_bits(&r).map_err(|_| {
            *input = saved;
            cut_msg("превышен лимит битности рационального числа")
        })?;
        return Ok((r, None));
    }

    let mut s = String::with_capacity(int_part.len() + 1);
    if neg {
        s.push('-');
    }
    s.push_str(int_part);
    let r = ExactRational::from_decimal_str(&s).map_err(|_| {
        *input = saved;
        cut_msg("некорректное целое число")
    })?;
    check_rational_bits(&r).map_err(|_| {
        *input = saved;
        cut_msg("превышен лимит битности рационального числа")
    })?;
    Ok((r, s.parse::<i64>().ok()))
}

/// Разбирает точное рациональное число `ExactRational` (любой формы: целое, десятичное, дробь).
pub(crate) fn rational_lit(input: &mut &str) -> ModalResult<ExactRational> {
    number_token(input).map(|(r, _)| r)
}

/// Разбирает календарную дату ISO-8601 `YYYY-MM-DD` (без обёртки `date(...)`).
pub(crate) fn iso_date(input: &mut &str) -> ModalResult<NormDate> {
    ws(input)?;
    let saved = *input;
    let raw = take_while(10..=10, |c: char| c.is_ascii_digit() || c == '-').parse_next(input)?;
    NormDate::parse_iso(raw).map_err(|_| {
        *input = saved;
        cut_msg("некорректная календарная дата YYYY-MM-DD")
    })
}

/// Разбирает опциональный суффикс единицы СИ после числа (допускает горизонтальный пробел).
///
/// Символы `%` и `‰` могут идти вплотную; буквенные единицы проверяют границу слова.
pub(crate) fn opt_unit_suffix(input: &mut &str) -> Option<UnitOfMeasure> {
    let saved = *input;
    // Пропускаем только пробелы/табы на той же строке, чтобы не захватить ключевое слово следующей строки.
    let trimmed = input.trim_start_matches([' ', '\t']);
    if let Some(rest) = trimmed.strip_prefix('%') {
        *input = rest;
        return Some(UnitOfMeasure::Percent);
    }
    if let Some(rest) = trimmed.strip_prefix('‰') {
        *input = rest;
        return Some(UnitOfMeasure::Permille);
    }
    for &(unit, code, _) in UNIT_TABLE {
        if code == "%" {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(code)
            && !rest.chars().next().is_some_and(is_ident_cont)
        {
            *input = rest;
            return Some(unit);
        }
    }
    *input = saved;
    None
}

/// Разбирает обязательный код единицы измерения `UnitOfMeasure`.
pub(crate) fn unit_code(input: &mut &str) -> ModalResult<UnitOfMeasure> {
    ws(input)?;
    let saved = *input;
    if let Some(rest) = input.strip_prefix('%') {
        *input = rest;
        return Ok(UnitOfMeasure::Percent);
    }
    if let Some(rest) = input.strip_prefix('‰') {
        *input = rest;
        return Ok(UnitOfMeasure::Permille);
    }
    let raw = take_while(1.., is_ident_cont).parse_next(input)?;
    parse_unit_code(raw).ok_or_else(|| {
        *input = saved;
        cut_msg("неизвестная единица измерения СИ")
    })
}

/// Разбирает композитный предел огнестойкости `REI120`, `EI60`, `R90`, `EIW45`, `EIS30`
/// или составную запись через запятую (`R90, E60, I60`) внутри `fire_rating(...)`.
pub(crate) fn fire_rating_body(input: &mut &str) -> ModalResult<FireResistanceRating> {
    let mut fr = FireResistanceRating::default();
    loop {
        ws(input)?;
        let flags = take_while(1.., |c: char| matches!(c, 'R' | 'E' | 'I' | 'W' | 'S'))
            .parse_next(input)
            .map_err(|_: ErrMode<ContextError>| cut_msg("буквы предела огнестойкости R/E/I/W/S"))?;
        ws(input)?;
        let mins_str = take_while(1.., |c: char| c.is_ascii_digit())
            .parse_next(input)
            .map_err(|_: ErrMode<ContextError>| cut_msg("минуты предела огнестойкости (u16)"))?;
        let mins = mins_str
            .parse::<u16>()
            .map_err(|_| cut_msg("переполнение минут предела огнестойкости (u16)"))?;
        for ch in flags.chars() {
            match ch {
                'R' => fr.r = Some(mins),
                'E' => fr.e = Some(mins),
                'I' => fr.i = Some(mins),
                'W' => fr.w = Some(mins),
                'S' => fr.s = Some(mins),
                _ => {}
            }
        }
        ws(input)?;
        if opt(literal(",")).parse_next(input)?.is_none() {
            break;
        }
    }
    if fr.is_empty() {
        return Err(cut_msg("предел огнестойкости не может быть пустым"));
    }
    Ok(fr)
}
