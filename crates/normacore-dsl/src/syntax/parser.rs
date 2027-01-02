//! Верхнеуровневый парсер текстового языка `Rule DSL` (`.ncdsl`) на `winnow 1.0`.
//!
//! Разбирает `DslPackage` (`document`, `scope`, `derived`, `table`, `chapter`, `clause`, `rule`)
//! со строгими `DoS`-лимитами размера, глубины/узлов выражений и коллекций.

use normacore_core::{
    DeonticModality as Dm, Jurisdiction, LifecycleScope, PhysicalQuantity,
    SubstantiationKind as Sk, UnitOfMeasure,
};
use winnow::error::{ContextError, ErrMode, StrContext as Sc, StrContextValue as Sv};

use crate::ir::{self, ClauseVerifiability as Cv};
use crate::syntax::expr_parser::{
    ExprBudget, PRes, cut_date, cut_enum, cut_id, cut_kw, cut_lit, cut_rat, cut_str, cut_sym,
    cut_u32, cut_unit, delim, ensure, kw_enum, more, opt_kw, opt_p, opt_sym, parens, parse_expr,
    parse_expr_min_bp, parse_int_iv, parse_ont_scope, parse_rat_iv, st, tbl,
};
use crate::syntax::{SyntaxError, ast, lexer as lx, units};

/// Разбирает блок `br` (`"{}"`/`"()"`) полей `key: expr` в слоты `Option` без дубликатов.
macro_rules! kv_fields {
    ($i:expr, $br:literal, $b:expr, $s:ident, $u:literal, { $($k:literal => $sl:expr => $v:expr),+ $(,)? }) => {
        kv($i, $br, $b, |k, $s| match k {
            $($k => { ensure($sl.is_none(), concat!("дубликат ", $k))?; $sl = Some($v); Ok(()) })+
            _ => Err(lx::cut_msg($u)),
        })?
    };
}
/// Добавляет элемент в вектор с контролем `DoS`-лимита `max`.
macro_rules! push_lim {
    ($v:expr, $max:expr; $item:expr) => {{
        ensure($v.len() < $max, "лимит")?;
        $v.push($item);
    }};
}
/// Извлекает обязательное поле или возвращает `Cut`-ошибку.
macro_rules! req {
    ($s:expr; $m:literal) => {
        $s.ok_or_else(|| lx::cut_msg($m))?
    };
}

/// Разбирает текстовый исходник `Rule DSL` в символический AST `DslPackage`.
///
/// Проверяет `MAX_SOURCE_BYTES`, отклоняет дубликаты полей, переполнение коллекций/выражений
/// и любой неразобранный хвост в конце файла.
pub fn parse_dsl(source: &str) -> Result<ast::DslPackage, SyntaxError> {
    use SyntaxError as Se;
    let (actual, max) = (source.len(), ir::MAX_SOURCE_BYTES);
    if actual > max {
        return Err(st!(Se::SourceTooLarge; actual, max));
    }
    let (mut inp, mut b) = (source, ExprBudget::default());
    match parse_pkg(&mut inp, &mut b) {
        Ok(pkg) => {
            lx::ws(&mut inp).map_err(|e| to_err(source, inp, &e))?;
            if !inp.is_empty() {
                return Err(mk_err(source, inp, "лишние токены в конце".to_owned()));
            }
            Ok(pkg)
        }
        Err(_) if b.depth_exceeded => Err(st!(Se::ExprDepthExceeded; max: ir::MAX_EXPR_DEPTH)),
        Err(_) if b.nodes_exceeded => Err(st!(Se::ExprNodesExceeded; max: ir::MAX_EXPR_NODES)),
        Err(err) => Err(to_err(source, inp, &err)),
    }
}
/// Формирует `SyntaxError::Parse` по текущей позиции хвоста `rest` в `src`.
fn mk_err(src: &str, rest: &str, message: String) -> SyntaxError {
    let off = src.len().saturating_sub(rest.len());
    let (line, col) = lx::line_col(src, off);
    st!(SyntaxError::Parse; line, col, message, snippet: lx::error_snippet(src, off))
}
/// Преобразует ошибку `winnow` в диагностическую `SyntaxError::Parse`.
fn to_err(src: &str, rest: &str, err: &ErrMode<ContextError>) -> SyntaxError {
    let msg = match err {
        ErrMode::Incomplete(_) => "неожиданный конец файла",
        ErrMode::Backtrack(c) | ErrMode::Cut(c) => c
            .context()
            .find_map(|x| match x {
                Sc::Expected(Sv::Description(d)) | Sc::Label(d) => Some(*d),
                _ => None,
            })
            .unwrap_or("ошибка"),
    };
    mk_err(src, rest, msg.to_owned())
}
/// Разбирает блок полей в скобках `br` (`"{}"`/`"()"`); при `bare` допускает `scope { ... }`.
fn kv<'a>(
    i: &mut &'a str,
    br: &'static str,
    bare: bool,
    mut f: impl FnMut(&str, &mut &'a str) -> PRes<()>,
) -> PRes<()> {
    cut_sym(i, &br[..1], "открывающая скобка")?;
    while more(i, &br[1..2])? {
        let key = cut_id(i, "имя поля")?;
        if !(bare && key == "scope") {
            cut_sym(i, ":", "`:`")?;
        }
        f(&key, i)?;
        if !opt_sym(i, ",")? {
            break;
        }
    }
    cut_sym(i, &br[1..2], "закрывающая скобка")
}
/// Разбирает корневой пакет: `document`, `doc_scope` и объявления верхнего уровня.
fn parse_pkg(i: &mut &str, b: &mut ExprBudget) -> PRes<ast::DslPackage> {
    use ast::DslPackage as P;
    let document = parse_doc(i)?;
    cut_kw(i, "scope", "корневой `scope`")?;
    let p = parse_scope(i)?;
    let document_scope = st!(ast::DslDocumentScope;
        jurisdiction: req!(p.jurisdiction; "нет jurisdiction"), mandatory_level: req!(p.mandatory_level; "нет mandatory"),
        lifecycle_scope: p.lifecycle_scope.unwrap_or_default(), effective_from: p.effective_from,
        effective_until: p.effective_until, facility_scope: p.facility_scope, subject_scope: p.subject_scope,
    );
    let (mut derived, mut tables, mut chapters) = (Vec::new(), Vec::new(), Vec::new());
    let (mut clauses, mut rules, mut r_tot, mut cl_tot) = (Vec::new(), Vec::new(), 0, 0);
    while more(i, "")? {
        match cut_id(i, "объявление")?.as_str() {
            "derived" => push_lim!(derived, ir::MAX_DERIVED_PER_PKG; parse_derived(i, b)?),
            "table" => push_lim!(tables, ir::MAX_TABLES_PER_PKG; parse_table(i, b)?),
            "chapter" => {
                push_lim!(chapters, ir::MAX_RULES_PER_PKG; parse_chapter(i, b, &mut r_tot, &mut cl_tot)?);
            }
            "clause" => clauses.push(parse_clause(i, b, &mut r_tot, &mut cl_tot)?),
            "rule" => rules.push(parse_rule(i, b, &mut r_tot)?),
            _ => return Err(lx::cut_msg("неизвестное объявление")),
        }
    }
    Ok(st!(P; document, document_scope, derived, tables, chapters, clauses, rules))
}
/// Разбирает `document "<id>" { code, title, references? }`.
fn parse_doc(i: &mut &str) -> PRes<ast::DslDocument> {
    cut_kw(i, "document", "`document`")?;
    let doc_id = cut_str(i)?;
    let (mut code, mut title, mut refs) = (None, None, None);
    kv_fields!(i, "{}", false, s, "поле document", {
        "code" => code => cut_str(s)?, "title" => title => cut_str(s)?,
        "references" => refs => delim(s, "[]", ir::MAX_META_LIST_ITEMS, cut_str)?,
    });
    let (code, title_ru) = (req!(code; "нет code"), req!(title; "нет title"));
    Ok(st!(ast::DslDocument; doc_id, code, title_ru, references: refs.unwrap_or_default()))
}
/// Разбирает тело блока `scope { ... }` для документа, раздела, пункта или правила.
fn parse_scope(i: &mut &str) -> PRes<ast::DslPartialScope> {
    let mut sc = ast::DslPartialScope::default();
    kv_fields!(i, "{}", false, s, "поле scope", {
        "jurisdiction" => sc.jurisdiction => kw_enum!(s, "юрисдикция", "BY" => Jurisdiction::By, "RU" => Jurisdiction::Ru, "EAEU" => Jurisdiction::Eaeu)?,
        "mandatory" => sc.mandatory_level => kw_enum!(s, "mandatory", "mandatory" => ir::MandatoryLevel::Mandatory, "voluntary" => ir::MandatoryLevel::Voluntary, "recommended" => ir::MandatoryLevel::Recommended)?,
        "lifecycle" => sc.lifecycle_scope => delim(s, "[]", ir::MAX_META_LIST_ITEMS, |x| kw_enum!(x, "lifecycle", "new_build" => LifecycleScope::NewBuild, "reconstruction" => LifecycleScope::Reconstruction, "overhaul" => LifecycleScope::Overhaul))?,
        "effective_from" => sc.effective_from => cut_date(s)?, "effective_until" => sc.effective_until => cut_date(s)?,
        "facility" => sc.facility_scope => parse_ont_scope(s)?, "subject" => sc.subject_scope => parse_ont_scope(s)?,
    });
    Ok(sc)
}
/// Разбирает раздел `chapter "<id>" { scope? (clause | rule)* }`.
fn parse_chapter(
    i: &mut &str,
    b: &mut ExprBudget,
    r_tot: &mut usize,
    cl_tot: &mut usize,
) -> PRes<ast::DslChapter> {
    let id = cut_str(i)?;
    cut_sym(i, "{", "`{`")?;
    let scope = opt_p!(opt_kw; i, "scope", parse_scope(i));
    let (mut clauses, mut rules) = (Vec::new(), Vec::new());
    while more(i, "}")? {
        match cut_id(i, "clause/rule/`}`")?.as_str() {
            "clause" => clauses.push(parse_clause(i, b, r_tot, cl_tot)?),
            "rule" => rules.push(parse_rule(i, b, r_tot)?),
            _ => return Err(lx::cut_msg("ожидался `clause` или `rule`")),
        }
    }
    cut_sym(i, "}", "`}`")?;
    Ok(st!(ast::DslChapter; id, scope, clauses, rules))
}
/// Разбирает пункт `clause "<id>" { scope? rule* }` со сквозным лимитом `MAX_RULES_PER_PKG`.
fn parse_clause(
    i: &mut &str,
    b: &mut ExprBudget,
    r_tot: &mut usize,
    cl_tot: &mut usize,
) -> PRes<ast::DslClause> {
    ensure(*cl_tot < ir::MAX_RULES_PER_PKG, "лимит числа пунктов")?;
    *cl_tot += 1;
    let id = cut_str(i)?;
    cut_sym(i, "{", "`{`")?;
    let scope = opt_p!(opt_kw; i, "scope", parse_scope(i));
    let mut rules = Vec::new();
    while more(i, "}")? {
        cut_kw(i, "rule", "`rule` или `}`")?;
        rules.push(parse_rule(i, b, r_tot)?);
    }
    cut_sym(i, "}", "`}`")?;
    Ok(st!(ast::DslClause; id, scope, rules))
}
/// Разбирает производное свойство `derived <prop> on <scope> { span, expr }`.
fn parse_derived(i: &mut &str, b: &mut ExprBudget) -> PRes<ast::DslDerived> {
    let prop_code = cut_id(i, "код derived")?;
    cut_kw(i, "on", "`on`")?;
    let owner_scope = parse_ont_scope(i)?;
    let (mut span, mut expr) = (None, None);
    kv_fields!(i, "{}", false, s, "поле derived", {
        "span" => span => cut_str(s)?, "expr" => expr => parse_expr(s, b)?,
    });
    let (source_span, expr) = (req!(span; "нет span"), req!(expr; "нет expr"));
    Ok(st!(ast::DslDerived; prop_code, owner_scope, source_span, expr))
}
/// Разбирает таблицу `SmartTables v3` после слова `table`.
fn parse_table(i: &mut &str, b: &mut ExprBudget) -> PRes<ast::DslTable> {
    use {ir::BonusDirection as Bd, ir::ModifierPolicy as Mp};
    let id = cut_str(i)?;
    let (mut span, mut axes, mut interp, mut out) = (None, None, None, None);
    let (mut policy, mut entries, mut mods) = (None, None, None);
    let dir = |x: &mut &str| kw_enum!(x, "max/min", "max" => Bd::Maximize, "min" => Bd::Minimize);
    kv_fields!(i, "{}", false, s, "поле table", {
        "span" => span => cut_str(s)?, "axes" => axes => delim(s, "[]", ir::MAX_TABLE_AXES, parse_axis)?,
        "interpolation" => interp => parse_interp(s)?, "output" => out => parse_output(s)?,
        "policy" => policy => match cut_id(s, "политика")?.as_str() {
            "cumulative" => Mp::Cumulative, "first_match" => Mp::FirstMatch,
            "best_of" => parens(s, dir).map(Mp::BestOf)?, _ => return Err(lx::cut_msg("политика")),
        },
        "entries" => entries => delim(s, "[]", ir::MAX_TABLE_ENTRIES, |x| parse_entry(x, b))?,
        "modifiers" => mods => delim(s, "[]", ir::MAX_MODIFIERS_PER_TABLE, |x| parse_mod(x, b))?,
    });
    Ok(st!(ast::DslTable;
        id, source_span: req!(span; "нет span"), axes: req!(axes; "нет axes"),
        interpolation: interp.unwrap_or(ir::InterpolationMode::ExactMatch), output_type: req!(out; "нет output"),
        modifier_policy: policy.unwrap_or(Mp::Cumulative),
        entries: entries.unwrap_or_default(), modifiers: mods.unwrap_or_default(),
    ))
}
/// Разбирает ось `name: mode domain (unit u)?` (Fail-Closed для режима `ontology`).
fn parse_axis(i: &mut &str) -> PRes<ast::DslAxis> {
    use {ast::DslDomain as D, ir::AxisMatchMode as M};
    let name = cut_id(i, "имя оси")?;
    cut_sym(i, ":", "`:`")?;
    let mode_kw = cut_id(i, "режим оси")?;
    let (match_mode, domain) = if mode_kw == "ontology" {
        // При режиме `ontology` допустим только домен `ontology(...)` (или сокращённо `ontology(...)`).
        if !opt_sym(i, "(")? {
            cut_kw(i, "ontology", "`ontology(...)`")?;
            cut_sym(i, "(", "`(`")?;
        }
        let sc = parse_ont_scope(i)?;
        cut_sym(i, ")", "`)`")?;
        (M::Exact, D::Ontology(sc))
    } else {
        let match_mode = match mode_kw.as_str() {
            "exact" => M::Exact,
            "range" => M::Range,
            "interpolate" => M::Interpolate,
            _ => return Err(lx::cut_msg("режим оси")),
        };
        let domain = match cut_id(i, "домен оси")?.as_str() {
            "int" => {
                let (min, max) = parse_int_iv(i)?;
                st!(D::IntRange; min, max)
            }
            "rational" => {
                let (min, max, a, c) = parse_rat_iv(i)?;
                st!(D::RationalRange; min, max, inclusive_min: a, inclusive_max: c)
            }
            "enum" => st!(D::EnumSet; values: delim(i, "{}", ir::MAX_IN_SET_ITEMS, cut_enum)?),
            "bool" => D::BoolDomain,
            "ontology" => D::Ontology(parens(i, parse_ont_scope)?),
            _ => return Err(lx::cut_msg("домен оси")),
        };
        (match_mode, domain)
    };
    Ok(st!(ast::DslAxis; name, match_mode, domain, unit: opt_p!(opt_kw; i, "unit", cut_unit(i))))
}
/// Разбирает режим интерполяции таблицы `InterpolationMode`.
fn parse_interp(i: &mut &str) -> PRes<ir::InterpolationMode> {
    use {ir::InterpolationMode as Im, ir::SimplicialDiagonal as Sd};
    let idx = |s: &mut &str| usize::try_from(cut_u32(s)?).map_err(|_| lx::cut_msg("индекс"));
    let pair = |s: &mut &str| -> PRes<(usize, usize)> {
        let x = idx(s)?;
        cut_sym(s, ",", "`,`")?;
        Ok((x, idx(s)?))
    };
    let bi = |(axis_x, axis_y)| st!(Im::Interpolate2DBilinear; axis_x, axis_y);
    match cut_id(i, "интерполяция")?.as_str() {
        "exact" => Ok(Im::ExactMatch),
        "linear_1d" => parens(i, idx).map(|axis| st!(Im::Interpolate1D; axis)),
        "simplicial_2d" => parens(i, |s| {
            let (axis_x, axis_y) = pair(s)?;
            cut_sym(s, ",", "`,`")?;
            let diagonal = kw_enum!(s, "main/anti", "main" => Sd::Main, "anti" => Sd::Anti)?;
            Ok(st!(Im::Interpolate2DSimplicial; axis_x, axis_y, diagonal))
        }),
        "bilinear_2d" => parens(i, pair).map(bi),
        _ => Err(lx::cut_msg("интерполяция")),
    }
}
/// Разбирает выходной тип таблицы `DslOutputType`.
fn parse_output(i: &mut &str) -> PRes<ast::DslOutputType> {
    use ast::DslOutputType as O;
    let qu = |s: &mut &str| -> PRes<(PhysicalQuantity, UnitOfMeasure)> {
        parens(s, |x| {
            let c = cut_id(x, "размерность")?;
            let q = units::parse_quantity_code(&c).ok_or_else(|| lx::cut_msg("размерность СИ"))?;
            cut_sym(x, ",", "`,`")?;
            let u = cut_unit(x)?;
            ensure(u.is_compatible_with(q), "несовместимая единица")?;
            Ok((q, u))
        })
    };
    match cut_id(i, "выходной тип")?.as_str() {
        "quantity" => qu(i).map(|(quantity, unit)| st!(O::Quantity; quantity, unit)),
        "range" => qu(i).map(|(quantity, unit)| st!(O::Range; quantity, unit)),
        "int" => Ok(O::Int),
        "bool" => Ok(O::Bool),
        "string" => Ok(O::String),
        "date" => Ok(O::Date),
        "fire_rating" => Ok(O::FireRating),
        "enum" => Ok(st!(O::Enum; allowed_values: delim(i, "{}", ir::MAX_IN_SET_ITEMS, cut_enum)?)),
        _ => Err(lx::cut_msg("выходной тип")),
    }
}
/// Разбирает запись таблицы `(key1, ...) => cell`.
fn parse_entry(i: &mut &str, b: &mut ExprBudget) -> PRes<ast::DslEntry> {
    use ast::DslAxisKey as K;
    let keys = delim(i, "()", ir::MAX_TABLE_AXES, |s| {
        let saved = *s;
        if let Ok(w) = lx::ident(s) {
            match w.as_str() {
                "range" => {
                    let (min, max, a, c) = parse_rat_iv(s)?;
                    return Ok(st!(K::RationalRange; min, max, inclusive_min: a, inclusive_max: c));
                }
                "int_range" => {
                    let (min, max) = parse_int_iv(s)?;
                    return Ok(st!(K::IntRange; min, max));
                }
                "ontology" => return parens(s, parse_ont_scope).map(K::Ontology),
                _ => *s = saved,
            }
        }
        cut_lit(s).map(K::Exact)
    })?;
    cut_sym(i, "=>", "`=>`")?;
    Ok(st!(ast::DslEntry; keys, cell: parse_cell(i, b)?))
}
/// Разбирает ячейку `DslCell` (`NN`/`not_regulated`, `PROHIBITED`/`prohibited` и др.).
fn parse_cell(i: &mut &str, b: &mut ExprBudget) -> PRes<ast::DslCell> {
    use ast::DslCell as C;
    let saved = *i;
    if let Ok(w) = lx::ident(i) {
        match w.as_str() {
            "not_regulated" | "NN" => return Ok(C::NotRegulated),
            "prohibited" | "PROHIBITED" => return Ok(C::Prohibited),
            "range" => {
                let (min, max, a, c) = parse_rat_iv(i)?;
                ensure(a && c, "нужно `[..]`")?;
                return Ok(st!(C::Range; min, max));
            }
            "formula" => return parens(i, |s| parse_expr(s, b)).map(C::Formula),
            "cross_ref" => return parens(i, cut_str).map(C::CrossRef),
            _ => *i = saved,
        }
    }
    cut_lit(i).map(C::Value)
}
/// Разбирает модификатор таблицы `DslModifier` и его операцию `DslModifierOp`.
fn parse_mod(inp: &mut &str, bud: &mut ExprBudget) -> PRes<ast::DslModifier> {
    use ast::DslModifierOp as Op;
    let id = cut_str(inp)?;
    let (mut note, mut when, mut op) = (None, None, None);
    kv_fields!(inp, "{}", false, s, "поле модификатора", {
        "note" => note => cut_str(s)?, "when" => when => parse_expr(s, bud)?,
        "op" => op => match cut_id(s, "операция")?.as_str() {
            "scale" => parens(s, cut_rat).map(Op::Scale)?,
            "add" => parens(s, cut_rat).map(Op::Add)?,
            "override" => parens(s, |x| parse_cell(x, bud)).map(Op::OverrideCell)?,
            "clamp" => {
                let (mut min, mut max) = (None, None);
                kv_fields!(s, "()", false, x, "clamp", { "min" => min => cut_rat(x)?, "max" => max => cut_rat(x)? });
                ensure(min.is_some() || max.is_some(), "clamp требует min/max")?;
                st!(Op::Clamp; min, max)
            }
            _ => return Err(lx::cut_msg("операция модификатора")),
        },
    });
    let (source_note, when, op) = (
        req!(note; "нет note"),
        req!(when; "нет when"),
        req!(op; "нет op"),
    );
    Ok(st!(ast::DslModifier; id, source_note, when, op))
}
/// Промежуточное тело правила до присоединения альтернатив и требуемых доказательств.
enum RawBody {
    /// Булево утверждение `assert`.
    A(ast::DslExpr),
    /// Табличная проверка `check_table`.
    T(String, Vec<ast::DslExpr>, ir::TableCmpOp, ast::DslExpr),
    /// Ручная проверка `manual`.
    M(String),
}
/// Разбирает нормативное правило `rule "<id>" { ... }` после ключевого слова `rule`.
fn parse_rule(inp: &mut &str, bud: &mut ExprBudget, tot: &mut usize) -> PRes<ast::DslRule> {
    use ast::DslRuleBody as Rb;
    ensure(*tot < ir::MAX_RULES_PER_PKG, "лимит числа правил")?;
    *tot += 1;
    let id = cut_str(inp)?;
    let (mut cl, mut sp, mut vf, mut md, mut rk) = (None, None, None, None, None);
    let (mut sc, mut wh, mut ex, mut ov) = (None, None, None, None);
    let (mut bd, mut ev, mut al, mut sb) = (None, None, None, None);
    kv_fields!(inp, "{}", true, s, "поле rule", {
        "scope" => sc => parse_scope(s)?, "clause" => cl => cut_str(s)?, "span" => sp => cut_str(s)?,
        "verifiability" => vf => kw_enum!(s, "verifiability", "executable_native" => Cv::ExecutableNative, "requires_calc_artifact" => Cv::RequiresCalcArtifact, "document_only" => Cv::DocumentOnly, "definition_or_scope" => Cv::DefinitionOrScope)?,
        "modality" => md => kw_enum!(s, "modality", "must" => Dm::Must, "must_not" => Dm::MustNot, "may" => Dm::May, "recommended" => Dm::Recommended)?,
        "authority_rank" => rk => u16::try_from(cut_u32(s)?).map_err(|_| lx::cut_msg("u16"))?,
        "when" => wh => parse_expr(s, bud)?, "exclude_when" => ex => parse_expr(s, bud)?,
        "overrides" => ov => delim(s, "[]", ir::MAX_META_LIST_ITEMS, cut_str)?,
        "assert" => bd => RawBody::A(parse_expr(s, bud)?), "check_table" => bd => parse_check_table(s, bud)?,
        "manual" => bd => RawBody::M(cut_str(s)?),
        "evidence" => ev => delim(s, "[]", ir::MAX_META_LIST_ITEMS, cut_str)?,
        "alternatives" => al => delim(s, "[]", ir::MAX_ALTERNATIVE_BRANCHES, |x| parse_expr(x, bud))?,
        "substantiations" => sb => delim(s, "[]", ir::MAX_META_LIST_ITEMS, |x| kw_enum!(x, "substantiation", "fire_risk_calculation" => Sk::FireRiskCalculation, "special_technical_conditions" => Sk::SpecialTechnicalConditions, "test_protocol" => Sk::TestProtocol, "modeling_report" | "simulation_study" => Sk::ModelingReport, "expert_opinion" | "expert_conclusion" => Sk::ExpertOpinion))?,
    });
    let raw = req!(bd; "нет assert/check_table/manual");
    let def = matches!(raw, RawBody::M(_)).then_some(Cv::DocumentOnly);
    let ver = vf.or(def).unwrap_or(Cv::ExecutableNative);
    let body = match raw {
        RawBody::M(instruction_ru) => {
            ensure(al.is_none() && sb.is_none(), "manual без alternatives")?;
            st!(Rb::ManualCheck; instruction_ru, required_evidence: ev.unwrap_or_default())
        }
        RawBody::A(target) => {
            ensure(ev.is_none(), "evidence только для manual")?;
            let alternatives = st!(ast::DslAlternatives; branches: al.unwrap_or_default(), allowed_substantiations: sb.unwrap_or_default());
            st!(Rb::Assertion; target, alternatives)
        }
        RawBody::T(table_id, args, cmp, target_expr) => {
            ensure(ev.is_none(), "evidence только для manual")?;
            let alternatives = st!(ast::DslAlternatives; branches: al.unwrap_or_default(), allowed_substantiations: sb.unwrap_or_default());
            st!(Rb::TableCheck; table_id, args, cmp, target_expr, alternatives)
        }
    };
    Ok(st!(ast::DslRule;
        id, clause_id: req!(cl; "нет clause"), source_span: req!(sp; "нет span"),
        verifiability: ver, modality: req!(md; "нет modality"), authority_rank: rk.unwrap_or(0),
        scope: sc, context: wh, exclude_when: ex, overrides: ov.unwrap_or_default(), body,
    ))
}
/// Разбирает `check_table: <target_expr> <cmp> "<id>"(args...)` в естественном порядке операндов.
fn parse_check_table(i: &mut &str, b: &mut ExprBudget) -> PRes<RawBody> {
    use ir::TableCmpOp as Tc;
    let target = parse_expr_min_bp(i, 11, b)?;
    lx::ws(i)?;
    let ops: &[(&str, Tc)] = tbl!(("==", Tc::Eq); ("!=", Tc::Neq); ("<=", Tc::Le); (">=", Tc::Ge); ("<", Tc::Lt); (">", Tc::Gt));
    let cmp = if let Some(&(s, op)) = ops.iter().find(|(s, _)| i.starts_with(s)) {
        *i = &i[s.len()..];
        op
    } else {
        kw_enum!(i, "оператор check_table", "meets_fire_rating" => Tc::MeetsFireRating, "in_range" => Tc::InRange)?
    };
    let tid = cut_str(i)?;
    let args = delim(i, "()", ir::MAX_TABLE_AXES, |s| parse_expr(s, b))?;
    Ok(RawBody::T(tid, args, cmp, target))
}
