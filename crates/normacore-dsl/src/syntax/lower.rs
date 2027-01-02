//! Компилятор символического AST `DslPackage` в типизированный `Core IR` (`RulePackageIr`).
//!
//! Выполняет Fail-Closed резолвинг кодов через `OntologyGraph`, 4-уровневое слияние
//! `Scope Inheritance`, извлечение звучных предикатов `RuleSelector`, стратификацию
//! `DerivedProperties`, вывод `DecidabilityProfile` и валидацию `validate_ir()`.

use std::collections::{HashMap, HashSet};

use normacore_core::{
    ClassId, OntologyClosure, OntologyGraph, OntologyScope, PropId, PropertyType, RelationId,
    RoleId, UnitOfMeasure,
};

use crate::ir::{self, IrValidationError};
use crate::scope::{extract_selector_predicates, merge_scopes, stratify_derived};
use crate::syntax::{
    SyntaxError, ast,
    expr_parser::{is_reserved_var, st},
};
use crate::typecheck::profile::ProfileCache;

/// Краткий псевдоним результата компиляции AST в `Core IR`.
type Res<T> = Result<T, SyntaxError>;

/// Конструирует слой области `ChapterScope`/`ClauseScope`/`RuleScopeOverride` из `DslPartialScope`.
macro_rules! lower_layer {
    ($ctx:expr, $opt:expr, $($ty:ident)::+) => {
        $opt.map(|p| {
            let regulatory = st!(ir::PartialRegulatoryScope;
                jurisdiction: p.jurisdiction, mandatory_level: p.mandatory_level,
                lifecycle_scope: p.lifecycle_scope.clone(),
                effective_from: p.effective_from, effective_until: p.effective_until,
            );
            let facility_scope = p.facility_scope.as_ref().map(|s| $ctx.scope(s)).transpose()?;
            let subject_scope = p.subject_scope.as_ref().map(|s| $ctx.scope(s)).transpose()?;
            Ok::<_, SyntaxError>(st!($($ty)::+; regulatory, facility_scope, subject_scope))
        })
        .transpose()?
    };
}
/// Контекст резолвинга кодов онтологии (`OntologyGraph` + `OntologyClosure` + индекс связей).
struct LowerCtx<'a> {
    /// Граф онтологии T-Box для резолвинга классов, ролей, свойств и связей.
    graph: &'a OntologyGraph,
    /// Транзитивное замыкание иерархии классов и ролей.
    closure: &'a OntologyClosure,
    /// Индекс направленных связей T-Box по машинному коду.
    relations: HashMap<&'a str, RelationId>,
}
/// Окружение компиляции правил `(doc_scope, derived_set)`.
struct RuleEnv<'a>(&'a ir::DocumentScope, HashSet<PropId>);
/// Применяет fallible-преобразование `f` ко всем элементам среза `xs`.
fn mv<T, U>(xs: &[T], f: impl FnMut(&T) -> Res<U>) -> Res<Vec<U>> {
    xs.iter().map(f).collect()
}
impl<'a> LowerCtx<'a> {
    /// Создаёт контекст и индексирует связи `OntologyGraph` по коду за `O(|R|)`.
    fn new(graph: &'a OntologyGraph, closure: &'a OntologyClosure) -> Self {
        let relations = graph
            .relations()
            .iter()
            .map(|r| (r.code.as_str(), r.id))
            .collect();
        st!(Self; graph, closure, relations)
    }
    /// Резолвит активный (не удалённый) класс по коду (Fail-Closed).
    fn cls(&self, code: &str) -> Res<ClassId> {
        let e = || SyntaxError::UnknownClass(SyntaxError::san(code));
        let c = self.graph.class_by_code(code).ok_or_else(e)?;
        (!c.is_deleted() && self.closure.ancestors_of(c.id).is_some())
            .then_some(c.id)
            .ok_or_else(e)
    }
    /// Резолвит активную (не удалённую) роль по коду (Fail-Closed).
    fn role(&self, code: &str) -> Res<RoleId> {
        let e = || SyntaxError::UnknownRole(SyntaxError::san(code));
        let r = self.graph.role_by_code(code).ok_or_else(e)?;
        (!r.is_deleted() && self.closure.role_ancestors_of(r.id).is_some())
            .then_some(r.id)
            .ok_or_else(e)
    }
    /// Резолвит свойство T-Box по коду.
    fn prop(&self, code: &str) -> Res<PropId> {
        self.graph
            .property_by_code(code)
            .map(|p| p.id)
            .ok_or_else(|| SyntaxError::UnknownProperty(SyntaxError::san(code)))
    }
    /// Резолвит направленную связь T-Box по коду.
    fn rel(&self, code: &str) -> Res<RelationId> {
        self.relations
            .get(code)
            .copied()
            .ok_or_else(|| SyntaxError::UnknownRelation(SyntaxError::san(code)))
    }
    /// Конвертирует `DslOntologyScope` в `OntologyScope`.
    fn scope(&self, sc: &ast::DslOntologyScope) -> Res<OntologyScope> {
        Ok(st!(OntologyScope;
            include_classes: mv(&sc.include_classes, |c| self.cls(c))?,
            exclude_classes: mv(&sc.exclude_classes, |c| self.cls(c))?,
            include_subclasses: true,
            required_roles: mv(&sc.required_roles, |r| self.role(r))?,
            excluded_roles: mv(&sc.excluded_roles, |r| self.role(r))?,
        ))
    }
    /// Конвертирует `DslLit` в `LiteralValue`.
    fn lit(&self, lit: &ast::DslLit) -> Res<ir::LiteralValue> {
        use {ast::DslLit as DL, ir::LiteralValue as L};
        Ok(match lit {
            DL::Int(n) => L::Int(*n),
            DL::Rational(r) => L::Rational(r.clone()),
            DL::Quantity {
                value,
                quantity,
                unit,
            } => st!(L::Quantity; value: value.clone(), quantity: *quantity, unit: *unit),
            DL::Bool(b) => L::Bool(*b),
            DL::String(s) => L::String(s.clone()),
            DL::Enum(e) => L::Enum(e.clone()),
            DL::Date(d) => L::Date(*d),
            DL::FireRating(fr) => L::FireRating(*fr),
            DL::Class(code) => L::Class(self.cls(code)?),
        })
    }
    /// Конвертирует `DslExpr` в `Expr` с контролем `MAX_EXPR_DEPTH` и `MAX_EXPR_NODES`.
    fn expr(&self, e: &ast::DslExpr) -> Res<ir::Expr> {
        self.expr_at(e, 1, &mut 0)
    }
    /// Конвертирует подвыражение и упаковывает в `Box<Expr>`.
    fn bx(&self, e: &ast::DslExpr, d: usize, n: &mut usize) -> Res<Box<ir::Expr>> {
        self.expr_at(e, d, n).map(Box::new)
    }
    /// Рекурсивно преобразует `DslExpr` в `Expr` с проверкой `DoS`-бюджета.
    fn expr_at(&self, expr: &ast::DslExpr, depth: usize, nodes: &mut usize) -> Res<ir::Expr> {
        use {ast::DslExpr as DE, ir::Expr as E};
        if depth > ir::MAX_EXPR_DEPTH {
            return Err(st!(SyntaxError::ExprDepthExceeded; max: ir::MAX_EXPR_DEPTH));
        }
        *nodes = nodes.saturating_add(1);
        if *nodes > ir::MAX_EXPR_NODES {
            return Err(st!(SyntaxError::ExprNodesExceeded; max: ir::MAX_EXPR_NODES));
        }
        let nx = depth + 1;
        Ok(match expr {
            DE::Literal(lit) => E::Literal(self.lit(lit)?),
            DE::SelfProp(prop) => E::SelfProp(self.prop(prop)?),
            DE::SelfClass => E::SelfClass,
            DE::VarProp { var, prop } => {
                if is_reserved_var(var) {
                    return Err(IrValidationError::InvalidExpr(
                        "зарезервированное имя переменной агрегата",
                    )
                    .into());
                }
                st!(E::VarProp; var: var.clone(), prop: self.prop(prop)?)
            }
            DE::RelatedProp { relation, prop } => {
                st!(E::RelatedProp; relation: self.rel(relation)?, prop: self.prop(prop)?)
            }
            DE::ProjectField(f) => E::ProjectField(*f),
            DE::SiteField(f) => E::SiteField(*f),
            DE::HasRole(role) => E::HasRole(self.role(role)?),
            DE::IsClass(cls) => E::IsClass(self.cls(cls)?),
            DE::Unary { op, expr: sub } => st!(E::Unary; op: *op, expr: self.bx(sub, nx, nodes)?),
            DE::Binary { op, left, right } => {
                st!(E::Binary; op: *op, left: self.bx(left, nx, nodes)?, right: self.bx(right, nx, nodes)?)
            }
            DE::Round {
                expr: sub,
                step,
                unit,
                mode,
            } => {
                st!(E::Round; expr: self.bx(sub, nx, nodes)?, step: step.clone(), unit: *unit, mode: *mode)
            }
            DE::If {
                cond,
                then_branch,
                else_branch,
            } => {
                st!(E::If; cond: self.bx(cond, nx, nodes)?, then_branch: self.bx(then_branch, nx, nodes)?, else_branch: self.bx(else_branch, nx, nodes)?)
            }
            DE::InRange {
                expr: sub,
                min: lo,
                max: hi,
                inclusive_min,
                inclusive_max,
            } => {
                st!(E::InRange; expr: self.bx(sub, nx, nodes)?, min: self.bx(lo, nx, nodes)?, max: self.bx(hi, nx, nodes)?, inclusive_min: *inclusive_min, inclusive_max: *inclusive_max)
            }
            DE::InSet { expr: sub, values } => {
                st!(E::InSet; expr: self.bx(sub, nx, nodes)?, values: mv(values, |l| self.lit(l))?)
            }
            DE::TableLookup { table_id, args } => {
                st!(E::TableLookup; table_id: table_id.clone(), args: mv(args, |a| self.expr_at(a, nx, nodes))?)
            }
            DE::Aggregate {
                op,
                var,
                target_scope: ts,
                via_relation: vr,
                agg_scope,
                group_by: gb,
                filter: fl,
                body: bd,
                result_unit,
            } => {
                if is_reserved_var(var) {
                    return Err(IrValidationError::InvalidExpr(
                        "зарезервированное имя переменной агрегата",
                    )
                    .into());
                }
                st!(E::Aggregate;
                    op: *op, var: var.clone(), target_scope: self.scope(ts)?,
                    via_relation: vr.as_deref().map(|r| self.rel(r)).transpose()?,
                    agg_scope: *agg_scope, group_by: gb.as_deref().map(|p| self.prop(p)).transpose()?,
                    filter: fl.as_deref().map(|x| self.bx(x, nx, nodes)).transpose()?,
                    body: bd.as_deref().map(|x| self.bx(x, nx, nodes)).transpose()?, result_unit: *result_unit,
                )
            }
            DE::SpatialCall {
                predicate,
                locality,
                target_scope: ts,
                params,
            } => st!(E::SpatialCall;
                predicate: *predicate, locality: *locality,
                target_scope: ts.as_ref().map(|s| self.scope(s)).transpose()?,
                params: mv(params, |(k, v)| Ok((k.clone(), self.expr_at(v, nx, nodes)?)))?,
            ),
        })
    }
    /// Конвертирует ячейку `DslCell` в `CellValue`.
    fn cell(&self, c: &ast::DslCell) -> Res<ir::CellValue> {
        use {ast::DslCell as Dc, ir::CellValue as Cv};
        Ok(match c {
            Dc::Value(l) => Cv::Value(self.lit(l)?),
            Dc::Range { min, max } => {
                st!(Cv::Range; min: min.clone(), max: max.clone(), unit: None)
            }
            Dc::NotRegulated => Cv::NotRegulated,
            Dc::Prohibited => Cv::Prohibited,
            Dc::Formula(e) => Cv::Formula(self.expr(e)?),
            Dc::CrossRef(cl) => Cv::CrossRef(cl.clone()),
        })
    }
    /// Конвертирует таблицу `DslTable` в `SmartTable`.
    fn table(&self, t: &ast::DslTable) -> Res<ir::SmartTable> {
        use {
            ast::DslAxisKey as Dak, ast::DslDomain as Dd, ir::AxisKey as Ak, ir::TableDomain as Td,
        };
        let (output_type, output_unit) = lower_output(&t.output_type);
        let axes = mv(&t.axes, |a: &ast::DslAxis| {
            let domain = match &a.domain {
                Dd::RationalRange {
                    min,
                    max,
                    inclusive_min: im,
                    inclusive_max: ix,
                } => {
                    st!(Td::RationalRange; min: min.clone(), max: max.clone(), inclusive_min: *im, inclusive_max: *ix)
                }
                Dd::IntRange { min, max } => st!(Td::IntRange; min: *min, max: *max),
                Dd::EnumSet { values } => st!(Td::EnumSet; values: values.clone()),
                Dd::BoolDomain => Td::BoolDomain,
                Dd::Ontology(sc) => Td::Ontology(self.scope(sc)?),
            };
            Ok(
                st!(ir::TableAxis; name: a.name.clone(), domain, match_mode: a.match_mode, unit: a.unit),
            )
        })?;
        let entries = mv(&t.entries, |e: &ast::DslEntry| {
            let keys = mv(&e.keys, |k| match k {
                Dak::Exact(l) => Ok(Ak::Exact(self.lit(l)?)),
                Dak::RationalRange {
                    min,
                    max,
                    inclusive_min: im,
                    inclusive_max: ix,
                } => Ok(
                    st!(Ak::RationalRange; min: min.clone(), max: max.clone(), inclusive_min: *im, inclusive_max: *ix),
                ),
                Dak::IntRange { min, max } => Ok(st!(Ak::IntRange; min: *min, max: *max)),
                Dak::Ontology(sc) => Ok(Ak::OntologyScope(self.scope(sc)?)),
            })?;
            Ok(st!(ir::TableEntry; keys, cell: self.cell(&e.cell)?))
        })?;
        let modifiers = mv(&t.modifiers, |m: &ast::DslModifier| {
            let op = match &m.op {
                ast::DslModifierOp::Scale(k) => ir::ModifierOp::Scale(k.clone()),
                ast::DslModifierOp::Add(d) => ir::ModifierOp::Add(d.clone()),
                ast::DslModifierOp::OverrideCell(c) => ir::ModifierOp::OverrideCell(self.cell(c)?),
                ast::DslModifierOp::Clamp { min, max } => {
                    st!(ir::ModifierOp::Clamp; min: min.clone(), max: max.clone())
                }
            };
            Ok(
                st!(ir::TableModifier; id: m.id.clone(), source_note: m.source_note.clone(), when: self.expr(&m.when)?, op),
            )
        })?;
        Ok(st!(ir::SmartTable;
            id: t.id.clone(), source_span: t.source_span.clone(), axes, interpolation: t.interpolation,
            output_type, output_unit, entries, modifier_policy: t.modifier_policy, modifiers,
        ))
    }
    /// Компилирует правило `DslRule`: 4-уровневый `merge_scopes` и звучный `RuleSelector`.
    fn rule(
        &self,
        env: &RuleEnv<'_>,
        r: &ast::DslRule,
        ch: Option<&ir::ChapterScope>,
        cl: Option<&ir::ClauseScope>,
    ) -> Res<ir::RuleIr> {
        let rs = lower_layer!(self, r.scope.as_ref(), ir::RuleScopeOverride);
        let m = merge_scopes(env.0, ch, cl, rs.as_ref(), self.closure)?;
        let context = r.context.as_ref().map(|e| self.expr(e)).transpose()?;
        let exclude_when = r.exclude_when.as_ref().map(|e| self.expr(e)).transpose()?;
        let mut preds = context
            .as_ref()
            .map_or_else(Vec::new, extract_selector_predicates);
        preds.retain(|p| {
            let id = p.prop_id();
            !env.1.contains(&id)
                && self
                    .graph
                    .property(id)
                    .is_some_and(|d| !d.is_derived && p.is_sound_for_type(&d.value_type))
        });
        let selector = st!(ir::RuleSelector; facility_scope: m.facility_scope, subject_scope: m.subject_scope, regulatory_scope: m.regulatory, context_predicates: preds);
        let alts = |a: &ast::DslAlternatives| -> Res<ir::AlternativeCompliance> {
            Ok(
                st!(ir::AlternativeCompliance; branches: mv(&a.branches, |e| self.expr(e))?, allowed_substantiations: a.allowed_substantiations.clone()),
            )
        };
        let body = match &r.body {
            ast::DslRuleBody::Assertion {
                target,
                alternatives,
            } => {
                st!(ir::RuleBody::Assertion; target: self.expr(target)?, alternatives: alts(alternatives)?)
            }
            ast::DslRuleBody::TableCheck {
                table_id,
                args,
                cmp,
                target_expr,
                alternatives,
            } => st!(ir::RuleBody::TableCheck;
                table_id: table_id.clone(), args: mv(args, |a| self.expr(a))?,
                target_expr: self.expr(target_expr)?, cmp: *cmp, alternatives: alts(alternatives)?,
            ),
            ast::DslRuleBody::ManualCheck {
                instruction_ru,
                required_evidence,
            } => {
                st!(ir::RuleBody::ManualCheck; instruction_ru: instruction_ru.clone(), required_evidence: required_evidence.clone())
            }
        };
        let mut rule = st!(ir::RuleIr;
            id: r.id.clone(), clause_id: r.clause_id.clone(), source_span: r.source_span.clone(),
            authority_rank: r.authority_rank, overrides: r.overrides.clone(),
            verifiability: r.verifiability, modality: r.modality,
            profile: ir::DecidabilityProfile::DecidableLinear, selector, context, exclude_when, body,
        );
        // Отказ от pushdown (Fail-Closed), если `when`/`exclude_when` может породить `Err` в `K_3 + Err`.
        if !rule.is_pushdown_safe_with_set(self.graph, &env.1) {
            rule.selector.context_predicates.clear();
        }
        Ok(rule)
    }
}
/// Преобразует `DslOutputType` в пару `(PropertyType, Option<UnitOfMeasure>)`.
fn lower_output(out: &ast::DslOutputType) -> (PropertyType, Option<UnitOfMeasure>) {
    use {PropertyType as P, ast::DslOutputType as O};
    match out {
        O::Quantity { quantity: q, unit } => (
            st!(P::ScalarQuantity; quantity: *q, canonical_unit: q.canonical_unit()),
            Some(*unit),
        ),
        O::Range { quantity: q, unit } => (
            st!(P::Range; quantity: *q, canonical_unit: q.canonical_unit()),
            Some(*unit),
        ),
        O::Int => (P::ScalarInt, None),
        O::Bool => (P::ScalarBool, None),
        O::String => (P::ScalarString, None),
        O::Date => (P::ScalarDate, None),
        O::FireRating => (P::FireRating, None),
        O::Enum { allowed_values: v } => (st!(P::ScalarEnum; allowed_values: v.clone()), None),
    }
}
/// Компилирует символический AST `DslPackage` в валидированный `RulePackageIr`.
///
/// Резолвит коды онтологии через `graph` (отклоняя удалённые классы и роли), строит таблицы
/// `SmartTables`, стратифицирует `DerivedProperties`, сливает 4 уровня `Scope Inheritance`,
/// выводит `RuleSelector` и `DecidabilityProfile` и запускает `validate_ir()`.
pub fn lower_package(
    pkg: &ast::DslPackage,
    graph: &OntologyGraph,
    closure: &OntologyClosure,
) -> Res<ir::RulePackageIr> {
    let ctx = LowerCtx::new(graph, closure);
    let (d, ds) = (&pkg.document, &pkg.document_scope);
    let document = st!(ir::DocumentMeta; doc_id: d.doc_id.clone(), code: d.code.clone(), title_ru: d.title_ru.clone(), references: d.references.clone());
    let document_scope = st!(ir::DocumentScope;
        regulatory: st!(ir::RegulatoryScope;
            jurisdiction: ds.jurisdiction, mandatory_level: ds.mandatory_level,
            lifecycle_scope: ds.lifecycle_scope.clone(),
            effective_from: ds.effective_from, effective_until: ds.effective_until,
        ),
        facility_scope: ds.facility_scope.as_ref().map(|s| ctx.scope(s)).transpose()?,
        subject_scope: ds.subject_scope.as_ref().map(|s| ctx.scope(s)).transpose()?,
    );
    let tables = mv(&pkg.tables, |t| ctx.table(t))?;
    let raw_derived = mv(&pkg.derived, |x| {
        Ok(st!(ir::DerivedPropertyDef;
            prop_id: ctx.prop(&x.prop_code)?, owner_scope: ctx.scope(&x.owner_scope)?,
            layer: 1, depends_on: Vec::new(), expr: ctx.expr(&x.expr)?, source_span: x.source_span.clone(),
        ))
    })?;
    let derived_properties = stratify_derived(&raw_derived, &tables, graph)?;
    let env = RuleEnv(
        &document_scope,
        derived_properties.iter().map(|x| x.prop_id).collect(),
    );
    let mut rules = Vec::new();
    let mut push = |rs: &[ast::DslRule],
                    ch: Option<&ir::ChapterScope>,
                    cl: Option<&ir::ClauseScope>|
     -> Res<()> {
        for r in rs {
            rules.push(ctx.rule(&env, r, ch, cl)?);
        }
        Ok(())
    };
    for ch in &pkg.chapters {
        let cs = lower_layer!(ctx, ch.scope.as_ref(), ir::ChapterScope);
        push(&ch.rules, cs.as_ref(), None)?;
        for cl in &ch.clauses {
            let ls = lower_layer!(ctx, cl.scope.as_ref(), ir::ClauseScope);
            push(&cl.rules, cs.as_ref(), ls.as_ref())?;
        }
    }
    for cl in &pkg.clauses {
        let ls = lower_layer!(ctx, cl.scope.as_ref(), ir::ClauseScope);
        push(&cl.rules, None, ls.as_ref())?;
    }
    push(&pkg.rules, None, None)?;
    // Глобальный расчёт `DecidabilityProfile` через `ProfileCache` (включая `CellValue::CrossRef`).
    let cache = ProfileCache::build(&tables, &derived_properties, &rules);
    for (idx, rule) in rules.iter_mut().enumerate() {
        rule.profile = cache.rule_profile_at(idx);
    }
    let out = st!(ir::RulePackageIr; schema_version: ir::CORE_IR_SCHEMA_VERSION, document, document_scope, derived_properties, tables, rules);
    out.validate_ir()?;
    Ok(out)
}
