//! 4-уровневое слияние областей применимости (`Scope Inheritance`) и извлечение предикатов
//! для sound `RoaringBitmap` pushdown (`RuleSelector`).

use normacore_core::{
    ClassId, Jurisdiction, LifecycleScope, NormDate, OntologyClosure, OntologyScope, PropId, RoleId,
};
use thiserror::Error;

use crate::ir::{
    BinaryOp, ChapterScope, ClauseScope, DocumentScope, Expr, MAX_EXPR_DEPTH, MAX_EXPR_NODES,
    MAX_IN_SET_ITEMS, MAX_META_LIST_ITEMS, MAX_SCOPE_ITEMS, MAX_SELECTOR_PREDICATES, MergedScope,
    PartialRegulatoryScope, RegulatoryScope, RuleScopeOverride, SelectorCmpOp, SelectorPredicate,
    UnaryOp,
};
use crate::typecheck::checker::scope_is_empty;

type ScRes<T = ()> = Result<T, ScopeError>;
type ClsTriple = (Vec<ClassId>, Vec<ClassId>, bool);

/// Ошибки слияния областей `Scope Inheritance` и стратификации `DerivedProperties`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScopeError {
    /// Область проверяемых элементов `subject_scope` не задана ни на одном из 4 уровней.
    #[error("область проверяемых элементов subject_scope не задана ни на одном уровне")]
    MissingSubjectScope,
    /// Пересечение классов родительской и дочерней областей `OntologyScope` оказалось пустым.
    #[error("пустое пересечение классов в OntologyScope")]
    EmptyClassIntersection,
    /// Класс отсутствует среди активных классов в `OntologyClosure`.
    #[error("неизвестный или удалённый класс в OntologyClosure: {0:?}")]
    UnknownClass(ClassId),
    /// Роль отсутствует среди активных ролей в `OntologyClosure`.
    #[error("неизвестная или удалённая роль в OntologyClosure: {0:?}")]
    UnknownRole(RoleId),
    /// Конфликт ролей: требуемая роль исключена (напрямую/через предка) или несовместима по `DisjointWith`.
    #[error("конфликт ролей {left:?} и {right:?} в OntologyScope")]
    ConflictingRoles {
        /// Первая конфликтующая роль.
        left: RoleId,
        /// Вторая конфликтующая (или исключённая) роль.
        right: RoleId,
    },
    /// Несовместимые юрисдикции при сужении регуляторной области (например, `By` и `Ru`).
    #[error("несовместимые юрисдикции: родительская {parent:?}, дочерняя {child:?}")]
    IncompatibleJurisdiction {
        /// Юрисдикция родительского уровня.
        parent: Jurisdiction,
        /// Конфликтующая юрисдикция дочернего уровня.
        child: Jurisdiction,
    },
    /// Пересечение этапов жизненного цикла `lifecycle_scope` оказалось пустым.
    #[error("пустое пересечение этапов жизненного цикла lifecycle_scope")]
    EmptyLifecycleIntersection,
    /// Окно действия редакции выродилось (`effective_from > effective_until`).
    #[error("пустое окно действия нормы: effective_from ({from}) > effective_until ({until})")]
    EmptyEffectiveWindow {
        /// Нижняя граница окна действия.
        from: NormDate,
        /// Верхняя граница окна действия.
        until: NormDate,
    },
    /// Дублирующееся определение производного свойства в пакете.
    #[error("дублирующееся производное свойство DerivedProperty: {0:?}")]
    DuplicateDerivedProperty(PropId),
    /// Производное свойство не зарегистрировано в `OntologyGraph`.
    #[error("производное свойство {0:?} отсутствует в OntologyGraph")]
    UnknownDerivedProperty(PropId),
    /// Свойство в `OntologyGraph` не помечено флагом `is_derived`.
    #[error("свойство {0:?} в OntologyGraph не помечено как is_derived")]
    PropertyNotMarkedDerived(PropId),
    /// Обнаружен цикл зависимостей между производными свойствами `DerivedProperties`.
    #[error("обнаружен цикл зависимостей DerivedProperties: {}", fmt_prop_cycle(.0))]
    DerivedCycle(Vec<PropId>),
    /// Превышено максимальное число слоёв стратификации `MAX_DERIVED_LAYERS`.
    #[error("превышен лимит слоёв DerivedProperties для {prop_id:?}: слой {layer} > {max}")]
    MaxDerivedLayersExceeded {
        /// Идентификатор производного свойства.
        prop_id: PropId,
        /// Вычисленный номер слоя.
        layer: u16,
        /// Максимально допустимый номер слоя.
        max: u16,
    },
    /// Превышено максимальное число производных свойств `MAX_DERIVED_PER_PKG`.
    #[error("превышен лимит числа DerivedProperties: {actual} > {max}")]
    TooManyDerivedProperties {
        /// Фактическое число производных свойств.
        actual: usize,
        /// Максимально допустимое число.
        max: usize,
    },
    /// Превышен `DoS`-лимит элементов в списках области (`MAX_SCOPE_ITEMS` / `MAX_META_LIST_ITEMS`).
    #[error("превышен лимит элементов в области применимости: {actual} > {max}")]
    ScopeLimitExceeded {
        /// Фактическое число элементов.
        actual: u64,
        /// Максимально допустимое число.
        max: usize,
    },
    /// Превышено максимальное число таблиц `SmartTable` в пакете (`MAX_TABLES_PER_PKG`).
    #[error("превышен лимит числа SmartTable в пакете: {actual} > {max}")]
    TooManyTables {
        /// Фактическое число таблиц.
        actual: usize,
        /// Максимально допустимое число.
        max: usize,
    },
    /// Превышено максимальное число зависимостей у одного производного свойства.
    #[error("превышен лимит зависимостей DerivedProperty {prop_id:?}: {actual} > {max}")]
    TooManyDependencies {
        /// Идентификатор производного свойства.
        prop_id: PropId,
        /// Фактическое число зависимостей.
        actual: usize,
        /// Максимально допустимое число.
        max: usize,
    },
}

/// Форматирует список `PropId` цикла с усечением до 16 элементов (защита от log flooding).
fn fmt_prop_cycle(ids: &[PropId]) -> String {
    let head: Vec<_> = ids.iter().take(16).map(|p| format!("{p:?}")).collect();
    let s = head.join(", ");
    if ids.len() > 16 {
        format!("{s}, ... (+{})", ids.len() - 16)
    } else {
        s
    }
}

/// Выполняет 4-уровневое сужение области применимости (`Document -> Chapter -> Clause -> Rule`).
pub fn merge_scopes(
    doc: &DocumentScope,
    ch: Option<&ChapterScope>,
    cl_s: Option<&ClauseScope>,
    rule: Option<&RuleScopeOverride>,
    cl: &OntologyClosure,
) -> Result<MergedScope, ScopeError> {
    check_len(doc.regulatory.lifecycle_scope.len(), MAX_META_LIST_ITEMS)?;
    let mut regulatory = doc.regulatory.clone();
    regulatory.lifecycle_scope = dedup_lc(&regulatory.lifecycle_scope);
    check_window(regulatory.effective_from, regulatory.effective_until)?;
    let (mut facility_scope, mut subj) = (None, None);
    narrow_scope(&mut facility_scope, doc.facility_scope.as_ref(), cl)?;
    narrow_scope(&mut subj, doc.subject_scope.as_ref(), cl)?;
    let layers = [
        ch.map(|x| (&x.regulatory, &x.facility_scope, &x.subject_scope)),
        cl_s.map(|x| (&x.regulatory, &x.facility_scope, &x.subject_scope)),
        rule.map(|x| (&x.regulatory, &x.facility_scope, &x.subject_scope)),
    ];
    for (r, f, s) in layers.into_iter().flatten() {
        apply_regulatory(&mut regulatory, r)?;
        narrow_scope(&mut facility_scope, f.as_ref(), cl)?;
        narrow_scope(&mut subj, s.as_ref(), cl)?;
    }
    check_len(regulatory.lifecycle_scope.len(), MAX_META_LIST_ITEMS)?;
    let subject_scope = subj.ok_or(ScopeError::MissingSubjectScope)?;
    for sc in facility_scope.iter().chain(std::iter::once(&subject_scope)) {
        check_scope(sc, None)?;
        if scope_is_empty(sc, cl) {
            return Err(ScopeError::EmptyClassIntersection);
        }
    }
    Ok(MergedScope {
        regulatory,
        facility_scope,
        subject_scope,
    })
}
/// Сужает опциональную область `cur` новым слоем `nxt` (нормализация или пересечение).
fn narrow_scope(
    cur: &mut Option<OntologyScope>,
    nxt: Option<&OntologyScope>,
    cl: &OntologyClosure,
) -> ScRes {
    let Some(c) = nxt else { return Ok(()) };
    check_scope(c, Some(cl))?;
    let (pr, pe) = cur.as_ref().map_or((&[][..], &[][..]), |p| {
        (&p.required_roles, &p.excluded_roles)
    });
    let req = merge_dedup(pr, &c.required_roles);
    let exc = merge_dedup(pe, &c.excluded_roles);
    validate_roles(&req, &exc, cl)?;
    let (inc, exc_c, sub) = cur
        .as_ref()
        .map_or_else(|| Ok(compact_cls(c)), |p| merge_class_sets(p, c, cl))?;
    let mut m = cls_scope(inc, exc_c, sub);
    (m.required_roles, m.excluded_roles) = (req, exc);
    check_scope(&m, None)?;
    if !m.include_classes.is_empty() && scope_is_empty(&m, cl) {
        return Err(ScopeError::EmptyClassIntersection);
    }
    *cur = Some(m);
    Ok(())
}
/// Проверяет лимит длины списка области против `DoS`.
fn check_len(n: usize, max: usize) -> ScRes {
    if n > max {
        let actual = u64::try_from(n).unwrap_or(u64::MAX);
        return Err(ScopeError::ScopeLimitExceeded { actual, max });
    }
    Ok(())
}
/// Проверяет `DoS`-лимит `MAX_SCOPE_ITEMS` для 4 списков и (при `Some(cl)`) активность классов.
fn check_scope(s: &OntologyScope, cl: Option<&OntologyClosure>) -> ScRes {
    let a = s.include_classes.len().max(s.exclude_classes.len());
    let b = s.required_roles.len().max(s.excluded_roles.len());
    check_len(a.max(b), MAX_SCOPE_ITEMS)?;
    if let Some(cl) = cl {
        for &cid in s.include_classes.iter().chain(&s.exclude_classes) {
            if cl.ancestors_of(cid).is_none() {
                return Err(ScopeError::UnknownClass(cid));
            }
        }
    }
    Ok(())
}
/// Строит область только с классами `inc`/`exc` и флагом `sub`.
fn cls_scope(inc: Vec<ClassId>, exc: Vec<ClassId>, sub: bool) -> OntologyScope {
    let mut s = OntologyScope::default();
    (s.include_classes, s.exclude_classes, s.include_subclasses) = (inc, exc, sub);
    s
}
/// Возвращает отсортированный дедуплицированный вектор из объединения срезов `a` и `b`.
fn merge_dedup<T: Copy + Ord>(a: &[T], b: &[T]) -> Vec<T> {
    let mut out = [a, b].concat();
    out.sort_unstable();
    out.dedup();
    out
}
/// Возвращает компактную копию классовой части `OntologyScope` с дедупликацией.
fn compact_cls(s: &OntologyScope) -> ClsTriple {
    let inc = merge_dedup(&s.include_classes, &[]);
    let exc = merge_dedup(&s.exclude_classes, &[]);
    (inc, exc, s.include_subclasses)
}
/// Распаковывает битмап классов в `Vec<ClassId>` только если размер `<= MAX_SCOPE_ITEMS`.
fn unpack(actual: u64, it: impl Iterator<Item = u32>) -> ScRes<Vec<ClassId>> {
    let max = MAX_SCOPE_ITEMS;
    if actual > u64::try_from(max).unwrap_or(u64::MAX) {
        return Err(ScopeError::ScopeLimitExceeded { actual, max });
    }
    Ok(it.map(ClassId).collect())
}
/// Сливает множества классов `p` и `c` без лишней распаковки `RoaringBitmap`.
fn merge_class_sets(
    p: &OntologyScope,
    c: &OntologyScope,
    cl: &OntologyClosure,
) -> ScRes<ClsTriple> {
    let (pi, pe, ps) = (&p.include_classes, &p.exclude_classes, p.include_subclasses);
    let (ci, ce, cs) = (&c.include_classes, &c.exclude_classes, c.include_subclasses);
    let rex = |xs: &[ClassId], sub| cl.resolve_scope(&cls_scope(xs.to_vec(), Vec::new(), sub));
    if pi.is_empty() && ci.is_empty() {
        if ps == cs || pe.is_empty() || ce.is_empty() {
            let sub = if ce.is_empty() { ps } else { cs };
            return Ok((Vec::new(), merge_dedup(pe, ce), sub));
        }
        let bm = &rex(pe, ps) | &rex(ce, cs);
        return Ok((Vec::new(), unpack(bm.len(), bm.iter())?, false));
    }
    if pi.is_empty() || ci.is_empty() {
        let (src, emp) = if ci.is_empty() { (p, c) } else { (c, p) };
        if ps == cs || emp.exclude_classes.is_empty() {
            let (inc, exc) = (merge_dedup(&src.include_classes, &[]), merge_dedup(pe, ce));
            return Ok((inc, exc, src.include_subclasses));
        }
        let base = cl.resolve_scope(src);
        let bm = &base - &rex(&emp.exclude_classes, emp.include_subclasses);
        return match (bm.is_empty(), bm == base) {
            (true, _) => Err(ScopeError::EmptyClassIntersection),
            (_, true) => Ok(compact_cls(src)),
            _ => Ok((unpack(bm.len(), bm.iter())?, Vec::new(), false)),
        };
    }
    let (bm_p, bm_c) = (cl.resolve_scope(p), cl.resolve_scope(c));
    let bm = &bm_p & &bm_c;
    match (bm.is_empty(), bm == bm_c, bm == bm_p) {
        (true, _, _) => return Err(ScopeError::EmptyClassIntersection),
        (_, true, _) => return Ok(compact_cls(c)),
        (_, _, true) => return Ok(compact_cls(p)),
        _ => {}
    }
    if ps && cs {
        let excl = merge_dedup(pe, ce);
        if excl.len() <= MAX_SCOPE_ITEMS {
            for inc in [pi, ci] {
                let cand = cls_scope(merge_dedup(inc, &[]), excl.clone(), true);
                if cl.resolve_scope(&cand) == bm {
                    return Ok((cand.include_classes, cand.exclude_classes, true));
                }
            }
        }
    }
    Ok((unpack(bm.len(), bm.iter())?, Vec::new(), false))
}
/// Проверяет совместимость обязательных и исключённых ролей за `O(|req|)` без распаковки битмапов.
pub(crate) fn validate_roles(req: &[RoleId], exc: &[RoleId], cl: &OntologyClosure) -> ScRes {
    use ScopeError as E;
    let empty = || cl.resolve_scope(&OntologyScope::default());
    let mut exc_bm = (exc.len() > 4).then(empty);
    for &ex in exc {
        cl.role_ancestors_of(ex).ok_or(E::UnknownRole(ex))?;
        if let Some(bm) = &mut exc_bm {
            bm.insert(ex.0);
        }
    }
    let Some((&first, rest)) = req.split_first() else {
        return Ok(());
    };
    let need_union = !rest.is_empty() && !cl.disjoint_role_pairs().is_empty();
    let mut union = need_union.then(|| (empty(), empty()));
    for &left in req {
        let anc = cl.role_ancestors_of(left).ok_or(E::UnknownRole(left))?;
        let hit = !exc.is_empty() && exc_bm.as_ref().is_none_or(|bm| !anc.is_disjoint(bm));
        if hit && let Some(&right) = exc.iter().find(|ex| anc.contains(ex.0)) {
            return Err(E::ConflictingRoles { left, right });
        }
        if let Some((all_anc, all_forb)) = &mut union
            && let Some(forb) = cl.role_disjoint_forbidden_of(left)
        {
            *all_anc |= anc;
            *all_forb |= forb;
        }
    }
    if let Some((all_anc, all_forb)) = union {
        if !all_anc.is_disjoint(&all_forb)
            && let Some((i, &left)) = req.iter().enumerate().find(|&(_, &r)| {
                cl.role_disjoint_forbidden_of(r)
                    .is_some_and(|f| !f.is_disjoint(&all_anc))
            })
        {
            let lf = cl.role_disjoint_forbidden_of(left);
            let hit = |&r: &RoleId| {
                lf.zip(cl.role_ancestors_of(r))
                    .is_some_and(|(f, a)| !f.is_disjoint(a))
            };
            let right = req[i..].iter().copied().find(hit).unwrap_or(left);
            return Err(E::ConflictingRoles { left, right });
        }
    } else if let Some(a) = cl.role_ancestors_of(first)
        && let Some(f) = cl.role_disjoint_forbidden_of(first)
        && !a.is_disjoint(f)
    {
        let (left, right) = (first, first);
        return Err(E::ConflictingRoles { left, right });
    }
    Ok(())
}
/// Применяет частичное переопределение `PartialRegulatoryScope` к `RegulatoryScope`.
fn apply_regulatory(reg: &mut RegulatoryScope, part: &PartialRegulatoryScope) -> ScRes {
    if let Some(cj) = part.jurisdiction {
        reg.jurisdiction = match (reg.jurisdiction, cj) {
            (Jurisdiction::Eaeu, c) => c,
            (p, Jurisdiction::Eaeu) => p,
            (p, c) if p == c => p,
            (parent, child) => return Err(ScopeError::IncompatibleJurisdiction { parent, child }),
        };
    }
    if let Some(lvl) = part.mandatory_level {
        reg.mandatory_level = lvl;
    }
    if let Some(clc) = &part.lifecycle_scope {
        check_len(clc.len(), MAX_META_LIST_ITEMS)?;
        if !clc.is_empty() && reg.lifecycle_scope.is_empty() {
            reg.lifecycle_scope = dedup_lc(clc);
        } else if !clc.is_empty() {
            reg.lifecycle_scope.retain(|lc| clc.contains(lc));
            if reg.lifecycle_scope.is_empty() {
                return Err(ScopeError::EmptyLifecycleIntersection);
            }
        }
    }
    if let Some(f) = part.effective_from {
        reg.effective_from = Some(reg.effective_from.map_or(f, |p| p.max(f)));
    }
    if let Some(u) = part.effective_until {
        reg.effective_until = Some(reg.effective_until.map_or(u, |p| p.min(u)));
    }
    check_window(reg.effective_from, reg.effective_until)
}
/// Проверяет непустоту окна действия (`effective_from <= effective_until`).
const fn check_window(from: Option<NormDate>, until: Option<NormDate>) -> ScRes {
    if let (Some(f), Some(u)) = (from, until)
        && f.to_yyyymmdd() > u.to_yyyymmdd()
    {
        return Err(ScopeError::EmptyEffectiveWindow { from: f, until: u });
    }
    Ok(())
}
/// Возвращает дедуплицированный список этапов жизненного цикла с сохранением порядка.
fn dedup_lc(items: &[LifecycleScope]) -> Vec<LifecycleScope> {
    let mut out = Vec::with_capacity(items.len());
    for &lc in items {
        if !out.contains(&lc) {
            out.push(lc);
        }
    }
    out
}
/// Итеративно извлекает валидные атомарные предикаты из конъюнкции `context: &Expr`
/// для sound `RoaringBitmap` pushdown (`<= MAX_EXPR_DEPTH`, `<= MAX_EXPR_NODES`).
#[must_use]
pub fn extract_selector_predicates(context: &Expr) -> Vec<SelectorPredicate> {
    use self::{BinaryOp as B, Expr as E};
    let (mut out, mut stack, mut nodes) = (Vec::new(), vec![(context, 1usize)], 0usize);
    while let Some((node, depth)) = stack.pop() {
        nodes += 1;
        if nodes > MAX_EXPR_NODES || out.len() >= MAX_SELECTOR_PREDICATES {
            break;
        }
        if depth > MAX_EXPR_DEPTH {
            continue;
        }
        if let E::Binary {
            op: B::And,
            left,
            right,
        } = node
        {
            stack.extend([(&**right, depth + 1), (&**left, depth + 1)]);
        } else if let Some(p) = extract_atom(node)
            && p.validate().is_ok()
        {
            out.push(p);
        }
    }
    out
}
/// Пытается извлечь один атомарный `SelectorPredicate` из узла выражения.
fn extract_atom(node: &Expr) -> Option<SelectorPredicate> {
    use self::{
        BinaryOp as B, Expr as E, SelectorCmpOp as C, SelectorPredicate as S, UnaryOp::Not,
    };
    let sp = |e: &Expr| {
        if let E::SelfProp(p) = *e {
            Some(p)
        } else {
            None
        }
    };
    let is_csc_lit = |v: &crate::ir::LiteralValue| {
        !matches!(
            v,
            crate::ir::LiteralValue::FireRating(_) | crate::ir::LiteralValue::Class(_)
        )
    };
    let mk_b = |prop, expected| S::PropBool { prop, expected };
    Some(match node {
        E::Binary { op, left, right } => {
            let (prop, value, flip) = match (&**left, &**right) {
                (E::SelfProp(p), E::Literal(v)) if is_csc_lit(v) => (*p, v.clone(), false),
                (E::Literal(v), E::SelfProp(p)) if is_csc_lit(v) => (*p, v.clone(), true),
                _ => return None,
            };
            let cmp = |op, value| S::PropCmp { prop, op, value };
            match op {
                B::Eq => S::PropEq { prop, value },
                B::Neq => S::PropNeq { prop, value },
                B::Lt => cmp(if flip { C::Gt } else { C::Lt }, value),
                B::Le => cmp(if flip { C::Ge } else { C::Le }, value),
                B::Gt => cmp(if flip { C::Lt } else { C::Gt }, value),
                B::Ge => cmp(if flip { C::Le } else { C::Ge }, value),
                _ => return None,
            }
        }
        E::InRange {
            expr: e,
            min,
            max,
            inclusive_min: a,
            inclusive_max: b,
        } => {
            let (E::Literal(lo), E::Literal(hi)) = (&**min, &**max) else {
                return None;
            };
            S::PropRange {
                prop: sp(e)?,
                min: lo.clone(),
                max: hi.clone(),
                inclusive_min: *a,
                inclusive_max: *b,
            }
        }
        E::InSet { expr, values }
            if !values.is_empty()
                && values.len() <= MAX_IN_SET_ITEMS
                && values.iter().all(is_csc_lit) =>
        {
            let (prop, values) = (sp(expr)?, values.clone());
            S::PropIn { prop, values }
        }
        E::SelfProp(prop) => mk_b(*prop, true),
        E::Unary { op: Not, expr } => mk_b(sp(expr)?, false),
        _ => return None,
    })
}
