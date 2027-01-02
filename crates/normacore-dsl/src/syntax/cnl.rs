//! Детерминированный генератор контролируемого русского языка (CNL) из `Core IR`.
//!
//! Предназначен для верификации формализованных правил инженерами-экспертами
//! и экспертного ревью `ChangeSet` без знания синтаксиса `Rule DSL`.

use std::fmt::Write;

use normacore_core::{
    DeonticModality, FireResistanceRating, Jurisdiction, LifecycleScope, OntologyGraph,
    OntologyScope, RoundMode, SubstantiationKind, UnitOfMeasure,
};

use crate::ir::{
    AggregateOp, AggregationScope, AxisKey, BinaryOp, BonusDirection, CellValue,
    ClauseVerifiability, Expr, InterpolationMode, LiteralValue, MandatoryLevel, ModifierOp,
    ModifierPolicy, RegulatoryScope, RuleBody, RuleIr, RulePackageIr, SimplicialDiagonal,
    SmartTable, SpatialLocality, TableCmpOp, UnaryOp,
};
use crate::syntax::units::{project_field_meta, site_field_meta, spatial_pred_meta, unit_cnl_ru};

/// Определяет компактные `const fn` отображения перечислений в русские метки CNL.
macro_rules! cnl_maps {
    ($(fn $n:ident($t:ty) { $($p:pat => $v:literal),+ };)+) => {
        $(const fn $n(v: $t) -> &'static str { match v { $($p => $v),+ } })+
    };
}
/// Исчерпывающий компактный `match` для многопольных вариантов `Core IR`.
macro_rules! m {
    ($e:expr; $($p:pat $(if $g:expr)? => $b:expr),+ $(,)?) => {
        match $e { $($p $(if $g)? => $b),+ }
    };
}

/// Генерирует полное человекочитаемое описание пакета `RulePackageIr` на русском языке.
#[must_use]
pub fn to_cnl_ru(pkg: &RulePackageIr, g: &OntologyGraph) -> String {
    let (d, ds) = (&pkg.document, &pkg.document_scope);
    let mut ls = vec![format!(
        "Документ: {} — {} (код: {})",
        d.code, d.title_ru, d.doc_id
    )];
    if !d.references.is_empty() {
        ls.push(format!("Ссылочные документы: {}", d.references.join(", ")));
    }
    let fac = opt_s(ds.facility_scope.as_ref(), |s| {
        format!("; объект: {}", fmt_scope(s, g))
    });
    let sub = opt_s(ds.subject_scope.as_ref(), |s| {
        format!("; элементы: {}", fmt_scope(s, g))
    });
    ls.push(format!(
        "Область документа: {}{fac}{sub}",
        fmt_reg(&ds.regulatory)
    ));
    if !pkg.derived_properties.is_empty() {
        ls.push("\nПроизводные свойства:".into());
        for dp in &pkg.derived_properties {
            let p = lbl(
                g.property(dp.prop_id).map(|x| x.label_ru.as_str()),
                dp.prop_id.0,
            );
            let (sc, ex) = (fmt_scope(&dp.owner_scope, g), expr_to_cnl_ru(&dp.expr, g));
            ls.push(format!(
                "- {p} (слой {}, {}) для {sc} = {ex}",
                dp.layer, dp.source_span
            ));
        }
    }
    if !pkg.tables.is_empty() {
        ls.push("\nНормативные таблицы:".into());
        ls.extend(pkg.tables.iter().map(|t| fmt_table(t, g)));
    }
    if !pkg.rules.is_empty() {
        ls.push("\nНормативные правила:".into());
        ls.push(join(&pkg.rules, "\n\n", |r| rule_to_cnl_ru(r, g)));
    }
    format!("{}\n", ls.join("\n"))
}
/// Генерирует человекочитаемое описание одного скомпилированного правила `RuleIr` на русском языке.
#[must_use]
pub fn rule_to_cnl_ru(rule: &RuleIr, graph: &OntologyGraph) -> String {
    use RuleBody as B;
    let (verif, md) = (verif_ru(rule.verifiability), mod_ru(rule.modality));
    let e0 = |x: &Expr| expr_to_cnl_ru(x, graph);
    let (id, cl, sp, rk) = (
        &rule.id,
        &rule.clause_id,
        &rule.source_span,
        rule.authority_rank,
    );
    let fac = opt_s(rule.selector.facility_scope.as_ref(), |s| {
        format!("; объект: {}", fmt_scope(s, graph))
    });
    let (reg, sub) = (
        fmt_reg(&rule.selector.regulatory_scope),
        fmt_scope(&rule.selector.subject_scope, graph),
    );
    let mut ls = vec![
        format!("Правило «{id}» (п. {cl}, {sp}, {verif}, ранг {rk}) [{md}]:"),
        format!("  Область: {reg}{fac}; проверяемый элемент: {sub}"),
    ];
    if let Some(ctx_e) = &rule.context {
        ls.push(format!("  Когда: {}", e0(ctx_e)));
    }
    if let Some(exc_e) = &rule.exclude_when {
        ls.push(format!("  Кроме случаев, когда: {}", e0(exc_e)));
    }
    if !rule.overrides.is_empty() {
        ls.push(format!(
            "  Перекрывает правила: {}",
            rule.overrides.join(", ")
        ));
    }
    let alts = m! { &rule.body;
        B::Assertion { target, alternatives } => { ls.push(format!("  Требование ({md}): {}", e0(target))); Some(alternatives) },
        B::TableCheck { table_id: tid, args, target_expr: te, cmp, alternatives } => {
            ls.push(format!("  Табличная проверка ({md}): {} {} таблица «{tid}»({})", e0(te), tcmp_ru(*cmp), join(args, ", ", e0)));
            Some(alternatives)
        },
        B::ManualCheck { instruction_ru: ins, required_evidence: ev } => {
            ls.push(format!("  Ручная проверка экспертом: {ins}"));
            if !ev.is_empty() { ls.push(format!("  Требуемые подтверждения: {}", ev.join(", "))); }
            None
        },
    };
    if let Some(alt_s) = alts {
        if !alt_s.branches.is_empty() {
            ls.push(format!(
                "  Альтернативы выполнения: {}",
                join(&alt_s.branches, " ИЛИ ", e0)
            ));
        }
        if !alt_s.allowed_substantiations.is_empty() {
            let sub_s = join(&alt_s.allowed_substantiations, ", ", |k| {
                subst_ru(*k).into()
            });
            ls.push(format!("  Допустимые обоснования отступления: {sub_s}"));
        }
    }
    ls.join("\n")
}
/// Переводит выражение `Core IR` (`Expr`, все 18 вариантов) в контролируемый русский язык.
#[must_use]
pub fn expr_to_cnl_ru(expr: &Expr, graph: &OntologyGraph) -> String {
    fmt_expr(expr, graph, false)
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
/// Возвращает русскую метку из `OntologyGraph::label_ru` или fallback `#ID`.
fn lbl(opt: Option<&str>, id: u32) -> String {
    opt.map_or_else(|| format!("#{id}"), str::to_owned)
}
/// Форматирует регуляторную область на русском языке.
fn fmt_reg(r: &RegulatoryScope) -> String {
    let lc = if r.lifecycle_scope.is_empty() {
        String::new()
    } else {
        let s = join(&r.lifecycle_scope, ", ", |l| lc_ru(*l).into());
        format!(", виды работ: {s}")
    };
    let window = match (r.effective_from, r.effective_until) {
        (Some(a), Some(b)) => format!(", действует с {a} по {b}"),
        (Some(a), None) => format!(", действует с {a}"),
        (None, Some(b)) => format!(", действует по {b}"),
        (None, None) => String::new(),
    };
    let (j, md) = (jur_ru(r.jurisdiction), mand_ru(r.mandatory_level));
    format!("юрисдикция {j}, {md}{lc}{window}")
}
/// Форматирует область онтологии `OntologyScope` с русскими именами классов и ролей.
fn fmt_scope(sc: &OntologyScope, g: &OntologyGraph) -> String {
    let cls = |&id: &normacore_core::ClassId| lbl(g.class(id).map(|x| x.label_ru.as_str()), id.0);
    let rol = |&id: &normacore_core::RoleId| lbl(g.role(id).map(|x| x.label_ru.as_str()), id.0);
    let mut s = if sc.include_classes.is_empty() {
        "любой объект".into()
    } else {
        join(&sc.include_classes, ", ", cls)
    };
    if !sc.exclude_classes.is_empty() {
        let _ = write!(s, " (кроме: {})", join(&sc.exclude_classes, ", ", cls));
    }
    if !sc.required_roles.is_empty() {
        let _ = write!(s, " с ролью {}", join(&sc.required_roles, " и ", rol));
    }
    if !sc.excluded_roles.is_empty() {
        let _ = write!(s, " без роли {}", join(&sc.excluded_roles, ", ", rol));
    }
    s
}
/// Форматирует таблицу `SmartTable` со всеми осями, ячейками и сносками.
fn fmt_table(tbl: &SmartTable, graph: &OntologyGraph) -> String {
    use InterpolationMode as Im;
    let axes = join(&tbl.axes, ", ", |a| {
        let u = opt_s(a.unit, |u| format!(" ({})", unit_cnl_ru(u)));
        format!("{}{u}", a.name)
    });
    let interp = m! { tbl.interpolation;
        Im::ExactMatch => "точное совпадение".into(),
        Im::Interpolate1D { axis } => format!("линейная 1D (ось {axis})"),
        Im::Interpolate2DSimplicial { axis_x, axis_y, diagonal } => format!("симплексная 2D (оси {axis_x}, {axis_y}, {} диагональ)", pick(diagonal == SimplicialDiagonal::Main, "главная", "побочная")),
        Im::Interpolate2DBilinear { axis_x, axis_y } => format!("билинейная 2D (оси {axis_x}, {axis_y})"),
    };
    let (id, sp, pol) = (&tbl.id, &tbl.source_span, policy_ru(tbl.modifier_policy));
    let mut ls = vec![
        format!("- Таблица «{id}» ({sp}, интерполяция: {interp}, политика сносок: {pol}):"),
        format!("  Оси: {axes}"),
    ];
    for entry in &tbl.entries {
        let (ks, cell_s) = (
            join(&entry.keys, ", ", |k| fmt_akey(k, graph)),
            fmt_cell(&entry.cell, tbl.output_unit, graph),
        );
        ls.push(format!("  - ({ks}) → {cell_s}"));
    }
    for md in &tbl.modifiers {
        let (w, op) = (
            expr_to_cnl_ru(&md.when, graph),
            fmt_mod_op(&md.op, tbl.output_unit, graph),
        );
        ls.push(format!(
            "  Сноска «{}» ({}): если {w}, то {op}",
            md.id, md.source_note
        ));
    }
    ls.join("\n")
}
/// Форматирует ключ оси таблицы.
fn fmt_akey(k: &AxisKey, g: &OntologyGraph) -> String {
    m! { k;
        AxisKey::Exact(l) => fmt_lit(l, g),
        AxisKey::RationalRange { min, max, inclusive_min: a, inclusive_max: b } => format!("{}{min}..{max}{}", pick(*a, '[', '('), pick(*b, ']', ')')),
        AxisKey::IntRange { min, max } => format!("[{min}..{max}]"),
        AxisKey::OntologyScope(sc) => fmt_scope(sc, g),
    }
}
/// Форматирует все 6 вариантов ячейки таблицы `CellValue` на русском языке.
fn fmt_cell(c: &CellValue, def_u: Option<UnitOfMeasure>, g: &OntologyGraph) -> String {
    m! { c;
        CellValue::Value(l) => fmt_lit(l, g),
        CellValue::Range { min, max, unit } => format!("диапазон [{min}..{max}]{}", opt_s(unit.or(def_u), |u| format!(" {}", unit_cnl_ru(u)))),
        CellValue::NotRegulated => "не нормируется (Н.Н.)".into(),
        CellValue::Prohibited => "запрещается (–)".into(),
        CellValue::Formula(e) => format!("формула: {}", expr_to_cnl_ru(e, g)),
        CellValue::CrossRef(cl) => format!("см. пункт {cl}"),
    }
}
/// Форматирует операцию сноски-модификатора на русском языке.
fn fmt_mod_op(op: &ModifierOp, def_u: Option<UnitOfMeasure>, g: &OntologyGraph) -> String {
    let u = opt_s(def_u, |u| format!(" {}", unit_cnl_ru(u)));
    m! { op;
        ModifierOp::Scale(k) => format!("умножить на {k}"),
        ModifierOp::Add(d) => format!("прибавить {d}{u}"),
        ModifierOp::OverrideCell(c) => format!("заменить на {}", fmt_cell(c, def_u, g)),
        ModifierOp::Clamp { min, max } => format!("ограничить{}{}{u}", opt_s(min.as_ref(), |v| format!(" снизу {v}")), opt_s(max.as_ref(), |v| format!(" сверху {v}"))),
    }
}
/// Рекурсивно переводит все 18 вариантов `Expr` в контролируемый русский язык.
fn fmt_expr(expr: &Expr, g: &OntologyGraph, nested: bool) -> String {
    use Expr as E;
    let fe = |e: &Expr, n: bool| fmt_expr(e, g, n);
    let prop = |id: normacore_core::PropId| lbl(g.property(id).map(|x| x.label_ru.as_str()), id.0);
    let rel =
        |id: normacore_core::RelationId| lbl(g.relation(id).map(|x| x.label_ru.as_str()), id.0);
    let wrap = |s: String| pick(nested, format!("({s})"), s);
    m! { expr;
        E::Literal(l) => fmt_lit(l, g), E::SelfProp(p) => prop(*p), E::SelfClass => "класс объекта".into(),
        E::VarProp { var, prop: p } => format!("{var}.{}", prop(*p)),
        E::RelatedProp { relation: r, prop: p } => format!("{} (через «{}»)", prop(*p), rel(*r)),
        E::ProjectField(f) => project_field_meta(*f).1.into(), E::SiteField(f) => site_field_meta(*f).1.into(),
        E::HasRole(r) => format!("имеет роль «{}»", lbl(g.role(*r).map(|x| x.label_ru.as_str()), r.0)),
        E::IsClass(c) => format!("является классом «{}»", lbl(g.class(*c).map(|x| x.label_ru.as_str()), c.0)),
        E::Unary { op: UnaryOp::Neg, expr: e } => format!("−({})", fe(e, false)),
        E::Unary { op: UnaryOp::Not, expr: e } => format!("НЕ ({})", fe(e, false)),
        E::Unary { op: UnaryOp::Abs, expr: e } => format!("|{}|", fe(e, false)),
        E::Binary { op, left: l, right: r } => wrap(format!("{} {} {}", fe(l, true), bin_ru(*op), fe(r, true))),
        E::Round { expr: e, step, unit, mode } => format!("округлить({}, шаг {step}{}, {})", fe(e, false), opt_s(*unit, |u| format!(" {}", unit_cnl_ru(u))), round_ru(*mode)),
        E::If { cond: c, then_branch: t, else_branch: e } => wrap(format!("ЕСЛИ {} ТО {} ИНАЧЕ {}", fe(c, false), fe(t, false), fe(e, false))),
        E::InRange { expr: e, min: a, max: b, inclusive_min: ia, inclusive_max: ib } => format!("{} в диапазоне {}{}..{}{}", fe(e, true), pick(*ia, '[', '('), fe(a, false), fe(b, false), pick(*ib, ']', ')')),
        E::InSet { expr: e, values: vs } => format!("{} входит в {{{}}}", fe(e, true), join(vs, ", ", |l| fmt_lit(l, g))),
        E::TableLookup { table_id: id, args } => format!("таблица «{id}»({})", join(args, ", ", |a| fe(a, false))),
        E::Aggregate { op, var, target_scope: ts, via_relation: vr, agg_scope: ag, group_by: gb, filter: fl, body: bd, result_unit: ru } => {
            let via = opt_s(*vr, |r| format!(" через «{}»", rel(r)));
            let grp = opt_s(*gb, |p| format!(", группировка по «{}»", prop(p)));
            let flt = opt_s(fl.as_deref(), |f| format!(", где {}", fe(f, false)));
            let bd_s = opt_s(bd.as_deref(), |x| format!(": {}", fe(x, false)));
            let u = opt_s(*ru, |u| format!(", в {}", unit_cnl_ru(u)));
            format!("{} ({var} из {}{via}, {}{grp}{flt}{bd_s}{u})", agg_op_ru(*op), fmt_scope(ts, g), agg_scope_ru(*ag))
        },
        E::SpatialCall { predicate: pr, locality, target_scope: ts, params } => {
            let loc = m! { locality;
                SpatialLocality::LocalTile { halo_mm: h } => format!("в радиусе {h} мм"),
                SpatialLocality::SameStorey => "на том же этаже".into(),
                SpatialLocality::AdjacentStorey => "на смежных этажах".into(),
                SpatialLocality::GlobalGraph => "по всему зданию".into(),
            };
            let tgt = opt_s(ts.as_ref(), |sc| format!(", цель: {}", fmt_scope(sc, g)));
            let ps = params.iter().fold(String::new(), |mut acc, (k, v)| {
                let _ = write!(acc, ", {k} = {}", fe(v, false));
                acc
            });
            format!("{} ({loc}{tgt}{ps})", spatial_pred_meta(*pr).1)
        },
    }
}
/// Форматирует литерал `LiteralValue` на русском языке.
fn fmt_lit(lit: &LiteralValue, g: &OntologyGraph) -> String {
    use LiteralValue as L;
    m! { lit;
        L::Int(n) => n.to_string(), L::Rational(r) => r.to_string(),
        L::Quantity { value: v, unit: u, .. } if *u == UnitOfMeasure::Percent => format!("{v}%"),
        L::Quantity { value: v, unit: u, .. } => format!("{v} {}", unit_cnl_ru(*u)),
        L::Bool(b) => pick(*b, "истина", "ложь").into(),
        L::String(s) | L::Enum(s) => format!("«{s}»"), L::Date(d) => d.to_string(),
        L::FireRating(fr) => fmt_fire_rating(*fr),
        L::Class(c) => lbl(g.class(*c).map(|x| x.label_ru.as_str()), c.0),
    }
}
/// Форматирует композитный предел огнестойкости (`REI 120`, `R 90, EI 60`).
fn fmt_fire_rating(fr: FireResistanceRating) -> String {
    let (mut out, mut prev) = (String::new(), None::<u16>);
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
                let _ = write!(out, " {p}, ");
            }
            out.push(c);
            prev = Some(v);
        }
    }
    if let Some(p) = prev {
        let _ = write!(out, " {p}");
    }
    out
}

// Таблицы статических отображений перечислений `Core IR` в русские формулировки CNL.
cnl_maps! {
    fn mod_ru(DeonticModality) { DeonticModality::Must => "ОБЯЗАТЕЛЬНО", DeonticModality::MustNot => "ЗАПРЕЩАЕТСЯ", DeonticModality::May => "ДОПУСКАЕТСЯ", DeonticModality::Recommended => "РЕКОМЕНДУЕТСЯ" };
    fn subst_ru(SubstantiationKind) { SubstantiationKind::FireRiskCalculation => "расчёт пожарного риска", SubstantiationKind::SpecialTechnicalConditions => "специальные технические условия (СТУ)", SubstantiationKind::TestProtocol => "протокол испытаний", SubstantiationKind::ModelingReport => "отчёт о расчётном моделировании", SubstantiationKind::ExpertOpinion => "экспертное заключение" };
    fn verif_ru(ClauseVerifiability) { ClauseVerifiability::ExecutableNative => "автоматическая проверка", ClauseVerifiability::RequiresCalcArtifact => "требуется расчётный артефакт", ClauseVerifiability::DocumentOnly => "проверка по документации", ClauseVerifiability::DefinitionOrScope => "определение / область применения" };
    fn jur_ru(Jurisdiction) { Jurisdiction::By => "РБ", Jurisdiction::Ru => "РФ", Jurisdiction::Eaeu => "ЕАЭС" };
    fn mand_ru(MandatoryLevel) { MandatoryLevel::Mandatory => "обязательное применение", MandatoryLevel::Voluntary => "добровольное применение", MandatoryLevel::Recommended => "рекомендуемое применение" };
    fn lc_ru(LifecycleScope) { LifecycleScope::NewBuild => "новое строительство", LifecycleScope::Reconstruction => "реконструкция", LifecycleScope::Overhaul => "капитальный ремонт" };
    fn bin_ru(BinaryOp) { BinaryOp::Add => "+", BinaryOp::Sub => "−", BinaryOp::Mul => "×", BinaryOp::Div => "/", BinaryOp::Eq => "=", BinaryOp::Neq => "≠", BinaryOp::Lt => "<", BinaryOp::Le => "≤", BinaryOp::Gt => ">", BinaryOp::Ge => "≥", BinaryOp::MeetsFireRating => "удовлетворяет пределу огнестойкости", BinaryOp::And => "И", BinaryOp::Or => "ИЛИ", BinaryOp::Implies => "влечёт" };
    fn tcmp_ru(TableCmpOp) { TableCmpOp::Eq => "=", TableCmpOp::Neq => "≠", TableCmpOp::Lt => "<", TableCmpOp::Le => "≤", TableCmpOp::Gt => ">", TableCmpOp::Ge => "≥", TableCmpOp::InRange => "в диапазоне", TableCmpOp::MeetsFireRating => "удовлетворяет пределу огнестойкости" };
    fn round_ru(RoundMode) { RoundMode::Floor => "вниз", RoundMode::Ceil => "вверх", RoundMode::HalfUp => "к ближайшему от нуля", RoundMode::HalfEven => "к ближайшему чётному" };
    fn agg_op_ru(AggregateOp) { AggregateOp::All => "для всех", AggregateOp::Any => "существует", AggregateOp::Count => "количество", AggregateOp::Sum => "сумма", AggregateOp::Min => "минимум", AggregateOp::Max => "максимум" };
    fn agg_scope_ru(AggregationScope) { AggregationScope::PerSpace => "в пределах помещения", AggregationScope::PerStorey => "в пределах этажа", AggregationScope::PerFireCompartment => "в пределах пожарного отсека", AggregationScope::PerSection => "в пределах секции", AggregationScope::PerFederation => "в пределах здания" };
    fn policy_ru(ModifierPolicy) { ModifierPolicy::Cumulative => "последовательное накопление", ModifierPolicy::FirstMatch => "первое совпадение", ModifierPolicy::BestOf(BonusDirection::Maximize) => "наибольшее значение", ModifierPolicy::BestOf(BonusDirection::Minimize) => "наименьшее значение" };
}
