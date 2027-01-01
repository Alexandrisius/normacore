//! Статический тайпчекер единиц `SI`, выражений `Core IR`, таблиц `SmartTables`,
//! правил `RuleIr` и пакетов `RulePackageIr`.

use std::collections::{HashMap, HashSet};

use normacore_core::{OntologyClosure, OntologyGraph, OntologyScope, PropId, PropertyType};

use crate::ir::{CellValue, Expr, ModifierOp, RuleBody, RuleIr, RulePackageIr, SmartTable};
use crate::scope::{ScopeError, stratify_derived};
use crate::typecheck::profile::{ProfileCache, find_table_cycle, validate_table_structure};
use crate::typecheck::{
    MAX_TYPECHECK_ERRORS, assignable_to, axis_accepts_expr_type, prop_type_kind_name,
    table_cmp_compatible,
};

pub use crate::typecheck::{ExprType, PackageTypeReport, TypeError};

/// Выполняет полную статическую проверку пакета `RulePackageIr` и выводит `PackageTypeReport`.
///
/// При ошибке `validate_ir()` немедленно возвращает `Err` (fail-fast `DoS`-защита).
/// Далее запускает `stratify_derived`, поиск циклов таблиц, проверку `SmartTable`, производных
/// свойств и правил `RuleIr` с потолком `MAX_TYPECHECK_ERRORS`; кэш `ProfileCache` строится
/// только при отсутствии ошибок типизации.
pub fn typecheck_package(
    pkg: &RulePackageIr,
    graph: &OntologyGraph,
    closure: &OntologyClosure,
) -> Result<PackageTypeReport, Vec<TypeError>> {
    if let Err(e) = pkg.validate_ir() {
        return Err(vec![TypeError::IrValidation(e)]);
    }
    let mut errors = Vec::new();
    let mut derived_layers = HashMap::with_capacity(pkg.derived_properties.len());
    match stratify_derived(&pkg.derived_properties, &pkg.tables, graph) {
        Ok(list) => derived_layers.extend(list.into_iter().map(|d| (d.prop_id, d.layer))),
        Err(e) => errors.push(TypeError::Scope(e)),
    }
    if let Some(cycle) = find_table_cycle(&pkg.tables) {
        errors.push(TypeError::TableCycle(cycle));
    }
    let tables: HashMap<_, _> = pkg.tables.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut checker = Checker {
        graph,
        closure,
        tables: &tables,
        errors,
    };
    let ds = &pkg.document_scope;
    for sc in ds.facility_scope.iter().chain(&ds.subject_scope) {
        checker.check_scope_refs(sc);
        if !sc.include_classes.is_empty() && scope_is_empty(sc, closure) {
            checker.push_err(TypeError::Scope(ScopeError::EmptyClassIntersection));
        }
    }
    for table in &pkg.tables {
        if checker.errors.len() >= MAX_TYPECHECK_ERRORS {
            break;
        }
        validate_table_structure(table, closure, &mut checker.errors);
        checker.check_table_exprs(table);
    }
    for def in &pkg.derived_properties {
        if checker.errors.len() >= MAX_TYPECHECK_ERRORS {
            break;
        }
        let on_e = || TypeError::Scope(ScopeError::EmptyClassIntersection);
        checker.check_non_empty_scope(&def.owner_scope, on_e);
        let exp = graph.property(def.prop_id).map(|p| &p.value_type);
        let ctx = format!("derived:{:?}", def.prop_id);
        checker.check_assignable(&def.expr, exp, &mut HashSet::new(), &ctx);
    }
    for rule in &pkg.rules {
        if checker.errors.len() >= MAX_TYPECHECK_ERRORS {
            break;
        }
        checker.check_rule(rule);
    }
    if !checker.errors.is_empty() {
        return Err(checker.errors);
    }
    let cache = ProfileCache::build(&pkg.tables, &pkg.derived_properties, &pkg.rules);
    let mut rule_profiles = HashMap::with_capacity(pkg.rules.len());
    for (idx, rule) in pkg.rules.iter().enumerate() {
        rule_profiles.insert(rule.id.clone(), cache.rule_profile_at(idx));
    }
    Ok(PackageTypeReport {
        rule_profiles,
        derived_layers,
    })
}
/// Проверяет пустоту классового покрытия `OntologyScope` без аллокации `RoaringBitmap` при `exclude == []`.
pub(crate) fn scope_is_empty(sc: &OntologyScope, cl: &OntologyClosure) -> bool {
    if sc.exclude_classes.is_empty() {
        !sc.include_classes
            .iter()
            .any(|&c| cl.ancestors_of(c).is_some())
    } else {
        cl.resolve_scope(sc).is_empty()
    }
}

/// Внутреннее состояние статического тайпчекера, аккумулирующее до `MAX_TYPECHECK_ERRORS` ошибок.
pub(super) struct Checker<'a> {
    pub(super) graph: &'a OntologyGraph,
    pub(super) closure: &'a OntologyClosure,
    pub(super) tables: &'a HashMap<&'a str, &'a SmartTable>,
    pub(super) errors: Vec<TypeError>,
}

impl<'a> Checker<'a> {
    /// Добавляет ошибку в список, соблюдая потолок `MAX_TYPECHECK_ERRORS`.
    pub(super) fn push_err(&mut self, err: TypeError) {
        if self.errors.len() < MAX_TYPECHECK_ERRORS {
            self.errors.push(err);
        }
    }
    /// Регистрирует ошибку несоответствия типов с контекстом.
    pub(super) fn mismatch(&mut self, ctx: &str, expected: String, actual: String) {
        self.push_err(TypeError::TypeMismatch {
            context: ctx.to_owned(),
            expected,
            actual,
        });
    }
    /// Возвращает тип свойства из `OntologyGraph` или регистрирует `UnknownProperty`.
    pub(super) fn lookup_prop(&mut self, pid: PropId) -> Option<ExprType> {
        self.graph.property(pid).map_or_else(
            || {
                self.push_err(TypeError::UnknownProperty(pid));
                None
            },
            |d| Some(ExprType::Property(d.value_type.clone())),
        )
    }
    /// Проверяет, что выражение `e` имеет булев тип `ScalarBool`.
    pub(super) fn expect_bool(
        &mut self,
        e: &'a Expr,
        v: &mut HashSet<&'a str>,
        ctx: &str,
        d: usize,
    ) {
        if let Some(ty) = self.check_expr(e, v, ctx, d)
            && !ty.is_bool()
        {
            self.mismatch(ctx, "ScalarBool".to_owned(), ty.kind_name());
        }
    }
    /// Проверяет выражение и (если задан целевой `PropertyType`) направленную совместимость с ним.
    fn check_assignable(
        &mut self,
        e: &'a Expr,
        exp: Option<&PropertyType>,
        v: &mut HashSet<&'a str>,
        ctx: &str,
    ) {
        if let Some(ty) = self.check_expr(e, v, ctx, 0)
            && let Some(t) = exp
            && !assignable_to(&ty, t)
        {
            self.mismatch(ctx, prop_type_kind_name(t), ty.kind_name());
        }
    }
    /// Проверяет формулу ячейки/модификатора `SmartTable` (запрещая `Formula` для `Range`).
    fn check_formula(
        &mut self,
        t: &'a SmartTable,
        e: &'a Expr,
        v: &mut HashSet<&'a str>,
        ctx: &str,
    ) {
        if matches!(t.output_type, PropertyType::Range { .. }) {
            let reason = "ячейка Formula недопустима при output_type = Range".to_owned();
            let table_id = t.id.clone();
            self.push_err(TypeError::InvalidTableDefinition { table_id, reason });
        } else {
            self.check_assignable(e, Some(&t.output_type), v, ctx);
        }
    }
    /// Проверяет все выражения внутри `SmartTable`: ячейки `Formula` и условия/формулы сносок.
    fn check_table_exprs(&mut self, table: &'a SmartTable) {
        if self.errors.len() >= MAX_TYPECHECK_ERRORS {
            return;
        }
        let (cell_ctx, mut vars) = (format!("table:{}.cell", table.id), HashSet::new());
        for entry in &table.entries {
            if self.errors.len() >= MAX_TYPECHECK_ERRORS {
                break;
            }
            if let CellValue::Formula(expr) = &entry.cell {
                self.check_formula(table, expr, &mut vars, &cell_ctx);
            }
        }
        for m in &table.modifiers {
            if self.errors.len() >= MAX_TYPECHECK_ERRORS {
                break;
            }
            let mctx = format!("table:{}.mod:{}", table.id, m.id);
            self.expect_bool(&m.when, &mut vars, &mctx, 0);
            if let ModifierOp::OverrideCell(CellValue::Formula(expr)) = &m.op {
                self.check_formula(table, expr, &mut vars, &mctx);
            }
        }
    }
    /// Проверяет арность и типы аргументов вызова `SmartTable`.
    pub(super) fn check_table_args(
        &mut self,
        t: &SmartTable,
        args: &'a [Expr],
        v: &mut HashSet<&'a str>,
        ctx: &str,
        d: usize,
    ) {
        let (expected, actual) = (t.axes.len(), args.len());
        if actual != expected {
            let table_id = t.id.clone();
            self.push_err(TypeError::WrongTableArity {
                table_id,
                expected,
                actual,
            });
        }
        for (i, arg) in args.iter().enumerate() {
            let (ty, ax) = (self.check_expr(arg, v, ctx, d + 1), t.axes.get(i));
            if let (Some(ty), Some(ax)) = (ty, ax)
                && !axis_accepts_expr_type(ax, &ty)
            {
                let c = format!("{ctx}.arg[{i}]");
                self.mismatch(&c, format!("ось `{}`", ax.name), ty.kind_name());
            }
        }
    }
    /// Проверяет ссылки, совместимость ролей и непустоту области `scope` в `OntologyClosure`.
    pub(super) fn check_non_empty_scope(
        &mut self,
        sc: &OntologyScope,
        on_e: impl FnOnce() -> TypeError,
    ) {
        self.check_scope_refs(sc);
        if scope_is_empty(sc, self.closure) {
            self.push_err(on_e());
        }
    }
    /// Проверяет правило `RuleIr`: области селектора, предикаты, `context`, `exclude_when` и `body`.
    fn check_rule(&mut self, rule: &'a RuleIr) {
        use TypeError as E;
        let id = &rule.id;
        let on_sub = || E::EmptyRuleSubjectScope(id.clone());
        self.check_non_empty_scope(&rule.selector.subject_scope, on_sub);
        if let Some(ref fs) = rule.selector.facility_scope {
            self.check_non_empty_scope(fs, || E::Scope(ScopeError::EmptyClassIntersection));
        }
        if rule.context.is_none() && !rule.selector.context_predicates.is_empty() {
            let c = format!("rule:{id}.selector");
            let exp = "context: Some(...) при непустых context_predicates".to_owned();
            self.mismatch(&c, exp, "context: None".to_owned());
        }
        for pred in &rule.selector.context_predicates {
            let pid = pred.prop_id();
            match self.graph.property(pid) {
                None => self.push_err(E::UnknownProperty(pid)),
                Some(def) if !pred.is_sound_for_type(&def.value_type) => {
                    let c = format!("rule:{id}.selector.pred");
                    let exp = format!("предикат для {}", prop_type_kind_name(&def.value_type));
                    self.mismatch(&c, exp, "несовместимый SelectorPredicate".to_owned());
                }
                Some(_) => {}
            }
        }
        let mut vars = HashSet::new();
        if let Some(e) = &rule.context {
            self.expect_bool(e, &mut vars, &format!("rule:{id}.context"), 0);
        }
        if let Some(e) = &rule.exclude_when {
            self.expect_bool(e, &mut vars, &format!("rule:{id}.exclude_when"), 0);
        }
        let alts: &'a [Expr] = match &rule.body {
            RuleBody::Assertion {
                target,
                alternatives,
            } => {
                self.expect_bool(target, &mut vars, &format!("rule:{id}.target"), 0);
                &alternatives.branches
            }
            RuleBody::TableCheck {
                table_id,
                args,
                target_expr,
                cmp,
                alternatives,
            } => {
                let ctx = format!("rule:{id}.table_check");
                let t_ty = self.check_expr(target_expr, &mut vars, &ctx, 0);
                if let Some(&t) = self.tables.get(table_id.as_str()) {
                    self.check_table_args(t, args, &mut vars, &ctx, 0);
                    if let Some(ty) = t_ty
                        && !table_cmp_compatible(&ty, *cmp, &t.output_type)
                    {
                        let exp = format!("{cmp:?} с {}", prop_type_kind_name(&t.output_type));
                        self.mismatch(&ctx, exp, ty.kind_name());
                    }
                } else {
                    self.push_err(E::UnknownTable(table_id.clone()));
                    for a in args {
                        let _ = self.check_expr(a, &mut vars, &ctx, 0);
                    }
                }
                &alternatives.branches
            }
            RuleBody::ManualCheck { .. } => &[],
        };
        let alt_ctx = format!("rule:{id}.alt");
        for b in alts {
            self.expect_bool(b, &mut vars, &alt_ctx, 0);
        }
    }
}
