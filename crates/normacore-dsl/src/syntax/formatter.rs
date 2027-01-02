//! Канонический форматировщик AST текстового языка `Rule DSL` (`.ncdsl`).
//!
//! Гарантирует строгое соответствие EBNF-грамматике, детерминированный вывод с LF,
//! точный round-trip (`parse_dsl(&format_dsl(&ast)) == Ok(ast)`) и идемпотентность.

use std::fmt::Write;

use normacore_core::{
    DeonticModality, ExactRational, FireResistanceRating, Jurisdiction, LifecycleScope,
    PhysicalQuantity, RoundMode, SubstantiationKind, UnitOfMeasure,
};

use crate::ir::{
    AggregateOp, AggregationScope, AxisMatchMode, BinaryOp, BonusDirection, ClauseVerifiability,
    InterpolationMode, MandatoryLevel, ModifierPolicy, SimplicialDiagonal, SpatialLocality,
    TableCmpOp, UnaryOp,
};
use crate::syntax::ast as a;
use crate::syntax::units::{
    project_field_meta, quantity_dsl_code, site_field_meta, spatial_pred_meta, unit_dsl_code,
};

/// Определяет компактные `const fn` отображения перечислений в DSL-токены.
macro_rules! dsl_maps {
    ($(fn $n:ident($t:ty) { $($p:pat => $v:literal),+ };)+) => {
        $(const fn $n(v: $t) -> &'static str { match v { $($p => $v),+ } })+
    };
}
/// Исчерпывающий компактный `match` для многопольных вариантов AST без раздувания строк.
macro_rules! m {
    ($e:expr; $($p:pat $(if $g:expr)? => $b:expr),+ $(,)?) => {
        match $e { $($p $(if $g)? => $b),+ }
    };
}

/// Форматирует символический AST пакета `DslPackage` в канонический текст `.ncdsl` (LF).
#[must_use]
pub fn format_dsl(pkg: &a::DslPackage) -> String {
    let d = &pkg.document;
    let (id, c, t) = (qstr(&d.doc_id), qstr(&d.code), qstr(&d.title_ru));
    let refs = join(&d.references, ", ", |s| qstr(s));
    let doc = format!("document {id} {{\n  code: {c},\n  title: {t},\n  references: [{refs}],\n}}");
    let ds = &pkg.document_scope;
    let dsc = fmt_scope(
        0,
        false,
        &a::DslPartialScope {
            jurisdiction: Some(ds.jurisdiction),
            mandatory_level: Some(ds.mandatory_level),
            lifecycle_scope: Some(ds.lifecycle_scope.clone()),
            effective_from: ds.effective_from,
            effective_until: ds.effective_until,
            facility_scope: ds.facility_scope.clone(),
            subject_scope: ds.subject_scope.clone(),
        },
    );
    let mut parts = vec![doc, dsc];
    parts.extend(pkg.derived.iter().map(|x| {
        let (p, on, sp, ex) = (
            &x.prop_code,
            fmt_ont(&x.owner_scope),
            qstr(&x.source_span),
            fmt_expr(&x.expr, 0),
        );
        format!("derived {p} on {on} {{\n  span: {sp},\n  expr: {ex},\n}}")
    }));
    parts.extend(pkg.tables.iter().map(fmt_table));
    parts.extend(pkg.chapters.iter().map(|ch| fmt_chapter(ch, 0)));
    parts.extend(pkg.clauses.iter().map(|cl| fmt_clause(cl, 0)));
    parts.extend(pkg.rules.iter().map(|r| fmt_rule(r, 0)));
    format!("{}\n", parts.join("\n\n"))
}
/// Соединяет отформатированные элементы среза разделителем `sep`.
fn join<T>(xs: &[T], sep: &str, f: impl Fn(&T) -> String) -> String {
    xs.iter().map(f).collect::<Vec<_>>().join(sep)
}
/// Форматирует опциональное значение в строку (или пустую строку при `None`).
fn opt_s<T>(v: Option<T>, f: impl FnOnce(T) -> String) -> String {
    v.map_or_else(String::new, f)
}
/// Возвращает `t` при `cond == true`, иначе `f`.
fn pick<T>(cond: bool, t: T, f: T) -> T {
    if cond { t } else { f }
}
/// Экранирует строковый литерал в двойных кавычках (`\"`, `\\`, `\n`, `\t`, `\r`).
fn qstr(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        let esc = m! { ch; '"' => "\\\"", '\\' => "\\\\", '\n' => "\\n", '\t' => "\\t", '\r' => "\\r", c => { out.push(c); continue; } };
        out.push_str(esc);
    }
    out.push('"');
    out
}
/// Форматирует область онтологии `include - exclude with req without exc`.
fn fmt_ont(sc: &a::DslOntologyScope) -> String {
    let g = |xs: &[String]| {
        if let [x] = xs {
            x.clone()
        } else {
            format!("[{}]", xs.join(", "))
        }
    };
    let mut out = g(&sc.include_classes);
    for (kw, xs) in [
        (" - ", &sc.exclude_classes),
        (" with ", &sc.required_roles),
        (" without ", &sc.excluded_roles),
    ] {
        if !xs.is_empty() {
            let _ = write!(out, "{kw}{}", g(xs));
        }
    }
    out
}
/// Форматирует рациональный интервал `[lo..hi]` / `(lo..hi)` с префиксом `pre`.
fn rrng(pre: &str, lo: &ExactRational, hi: &ExactRational, a: bool, b: bool) -> String {
    format!("{pre}{}{lo}..{hi}{}", pick(a, '[', '('), pick(b, ']', ')'))
}
/// Форматирует блок `scope { ... }` (сохраняет пустой `scope {}` для round-trip).
fn fmt_scope(n: usize, comma: bool, s: &a::DslPartialScope) -> String {
    let (p, k, end) = ("  ".repeat(n), "  ".repeat(n + 1), pick(comma, "},", "}"));
    let ls: Vec<_> = [
        s.jurisdiction
            .map(|v| format!("{k}jurisdiction: {},", jur_code(v))),
        s.mandatory_level
            .map(|v| format!("{k}mandatory: {},", mand_code(v))),
        s.lifecycle_scope.as_deref().map(|xs| {
            format!(
                "{k}lifecycle: [{}],",
                join(xs, ", ", |l| lc_code(*l).into())
            )
        }),
        s.effective_from.map(|v| format!("{k}effective_from: {v},")),
        s.effective_until
            .map(|v| format!("{k}effective_until: {v},")),
        s.facility_scope
            .as_ref()
            .map(|sc| format!("{k}facility: {},", fmt_ont(sc))),
        s.subject_scope
            .as_ref()
            .map(|sc| format!("{k}subject: {},", fmt_ont(sc))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if ls.is_empty() {
        return format!("{p}scope {{}}{}", pick(comma, ",", ""));
    }
    format!("{p}scope {{\n{}\n{p}{end}", ls.join("\n"))
}
/// Форматирует таблицу `SmartTables v3`.
fn fmt_table(t: &a::DslTable) -> String {
    use InterpolationMode as Im;
    let axes = join(&t.axes, "\n", |x| format!("    {},", fmt_axis(x)));
    let entries = join(&t.entries, "\n", |e| {
        let (ks, c) = (join(&e.keys, ", ", fmt_akey), fmt_cell(&e.cell));
        format!("    ({ks}) => {c},")
    });
    let interp = m! { t.interpolation;
        Im::ExactMatch => "exact".into(),
        Im::Interpolate1D { axis } => format!("linear_1d({axis})"),
        Im::Interpolate2DSimplicial { axis_x: x, axis_y: y, diagonal: d } => format!("simplicial_2d({x}, {y}, {})", pick(d == SimplicialDiagonal::Main, "main", "anti")),
        Im::Interpolate2DBilinear { axis_x: x, axis_y: y } => format!("bilinear_2d({x}, {y})"),
    };
    let mut ls = vec![
        format!("  span: {},", qstr(&t.source_span)),
        format!("  axes: [\n{axes}\n  ],"),
        format!("  interpolation: {interp},"),
        format!("  output: {},", fmt_out_ty(&t.output_type)),
        format!("  policy: {},", policy_code(t.modifier_policy)),
        format!("  entries: [\n{entries}\n  ],"),
    ];
    if !t.modifiers.is_empty() {
        let ms = join(&t.modifiers, "\n", fmt_modifier);
        ls.push(format!("  modifiers: [\n{ms}\n  ],"));
    }
    format!("table {} {{\n{}\n}}", qstr(&t.id), ls.join("\n"))
}
/// Форматирует ось таблицы `name: mode domain [unit u]`.
fn fmt_axis(ax: &a::DslAxis) -> String {
    use a::DslDomain as D;
    let dom = m! { &ax.domain;
        D::IntRange { min, max } => format!("int [{min}..{max}]"),
        D::RationalRange { min, max, inclusive_min: a, inclusive_max: b } => rrng("rational ", min, max, *a, *b),
        D::EnumSet { values: vs } => format!("enum {{ {} }}", join(vs, ", ", |v| format!("@{v}"))),
        D::BoolDomain => "bool".into(),
        D::Ontology(sc) => format!("ontology({})", fmt_ont(sc)),
    };
    let u = opt_s(ax.unit, |u| format!(" unit {}", unit_dsl_code(u)));
    format!("{}: {} {dom}{u}", ax.name, ax_mode_code(ax.match_mode))
}
/// Форматирует тип результата таблицы.
fn fmt_out_ty(ty: &a::DslOutputType) -> String {
    use a::DslOutputType as O;
    let qu = |k, q, u| format!("{k}({}, {})", quantity_dsl_code(q), unit_dsl_code(u));
    m! { ty;
        O::Quantity { quantity: q, unit: u } => qu("quantity", *q, *u),
        O::Range { quantity: q, unit: u } => qu("range", *q, *u),
        O::Int => "int".into(), O::Bool => "bool".into(), O::String => "string".into(),
        O::Date => "date".into(), O::FireRating => "fire_rating".into(),
        O::Enum { allowed_values: vs } => format!("enum {{ {} }}", join(vs, ", ", |v| format!("@{v}"))),
    }
}
/// Форматирует ключ оси таблицы.
fn fmt_akey(k: &a::DslAxisKey) -> String {
    use a::DslAxisKey as K;
    m! { k;
        K::Exact(l) => fmt_lit(l),
        K::RationalRange { min, max, inclusive_min: a, inclusive_max: b } => rrng("range ", min, max, *a, *b),
        K::IntRange { min, max } => format!("int_range [{min}..{max}]"),
        K::Ontology(sc) => format!("ontology({})", fmt_ont(sc)),
    }
}
/// Форматирует значение ячейки `DslCell`.
fn fmt_cell(c: &a::DslCell) -> String {
    use a::DslCell as C;
    m! { c;
        C::Value(l) => fmt_lit(l), C::Range { min, max } => format!("range [{min}..{max}]"),
        C::NotRegulated => "NN".into(), C::Prohibited => "PROHIBITED".into(),
        C::Formula(e) => format!("formula({})", fmt_expr(e, 0)),
        C::CrossRef(cl) => format!("cross_ref({})", qstr(cl)),
    }
}
/// Форматирует сноску-модификатор таблицы.
fn fmt_modifier(md: &a::DslModifier) -> String {
    use a::DslModifierOp as Op;
    let op = m! { &md.op;
        Op::Scale(k) => format!("scale({k})"), Op::Add(d) => format!("add({d})"),
        Op::OverrideCell(c) => format!("override({})", fmt_cell(c)),
        Op::Clamp { min, max } => {
            let ps: Vec<_> = [min.as_ref().map(|v| format!("min: {v}")), max.as_ref().map(|v| format!("max: {v}"))].into_iter().flatten().collect();
            format!("clamp({})", ps.join(", "))
        },
    };
    let (id, nt, wh) = (qstr(&md.id), qstr(&md.source_note), fmt_expr(&md.when, 0));
    format!("    {id} {{\n      note: {nt},\n      when: {wh},\n      op: {op},\n    }},")
}
/// Форматирует раздел документа `chapter "..." { ... }`.
fn fmt_chapter(ch: &a::DslChapter, n: usize) -> String {
    let mut xs: Vec<_> = ch.clauses.iter().map(|c| fmt_clause(c, n + 1)).collect();
    xs.extend(ch.rules.iter().map(|r| fmt_rule(r, n + 1)));
    fmt_block("chapter", &ch.id, ch.scope.as_ref(), &xs, n)
}
/// Форматирует пункт документа `clause "..." { ... }`.
fn fmt_clause(cl: &a::DslClause, n: usize) -> String {
    let xs: Vec<_> = cl.rules.iter().map(|r| fmt_rule(r, n + 1)).collect();
    fmt_block("clause", &cl.id, cl.scope.as_ref(), &xs, n)
}
/// Форматирует контейнер `chapter` или `clause` с опциональным `scope`.
fn fmt_block(
    kw: &str,
    id: &str,
    sc: Option<&a::DslPartialScope>,
    xs: &[String],
    n: usize,
) -> String {
    let p = "  ".repeat(n);
    let sc_s = sc.map(|s| fmt_scope(n + 1, false, s));
    let body: Vec<&str> = sc_s
        .as_deref()
        .into_iter()
        .chain(xs.iter().map(String::as_str))
        .collect();
    if body.is_empty() {
        return format!("{p}{kw} {} {{}}", qstr(id));
    }
    format!("{p}{kw} {} {{\n{}\n{p}}}", qstr(id), body.join("\n"))
}
/// Форматирует нормативное правило `rule "..." { ... }`.
fn fmt_rule(rule: &a::DslRule, indent: usize) -> String {
    use a::DslRuleBody as B;
    let (pad, inner) = ("  ".repeat(indent), "  ".repeat(indent + 1));
    let e0 = |e: &a::DslExpr| fmt_expr(e, 0);
    let mut ls = vec![
        format!("{inner}clause: {},", qstr(&rule.clause_id)),
        format!("{inner}span: {},", qstr(&rule.source_span)),
        format!("{inner}verifiability: {},", verif_code(rule.verifiability)),
        format!("{inner}modality: {},", mod_code(rule.modality)),
        format!("{inner}authority_rank: {},", rule.authority_rank),
    ];
    if let Some(sc) = &rule.scope {
        ls.push(fmt_scope(indent + 1, true, sc));
    }
    if let Some(ctx_e) = &rule.context {
        ls.push(format!("{inner}when: {},", e0(ctx_e)));
    }
    if let Some(exc_e) = &rule.exclude_when {
        ls.push(format!("{inner}exclude_when: {},", e0(exc_e)));
    }
    if !rule.overrides.is_empty() {
        let ov = join(&rule.overrides, ", ", |s| qstr(s));
        ls.push(format!("{inner}overrides: [{ov}],"));
    }
    let alts = m! { &rule.body;
        B::Assertion { target, alternatives } => { ls.push(format!("{inner}assert: {},", e0(target))); Some(alternatives) },
        B::TableCheck { table_id: tid, args, cmp, target_expr: te, alternatives } => {
            ls.push(format!("{inner}check_table: {} {} {}({}),", fmt_expr(te, 6), tcmp_code(*cmp), qstr(tid), join(args, ", ", e0)));
            Some(alternatives)
        },
        B::ManualCheck { instruction_ru: ins, required_evidence: ev } => {
            ls.push(format!("{inner}manual: {},", qstr(ins)));
            if !ev.is_empty() { ls.push(format!("{inner}evidence: [{}],", join(ev, ", ", |s| qstr(s)))); }
            None
        },
    };
    if let Some(alt_s) = alts {
        if !alt_s.branches.is_empty() {
            let bs = join(&alt_s.branches, ", ", e0);
            ls.push(format!("{inner}alternatives: [{bs}],"));
        }
        if !alt_s.allowed_substantiations.is_empty() {
            let subs = join(&alt_s.allowed_substantiations, ", ", |x| {
                subst_code(*x).into()
            });
            ls.push(format!("{inner}substantiations: [{subs}],"));
        }
    }
    format!(
        "{pad}rule {} {{\n{}\n{pad}}}",
        qstr(&rule.id),
        ls.join("\n")
    )
}
/// Форматирует константный литерал `DslLit` с гарантией точного round-trip.
fn fmt_lit(lit: &a::DslLit) -> String {
    use a::DslLit as L;
    let q = |v: &ExactRational, u| {
        let suf = pick(u == UnitOfMeasure::Percent, "", " ");
        format!("{v}{suf}{}", unit_dsl_code(u))
    };
    m! { lit;
        L::Int(n) => n.to_string(),
        L::Rational(r) if r.is_integer() => format!("{r}/1"),
        L::Rational(r) => r.to_string(),
        L::Quantity { value: v, quantity: pq, unit: u } if u.quantity() == *pq => q(v, *u),
        L::Quantity { value: v, quantity: PhysicalQuantity::Slope, unit: u } => format!("slope({})", q(v, *u)),
        L::Quantity { value: v, quantity: pq, unit: u } => format!("quantity({}, {v}, {})", quantity_dsl_code(*pq), unit_dsl_code(*u)),
        L::Bool(b) => pick(*b, "true", "false").into(),
        L::String(s) => qstr(s), L::Enum(c) => format!("@{c}"),
        L::Date(d) => format!("date({d})"), L::FireRating(fr) => fmt_fire_rating(*fr),
        L::Class(c) => format!("class({c})"),
    }
}
/// Форматирует предел огнестойкости `fire_rating(REI120)` / `fire_rating(R90, EI60)`.
fn fmt_fire_rating(fr: FireResistanceRating) -> String {
    let (mut out, mut prev) = (String::from("fire_rating("), None::<u16>);
    for (c, opt) in [
        ('R', fr.r),
        ('E', fr.e),
        ('I', fr.i),
        ('W', fr.w),
        ('S', fr.s),
    ] {
        if let Some(v) = opt {
            if let Some(p) = prev
                && p != v
            {
                let _ = write!(out, "{p}, ");
            }
            out.push(c);
            prev = Some(v);
        }
    }
    if let Some(p) = prev {
        let _ = write!(out, "{p}");
    }
    out.push(')');
    out
}
/// Форматирует выражение `DslExpr` с расстановкой скобок по таблице приоритетов.
fn fmt_expr(expr: &a::DslExpr, min_prec: u8) -> String {
    use a::{DslExpr as E, DslLit as L};
    let fe = fmt_expr;
    let body = m! { expr;
        E::Literal(l) => fmt_lit(l), E::SelfProp(p) => format!("self.{p}"), E::SelfClass => "self.class".into(),
        E::VarProp { var, prop } => format!("{var}.{prop}"),
        E::RelatedProp { relation: r, prop: p } => format!("self.{r}->{p}"),
        E::ProjectField(f) => format!("project.{}", project_field_meta(*f).0),
        E::SiteField(f) => format!("site.{}", site_field_meta(*f).0),
        E::HasRole(r) => format!("self.has_role({r})"), E::IsClass(c) => format!("self.is_class({c})"),
        E::Unary { op: UnaryOp::Abs, expr: e } => format!("abs({})", fe(e, 0)),
        E::Unary { op: UnaryOp::Not, expr: e } => format!("!{}", fe(e, 4)),
        E::Unary { op: UnaryOp::Neg, expr: e } => {
            let nl = matches!(e.as_ref(), E::Literal(L::Int(_) | L::Rational(_) | L::Quantity { .. }) | E::Unary { op: UnaryOp::Neg | UnaryOp::Not, .. });
            if nl || expr_prec(e) < 9 { format!("-({})", fe(e, 0)) } else { format!("-{}", fe(e, 9)) }
        },
        E::Binary { op, left: l, right: r } => {
            let p = binary_prec(*op);
            let (lp, rp) = m! { op;
                BinaryOp::Implies => (p + 1, p),
                BinaryOp::Or | BinaryOp::And | BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => (p, p + 1),
                _ => (p + 1, p + 1),
            };
            format!("{} {} {}", fe(l, lp), bin_code(*op), fe(r, rp))
        },
        E::Round { expr: e, step, unit, mode } => format!("round({}, {step}{}, {})", fe(e, 0), opt_s(*unit, |u| format!(", {}", unit_dsl_code(u))), round_code(*mode)),
        E::If { cond: c, then_branch: t, else_branch: e } => format!("if {} then {} else {}", fe(c, 1), fe(t, 1), fe(e, 0)),
        E::InRange { expr: e, min: a, max: b, inclusive_min: ia, inclusive_max: ib } => format!("{} in {}{}..{}{}", fe(e, 6), pick(*ia, '[', '('), fe(a, 6), fe(b, 6), pick(*ib, ']', ')')),
        E::InSet { expr: e, values: vs } => format!("{} in {{{}}}", fe(e, 6), join(vs, ", ", fmt_lit)),
        E::TableLookup { table_id: id, args } => format!(
            "table({}{})",
            qstr(id),
            args.iter().fold(String::new(), |mut acc, x| {
                let _ = write!(acc, ", {}", fe(x, 0));
                acc
            })
        ),
        E::Aggregate { op, var, target_scope: ts, via_relation: vr, agg_scope: ag, group_by: gb, filter: fl, body: bd, result_unit: ru } => {
            let via = opt_s(vr.as_deref(), |r| format!(" via {r}"));
            let grp = opt_s(gb.as_deref(), |g| format!(" group_by {g}"));
            let flt = opt_s(fl.as_deref(), |f| format!(" where {}", fe(f, 0)));
            let bd_s = opt_s(bd.as_deref(), |x| format!(": {}", fe(x, 0)));
            let u = opt_s(*ru, |u| format!(" unit {}", unit_dsl_code(u)));
            format!("{}({var} in {}{via} scope {}{grp}{flt}{bd_s}{u})", agg_op_code(*op), fmt_ont(ts), agg_scope_code(*ag))
        },
        E::SpatialCall { predicate: pr, locality, target_scope: ts, params } => {
            let loc = m! { locality;
                SpatialLocality::LocalTile { halo_mm: h } => format!("local_tile({h} mm)"),
                SpatialLocality::SameStorey => "same_storey".into(),
                SpatialLocality::AdjacentStorey => "adjacent_storey".into(),
                SpatialLocality::GlobalGraph => "global_graph".into(),
            };
            let tgt = opt_s(ts.as_ref(), |sc| format!(", target: {}", fmt_ont(sc)));
            let ps = params.iter().fold(String::new(), |mut acc, (k, v)| {
                let _ = write!(acc, ", {k} = {}", fe(v, 0));
                acc
            });
            format!("spatial.{}({loc}{tgt}{ps})", spatial_pred_meta(*pr).0)
        },
    };
    pick(expr_prec(expr) < min_prec, format!("({body})"), body)
}
/// Возвращает ранг приоритета выражения `DslExpr` (0 — низший, 9 — атомы).
const fn expr_prec(e: &a::DslExpr) -> u8 {
    m! { e;
        a::DslExpr::If { .. } => 0, a::DslExpr::Binary { op, .. } => binary_prec(*op),
        a::DslExpr::Unary { op: UnaryOp::Not, .. } => 4,
        a::DslExpr::InRange { .. } | a::DslExpr::InSet { .. } => 5,
        a::DslExpr::Unary { op: UnaryOp::Neg, .. } => 8, _ => 9,
    }
}
/// Возвращает ранг приоритета бинарного оператора согласно разделу 5 EBNF.
const fn binary_prec(op: BinaryOp) -> u8 {
    use BinaryOp as B;
    m! { op;
        B::Implies => 1, B::Or => 2, B::And => 3,
        B::Eq | B::Neq | B::Lt | B::Le | B::Gt | B::Ge | B::MeetsFireRating => 5,
        B::Add | B::Sub => 6, B::Mul | B::Div => 7,
    }
}

// Таблицы статических отображений перечислений `Core IR` в DSL-токены.
dsl_maps! {
    fn jur_code(Jurisdiction) { Jurisdiction::By => "BY", Jurisdiction::Ru => "RU", Jurisdiction::Eaeu => "EAEU" };
    fn mand_code(MandatoryLevel) { MandatoryLevel::Mandatory => "mandatory", MandatoryLevel::Voluntary => "voluntary", MandatoryLevel::Recommended => "recommended" };
    fn lc_code(LifecycleScope) { LifecycleScope::NewBuild => "new_build", LifecycleScope::Reconstruction => "reconstruction", LifecycleScope::Overhaul => "overhaul" };
    fn ax_mode_code(AxisMatchMode) { AxisMatchMode::Exact => "exact", AxisMatchMode::Range => "range", AxisMatchMode::Interpolate => "interpolate" };
    fn policy_code(ModifierPolicy) { ModifierPolicy::Cumulative => "cumulative", ModifierPolicy::FirstMatch => "first_match", ModifierPolicy::BestOf(BonusDirection::Maximize) => "best_of(max)", ModifierPolicy::BestOf(BonusDirection::Minimize) => "best_of(min)" };
    fn verif_code(ClauseVerifiability) { ClauseVerifiability::ExecutableNative => "executable_native", ClauseVerifiability::RequiresCalcArtifact => "requires_calc_artifact", ClauseVerifiability::DocumentOnly => "document_only", ClauseVerifiability::DefinitionOrScope => "definition_or_scope" };
    fn mod_code(DeonticModality) { DeonticModality::Must => "must", DeonticModality::MustNot => "must_not", DeonticModality::May => "may", DeonticModality::Recommended => "recommended" };
    fn tcmp_code(TableCmpOp) { TableCmpOp::Eq => "==", TableCmpOp::Neq => "!=", TableCmpOp::Lt => "<", TableCmpOp::Le => "<=", TableCmpOp::Gt => ">", TableCmpOp::Ge => ">=", TableCmpOp::MeetsFireRating => "meets_fire_rating", TableCmpOp::InRange => "in_range" };
    fn subst_code(SubstantiationKind) { SubstantiationKind::FireRiskCalculation => "fire_risk_calculation", SubstantiationKind::SpecialTechnicalConditions => "special_technical_conditions", SubstantiationKind::TestProtocol => "test_protocol", SubstantiationKind::ExpertOpinion => "expert_opinion", SubstantiationKind::ModelingReport => "modeling_report" };
    fn bin_code(BinaryOp) { BinaryOp::Add => "+", BinaryOp::Sub => "-", BinaryOp::Mul => "*", BinaryOp::Div => "/", BinaryOp::Eq => "==", BinaryOp::Neq => "!=", BinaryOp::Lt => "<", BinaryOp::Le => "<=", BinaryOp::Gt => ">", BinaryOp::Ge => ">=", BinaryOp::MeetsFireRating => "meets_fire_rating", BinaryOp::And => "&&", BinaryOp::Or => "||", BinaryOp::Implies => "=>" };
    fn round_code(RoundMode) { RoundMode::Floor => "floor", RoundMode::Ceil => "ceil", RoundMode::HalfUp => "half_up", RoundMode::HalfEven => "half_even" };
    fn agg_op_code(AggregateOp) { AggregateOp::All => "all", AggregateOp::Any => "any", AggregateOp::Count => "count", AggregateOp::Sum => "sum", AggregateOp::Min => "min", AggregateOp::Max => "max" };
    fn agg_scope_code(AggregationScope) { AggregationScope::PerSpace => "per_space", AggregationScope::PerStorey => "per_storey", AggregationScope::PerFireCompartment => "per_fire_compartment", AggregationScope::PerSection => "per_section", AggregationScope::PerFederation => "per_federation" };
}
