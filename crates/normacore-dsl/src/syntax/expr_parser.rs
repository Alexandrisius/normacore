//! Парсер выражений (`DslExpr`), литералов (`DslLit`), онтологических областей
//! (`DslOntologyScope`) и базовых синтаксических комбинаторов `Rule DSL` на `winnow 1.0`.

use normacore_core::{ExactRational, NormDate, PhysicalQuantity, RoundMode, UnitOfMeasure};
use winnow::{ModalResult, Parser, combinator::opt, error::ErrMode};

use crate::ir::{self, BinaryOp as Bo};
use crate::syntax::{ast, lexer as lx, units};

/// Краткий псевдоним результата парсера `winnow`.
pub(crate) type PRes<T> = ModalResult<T>;
/// Результат разбора выражения: пара `(DslExpr, реальная высота AST)`.
type ERes = PRes<(ast::DslExpr, usize)>;
/// Результат разбора упакованного подвыражения: `(Box<DslExpr>, реальная высота AST)`.
type BRes = PRes<(Box<ast::DslExpr>, usize)>;

/// Компактный конструктор структур и вариантов по списку полей с проверкой компилятора.
macro_rules! st { ($($p:ident)::+; $($f:ident $(: $v:expr)?),+ $(,)?) => { $($p)::+ { $($f $(: $v)?),+ } }; }
/// Разбирает ключевое слово из фиксированного набора вариантов `enum`.
macro_rules! kw_enum {
    ($i:expr, $m:literal, $($($p:literal)|+ => $v:expr),+ $(,)?) => {
        match cut_id($i, $m)?.as_str() { $($($p)|+ => Ok($v),)+ _ => Err(lx::cut_msg($m)) }
    };
}
/// При наличии токена `$t` (через `$f`: `opt_kw`/`opt_sym`) разбирает `$b` в `Option<T>`.
macro_rules! opt_p {
    ($f:ident; $i:expr, $t:literal, $b:expr) => {
        $f($i, $t)?.then(|| $b).transpose()?
    };
}
/// Генерирует компактные обёртки `Cut`/`Opt`-парсеров поверх примитивов `lexer`.
macro_rules! lex_wraps {
    (cut: [$($n:ident => $f:path : $t:ty, $m:literal);+ $(;)?],
     tok: [$($tn:ident => $tf:path);+ $(;)?],
     opt: [$($on:ident => $of:path);+ $(;)?] $(,)?) => {
        $(pub(crate) fn $n(i: &mut &str) -> PRes<$t> { $f(i).map_err(|e| if matches!(e, ErrMode::Cut(_)) { e } else { lx::cut_msg($m) }) })+
        $(pub(crate) fn $tn(i: &mut &str, t: &'static str, m: &'static str) -> PRes<()> { $tf(t).parse_next(i).map_err(|e| if matches!(e, ErrMode::Cut(_)) { e } else { lx::cut_msg(m) }) })+
        $(pub(crate) fn $on(i: &mut &str, t: &'static str) -> PRes<bool> { opt($of(t)).parse_next(i).map(|o| o.is_some()) })+
        /// Разбирает обязательный идентификатор или возвращает `Cut`-ошибку `m`.
        pub(crate) fn cut_id(i: &mut &str, m: &'static str) -> PRes<String> { lx::ident(i).map_err(|e| if matches!(e, ErrMode::Cut(_)) { e } else { lx::cut_msg(m) }) }
    };
}
/// Конструирует срез таблицы операторов без вертикального растягивания форматировщиком.
macro_rules! tbl { ($($e:expr);+ $(;)?) => { &[$($e),+] }; }
pub(crate) use {kw_enum, opt_p, st, tbl};

// Обёртки лексера для `Cut`/`Opt`-разбора токенов, строк, чисел, дат, единиц и литералов.
lex_wraps!(
    cut: [
        cut_str => lx::string_lit : String, "строка";
        cut_enum => lx::enum_code : String, "код `@ENUM`";
        cut_unit => lx::unit_code : UnitOfMeasure, "единица СИ";
        cut_rat => lx::rational_lit : ExactRational, "число";
        cut_i64 => lx::int_lit : i64, "целое i64";
        cut_u32 => lx::u32_lit : u32, "целое u32";
        cut_date => lx::iso_date : NormDate, "дата `YYYY-MM-DD`";
        cut_lit => parse_literal : ast::DslLit, "литерал";
    ],
    tok: [cut_kw => lx::kw; cut_sym => lx::sym],
    opt: [opt_kw => lx::kw; opt_sym => lx::sym],
);

/// Таблица символьных бинарных операторов (длинные первыми) и сил связывания `(l_bp, r_bp)`.
const INFIX: &[(&str, Bo, u8, u8)] = tbl!(
    ("=>", Bo::Implies, 2, 1); ("||", Bo::Or, 3, 4); ("&&", Bo::And, 5, 6); ("==", Bo::Eq, 9, 10);
    ("!=", Bo::Neq, 9, 10); ("<=", Bo::Le, 9, 10); (">=", Bo::Ge, 9, 10); ("<", Bo::Lt, 9, 10);
    (">", Bo::Gt, 9, 10); ("+", Bo::Add, 11, 12); ("-", Bo::Sub, 11, 12); ("*", Bo::Mul, 13, 14); ("/", Bo::Div, 13, 14);
);

/// Зарезервированные идентификаторы, запрещённые как имя переменной агрегата / `VarProp`.
pub(crate) const RESERVED_VARS: &[&str] =
    &["self", "project", "site", "spatial", "true", "false", "if"];
/// Проверяет, является ли имя переменной `name` зарезервированным в `Rule DSL`.
pub(crate) fn is_reserved_var(name: &str) -> bool {
    RESERVED_VARS.contains(&name)
}

/// Бюджет разбора выражения `Rule DSL`, защищающий от переполнения стека и `CPU`/`OOM` `DoS`.
#[derive(Debug, Default)]
pub(crate) struct ExprBudget {
    /// Счётчик разобранных узлов `DslExpr` в текущем выражении.
    pub(crate) nodes: usize,
    /// Текущая глубина открытых группирующих скобок `(...)`.
    pub(crate) open_parens: usize,
    /// Флаг превышения предельной глубины вложенности `MAX_EXPR_DEPTH`.
    pub(crate) depth_exceeded: bool,
    /// Флаг превышения предельного числа узлов `MAX_EXPR_NODES`.
    pub(crate) nodes_exceeded: bool,
}
impl ExprBudget {
    /// Учитывает узел `DslExpr` и прерывает парсинг при превышении `MAX_EXPR_NODES`.
    fn bump(&mut self) -> PRes<()> {
        self.nodes = self.nodes.saturating_add(1);
        self.nodes_exceeded |= self.nodes > ir::MAX_EXPR_NODES;
        ensure(!self.nodes_exceeded, "лимит узлов выражения")
    }
    /// Проверяет реальную высоту AST (или глубину `(...)`) по пределу `MAX_EXPR_DEPTH`.
    fn depth(&mut self, h: usize) -> PRes<()> {
        self.depth_exceeded |= h > ir::MAX_EXPR_DEPTH;
        ensure(!self.depth_exceeded, "глубина выражения")
    }
    /// Ограничивает глубину стека рекурсии (`MAX_EXPR_DEPTH * 2` допускает round-trip со скобками).
    fn stack(&mut self, sd: usize) -> PRes<()> {
        self.depth_exceeded |= sd > ir::MAX_EXPR_DEPTH * 2;
        ensure(!self.depth_exceeded, "глубина рекурсии выражения")
    }
    /// Проверяет высоту `h`, учитывает узел `DslExpr` и возвращает `(expr, h)`.
    fn mk(&mut self, e: ast::DslExpr, h: usize) -> ERes {
        self.depth(h)?;
        self.bump()?;
        Ok((e, h))
    }
}
/// Возвращает `Cut`-ошибку `m`, если условие `ok` ложно.
pub(crate) fn ensure(ok: bool, m: &'static str) -> PRes<()> {
    ok.then_some(()).ok_or_else(|| lx::cut_msg(m))
}
/// Пропускает пробелы и проверяет, что вход не дошёл до `end` (или `EOF` при пустом `end`).
pub(crate) fn more(i: &mut &str, end: &str) -> PRes<bool> {
    lx::ws(i)?;
    Ok(!i.is_empty() && (end.is_empty() || !i.starts_with(end)))
}
/// Разбирает конструкцию в круглых скобках `( inner )`.
pub(crate) fn parens<'a, T>(i: &mut &'a str, f: impl FnOnce(&mut &'a str) -> PRes<T>) -> PRes<T> {
    cut_sym(i, "(", "`(`")?;
    let v = f(i)?;
    cut_sym(i, ")", "`)`")?;
    Ok(v)
}
/// Разбирает список элементов в скобках `br` (`"[]"`, `"{}"`, `"()"`) через `,` с лимитом `max`.
pub(crate) fn delim<'a, T>(
    i: &mut &'a str,
    br: &'static str,
    max: usize,
    mut f: impl FnMut(&mut &'a str) -> PRes<T>,
) -> PRes<Vec<T>> {
    cut_sym(i, &br[..1], "открывающая скобка")?;
    let mut out = Vec::new();
    while more(i, &br[1..2])? {
        ensure(out.len() < max, "превышен лимит списка")?;
        out.push(f(i)?);
        if !opt_sym(i, ",")? {
            break;
        }
    }
    cut_sym(i, &br[1..2], "закрывающая скобка")?;
    Ok(out)
}
/// Разбирает скобку границы интервала (`inc` → `true`, `exc` → `false`).
fn bound(i: &mut &str, inc: u8, exc: u8, m: &'static str) -> PRes<bool> {
    lx::ws(i)?;
    let b = i.as_bytes().first().copied();
    ensure(b == Some(inc) || b == Some(exc), m)?;
    *i = &i[1..];
    Ok(b == Some(inc))
}
/// Разбирает пару границ интервала `min..max` парсером `f`.
fn iv_pair<T>(i: &mut &str, f: fn(&mut &str) -> PRes<T>) -> PRes<(T, T)> {
    let a = f(i)?;
    cut_sym(i, "..", "`..`")?;
    Ok((a, f(i)?))
}
/// Разбирает замкнутый целочисленный интервал `[min..max]`.
pub(crate) fn parse_int_iv(i: &mut &str) -> PRes<(i64, i64)> {
    cut_sym(i, "[", "`[`")?;
    let p = iv_pair(i, cut_i64)?;
    cut_sym(i, "]", "`]`")?;
    Ok(p)
}
/// Разбирает открытый/замкнутый рациональный интервал `[min..max]` / `(min..max)`.
pub(crate) fn parse_rat_iv(i: &mut &str) -> PRes<(ExactRational, ExactRational, bool, bool)> {
    let a = bound(i, b'[', b'(', "`[` или `(`")?;
    let (min, max) = iv_pair(i, cut_rat)?;
    Ok((min, max, a, bound(i, b']', b')', "`]` или `)`")?))
}
/// Разбирает одно независимое выражение `DslExpr` со сбросом счётчиков узлов и скобок.
pub(crate) fn parse_expr(i: &mut &str, b: &mut ExprBudget) -> PRes<ast::DslExpr> {
    parse_expr_min_bp(i, 0, b)
}
/// Разбирает выражение `DslExpr` с минимальной силой связывания `min_bp` (в т.ч. для `check_table`).
pub(crate) fn parse_expr_min_bp(i: &mut &str, bp: u8, b: &mut ExprBudget) -> PRes<ast::DslExpr> {
    (b.nodes, b.open_parens) = (0, 0);
    parse_bp(i, bp, 1, b).map(|(e, _)| e)
}
/// Разбирает подвыражение на глубине стека `sd + 1`, возвращая `(Box<DslExpr>, высота AST)`.
fn bx(i: &mut &str, bp: u8, sd: usize, b: &mut ExprBudget) -> BRes {
    parse_bp(i, bp, sd + 1, b).map(|(e, h)| (Box::new(e), h))
}
/// Разбирает онтологическую область `inc (- exc)? (with req)? (without exc_r)?`.
pub(crate) fn parse_ont_scope(i: &mut &str) -> PRes<ast::DslOntologyScope> {
    use ast::DslOntologyScope as Os;
    let g = |s: &mut &str| -> PRes<Vec<String>> {
        lx::ws(s)?;
        if s.starts_with('[') {
            return delim(s, "[]", ir::MAX_SCOPE_ITEMS, |x| cut_id(x, "класс/роль"));
        }
        Ok(vec![cut_id(s, "класс/роль")?])
    };
    let (ic, ec) = (g(i)?, opt_p!(opt_sym; i, "-", g(i)).unwrap_or_default());
    let rr = opt_p!(opt_kw; i, "with", g(i)).unwrap_or_default();
    let er = opt_p!(opt_kw; i, "without", g(i)).unwrap_or_default();
    Ok(st!(Os; include_classes: ic, exclude_classes: ec, required_roles: rr, excluded_roles: er))
}
/// Разбирает один из 9 вариантов литерала `DslLit` (`slope(...)`, `quantity(...)`).
pub(crate) fn parse_literal(i: &mut &str) -> PRes<ast::DslLit> {
    use ast::DslLit as L;
    lx::ws(i)?;
    match i.as_bytes().first() {
        Some(b'"') => return lx::string_lit(i).map(L::String),
        Some(b'@') => return lx::enum_code(i).map(L::Enum),
        _ => {}
    }
    let saved = *i;
    if let Ok(tag) = lx::ident(i) {
        if tag == "true" || tag == "false" {
            return Ok(L::Bool(tag == "true"));
        }
        if let Some(lit) = opt_p!(opt_sym; i, "(", parse_tagged_lit(&tag, i)).flatten() {
            return Ok(lit);
        }
        *i = saved;
        return Err(lx::backtrack_msg("ожидался литерал"));
    }
    let (value, int_opt) = lx::number_token(i)?;
    Ok(match lx::opt_unit_suffix(i) {
        Some(unit) => st!(L::Quantity; value, quantity: unit.quantity(), unit),
        None => int_opt.map_or(L::Rational(value), L::Int),
    })
}
/// Разбирает тело именованного литерала `date`/`class`/`fire_rating`/`slope`/`quantity` после `(`.
fn parse_tagged_lit(tag: &str, i: &mut &str) -> PRes<Option<ast::DslLit>> {
    use ast::DslLit as L;
    let lit = match tag {
        "date" => L::Date(cut_date(i)?),
        "class" => L::Class(cut_id(i, "код класса")?),
        "fire_rating" => L::FireRating(lx::fire_rating_body(i)?),
        "slope" | "quantity" => {
            let quantity = if tag == "slope" {
                PhysicalQuantity::Slope
            } else {
                let c = cut_id(i, "размерность")?;
                let q = units::parse_quantity_code(&c).ok_or_else(|| lx::cut_msg("размерность"))?;
                cut_sym(i, ",", "`,`")?;
                q
            };
            let value = cut_rat(i)?;
            if tag == "quantity" {
                cut_sym(i, ",", "`,`")?;
            }
            let unit = cut_unit(i)?;
            ensure(unit.is_compatible_with(quantity), "несовместимая единица")?;
            st!(L::Quantity; value, quantity, unit)
        }
        _ => return Ok(None),
    };
    cut_sym(i, ")", "`)` в литерале")?;
    Ok(Some(lit))
}
/// Информация об инфиксном операторе: `(Option<BinaryOp>, l_bp, r_bp, byte_len)`.
type InfixHit = (Option<Bo>, u8, u8, usize);

/// Возвращает `InfixHit` (`None` в первом поле означает оператор `in`).
fn peek_infix(i: &mut &str) -> PRes<Option<InfixHit>> {
    lx::ws(i)?;
    let f = |(s, ..): &&(&str, Bo, u8, u8)| i.starts_with(s) && !(*s == "-" && i.starts_with("->"));
    if let Some(&(s, op, l, r)) = INFIX.iter().find(f) {
        return Ok(Some((Some(op), l, r, s.len())));
    }
    let saved = *i;
    let kw = if opt_kw(i, "meets_fire_rating")? {
        Some(Some(Bo::MeetsFireRating))
    } else {
        opt_kw(i, "in")?.then_some(None)
    };
    let len = saved.len() - i.len();
    *i = saved;
    Ok(kw.map(|op| (op, 9, 10, len)))
}
/// Pratt-парсер выражений уровней 1–9 с контролем реальной высоты AST (`<= MAX_EXPR_DEPTH`).
fn parse_bp(inp: &mut &str, min_bp: u8, sd: usize, bud: &mut ExprBudget) -> ERes {
    use {ast::DslExpr as E, ir::UnaryOp as U};
    bud.stack(sd)?;
    lx::ws(inp)?;
    let d1 = inp.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
    let pfx = if min_bp <= 7 && inp.starts_with('!') && !inp.starts_with("!=") {
        Some((U::Not, 7))
    } else {
        (inp.starts_with('-') && !d1 && !inp.starts_with("->")).then_some((U::Neg, 15))
    };
    let (mut lhs, mut lhs_h) = if let Some((op, bp)) = pfx {
        *inp = &inp[1..];
        let (expr, sh) = bx(inp, bp, sd, bud)?;
        bud.mk(st!(E::Unary; op, expr), sh + 1)?
    } else {
        parse_primary(inp, sd, bud)?
    };
    let mut last_cmp = false;
    while let Some((op_opt, lb, rb, len)) = peek_infix(inp)? {
        if lb < min_bp {
            break;
        }
        ensure(!(last_cmp && lb == 9), "цепочка сравнений запрещена")?;
        *inp = &inp[len..];
        (lhs, lhs_h) = if let Some(op) = op_opt {
            let (right, rh) = bx(inp, rb, sd, bud)?;
            let e = st!(E::Binary; op, left: Box::new(lhs), right);
            bud.mk(e, lhs_h.max(rh) + 1)?
        } else {
            lx::ws(inp)?;
            if inp.starts_with(['[', '(']) {
                let lo_inc = bound(inp, b'[', b'(', "`[` или `(`")?;
                let (min, mh) = bx(inp, 0, sd, bud)?;
                cut_sym(inp, "..", "`..`")?;
                let (max, xh) = bx(inp, 0, sd, bud)?;
                let hi_inc = bound(inp, b']', b')', "`]` или `)`")?;
                let e = st!(E::InRange; expr: Box::new(lhs), min, max, inclusive_min: lo_inc, inclusive_max: hi_inc);
                bud.mk(e, lhs_h.max(mh).max(xh) + 1)?
            } else {
                let values = delim(inp, "{}", ir::MAX_IN_SET_ITEMS, cut_lit)?;
                ensure(!values.is_empty(), "пустое множество `in`")?;
                bud.mk(st!(E::InSet; expr: Box::new(lhs), values), lhs_h + 1)?
            }
        };
        last_cmp = lb == 9;
    }
    Ok((lhs, lhs_h))
}
/// Разбирает первичное выражение, возвращая `(DslExpr, реальная высота AST)`.
fn parse_primary(inp: &mut &str, sd: usize, bud: &mut ExprBudget) -> ERes {
    use ast::{DslExpr as E, DslLit as L};
    lx::ws(inp)?;
    if inp.starts_with('(') {
        bud.open_parens += 1;
        bud.depth(bud.open_parens)?;
        let res = parens(inp, |s| parse_bp(s, 0, sd + 1, bud))?;
        bud.open_parens -= 1;
        return Ok(res);
    }
    if inp.starts_with(['"', '@', '-']) || inp.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return bud.mk(E::Literal(cut_lit(inp)?), 1);
    }
    let word = cut_id(inp, "выражение")?;
    match word.as_str() {
        "true" | "false" => bud.mk(E::Literal(L::Bool(word == "true")), 1),
        "if" => {
            let (cond, ch) = bx(inp, 0, sd, bud)?;
            cut_kw(inp, "then", "`then`")?;
            let (then_branch, th) = bx(inp, 0, sd, bud)?;
            cut_kw(inp, "else", "`else`")?;
            let (else_branch, eh) = bx(inp, 0, sd, bud)?;
            let e = st!(E::If; cond, then_branch, else_branch);
            bud.mk(e, ch.max(th).max(eh) + 1)
        }
        _ if opt_sym(inp, ".")? => parse_dot(word, inp, sd, bud),
        _ if opt_sym(inp, "(")? => parse_call(&word, inp, sd, bud),
        _ => Err(lx::cut_msg("неожиданный идентификатор")),
    }
}
/// Разбирает обращение через `.` (`project.*`, `site.*`, `self.*`, `spatial.*`, `var.prop`).
fn parse_dot(head: String, i: &mut &str, sd: usize, b: &mut ExprBudget) -> ERes {
    use ast::DslExpr as E;
    if head == "spatial" {
        return parse_spatial(i, sd, b);
    }
    let f = cut_id(i, "поле")?;
    let pe = || lx::cut_msg("поле контекста");
    let leaf = match head.as_str() {
        "project" => units::parse_project_field(&f)
            .map(E::ProjectField)
            .ok_or_else(pe)?,
        "site" => units::parse_site_field(&f)
            .map(E::SiteField)
            .ok_or_else(pe)?,
        "self" => match f.as_str() {
            "class" => E::SelfClass,
            "has_role" => E::HasRole(parens(i, |s| cut_id(s, "роль"))?),
            "is_class" => E::IsClass(parens(i, |s| cut_id(s, "класс"))?),
            _ if opt_sym(i, "->")? => st!(E::RelatedProp; relation: f, prop: cut_id(i, "поле")?),
            _ => E::SelfProp(f),
        },
        _ => st!(E::VarProp; var: head, prop: f),
    };
    b.mk(leaf, 1)
}
/// Разбирает вызов `abs`/`round`/`table`/агрегатов/именованных литералов после `(`.
fn parse_call(name: &str, i: &mut &str, sd: usize, b: &mut ExprBudget) -> ERes {
    use {ast::DslExpr as E, ir::AggregateOp as A};
    if let Some(lit) = parse_tagged_lit(name, i)? {
        return b.mk(E::Literal(lit), 1);
    }
    let aggs: &[(&str, A)] = tbl!(("all", A::All); ("any", A::Any); ("count", A::Count); ("sum", A::Sum); ("min", A::Min); ("max", A::Max));
    if let Some(&(_, op)) = aggs.iter().find(|(k, _)| *k == name) {
        return agg(i, op, sd, b);
    }
    match name {
        "abs" => {
            let (expr, sh) = bx(i, 0, sd, b)?;
            cut_sym(i, ")", "`)`")?;
            b.mk(st!(E::Unary; op: ir::UnaryOp::Abs, expr), sh + 1)
        }
        "round" => {
            let (expr, sh) = bx(i, 0, sd, b)?;
            cut_sym(i, ",", "`,`")?;
            let step = cut_rat(i)?;
            cut_sym(i, ",", "`,`")?;
            let rm = |s: &mut &str| kw_enum!(s, "round", "floor" => RoundMode::Floor, "ceil" => RoundMode::Ceil, "half_up" => RoundMode::HalfUp, "half_even" => RoundMode::HalfEven);
            let saved = *i;
            let (unit, mode) = if let Ok(m) = rm(i) {
                (None, m)
            } else {
                *i = saved;
                let u = cut_unit(i)?;
                cut_sym(i, ",", "`,`")?;
                (Some(u), rm(i)?)
            };
            cut_sym(i, ")", "`)`")?;
            b.mk(st!(E::Round; expr, step, unit, mode), sh + 1)
        }
        "table" => {
            let table_id = cut_str(i)?;
            let (mut tbl_args, mut max_h) = (Vec::new(), 0usize);
            while opt_sym(i, ",")? && more(i, ")")? {
                ensure(tbl_args.len() < ir::MAX_TABLE_AXES, "лимит аргументов")?;
                let (arg, ah) = parse_bp(i, 0, sd + 1, b)?;
                max_h = max_h.max(ah);
                tbl_args.push(arg);
            }
            cut_sym(i, ")", "`)`")?;
            b.mk(st!(E::TableLookup; table_id, args: tbl_args), max_h + 1)
        }
        _ => Err(lx::cut_msg("неизвестная функция")),
    }
}
/// Разбирает агрегат `(var in scope [via rel] scope agg [group_by p] [where e] [: e] [unit u])`.
fn agg(i: &mut &str, op: ir::AggregateOp, sd: usize, b: &mut ExprBudget) -> ERes {
    use {ast::DslExpr as E, ir::AggregationScope as As};
    let var = cut_id(i, "переменная")?;
    ensure(!is_reserved_var(&var), "зарезервированное имя переменной")?;
    cut_kw(i, "in", "`in`")?;
    let ts = parse_ont_scope(i)?;
    let vr = opt_p!(opt_kw; i, "via", cut_id(i, "связь"));
    cut_kw(i, "scope", "`scope`")?;
    let asc = kw_enum!(i, "agg_scope", "per_space" => As::PerSpace, "per_storey" => As::PerStorey, "per_fire_compartment" => As::PerFireCompartment, "per_section" => As::PerSection, "per_federation" => As::PerFederation)?;
    let gb = opt_p!(opt_kw; i, "group_by", cut_id(i, "group_by"));
    let fl = opt_p!(opt_kw; i, "where", bx(i, 0, sd, b));
    let bd = opt_p!(opt_sym; i, ":", bx(i, 0, sd, b));
    let ru = opt_p!(opt_kw; i, "unit", cut_unit(i));
    cut_sym(i, ")", "`)`")?;
    let (fh, bh) = (
        fl.as_ref().map_or(0, |x| x.1),
        bd.as_ref().map_or(0, |x| x.1),
    );
    let e = st!(E::Aggregate; op, var, target_scope: ts, via_relation: vr, agg_scope: asc, group_by: gb, filter: fl.map(|x| x.0), body: bd.map(|x| x.0), result_unit: ru);
    b.mk(e, fh.max(bh) + 1)
}
/// Разбирает вызов 3D-предиката после `spatial.`.
fn parse_spatial(inp: &mut &str, sd: usize, bud: &mut ExprBudget) -> ERes {
    use ir::SpatialLocality as Sl;
    let pred_code = cut_id(inp, "3D-предикат")?;
    let predicate =
        units::parse_spatial_pred(&pred_code).ok_or_else(|| lx::cut_msg("3D-предикат"))?;
    cut_sym(inp, "(", "`(`")?;
    let locality = if opt_kw(inp, "local_tile")? {
        parens(inp, |s| {
            let halo_mm = cut_u32(s)?;
            cut_kw(s, "mm", "`mm`")?;
            Ok(st!(Sl::LocalTile; halo_mm))
        })?
    } else {
        kw_enum!(inp, "локальность", "same_storey" => Sl::SameStorey, "adjacent_storey" => Sl::AdjacentStorey, "global_graph" => Sl::GlobalGraph)?
    };
    let (mut target_scope, mut params, mut max_h) = (None, Vec::new(), 0usize);
    while opt_sym(inp, ",")? && more(inp, ")")? {
        let name = cut_id(inp, "параметр")?;
        if name == "target" && opt_sym(inp, ":")? {
            ensure(target_scope.is_none(), "дубликат `target`")?;
            target_scope = Some(parse_ont_scope(inp)?);
            continue;
        }
        ensure(!params.iter().any(|(k, _)| k == &name), "дубликат")?;
        ensure(params.len() < ir::MAX_SPATIAL_PARAMS, "лимит параметров")?;
        cut_sym(inp, "=", "`=`")?;
        let (val, vh) = parse_bp(inp, 0, sd + 1, bud)?;
        max_h = max_h.max(vh);
        params.push((name, val));
    }
    cut_sym(inp, ")", "`)`")?;
    bud.mk(
        st!(ast::DslExpr::SpatialCall; predicate, locality, target_scope, params),
        max_h + 1,
    )
}
