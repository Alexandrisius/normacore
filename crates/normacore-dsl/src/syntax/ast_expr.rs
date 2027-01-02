//! Символические литералы `DslLit`, выражения `DslExpr` и итеративный `Drop` без stack overflow.

use normacore_core::{
    ExactRational, FireResistanceRating, NormDate, PhysicalQuantity, RoundMode, UnitOfMeasure,
};

use crate::ir::{
    AggregateOp, AggregationScope, BinaryOp, ProjectContextField, SiteContextField,
    SpatialLocality, SpatialPredicateKind, UnaryOp,
};
use crate::syntax::ast::DslOntologyScope;

/// Константный литерал в AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslLit {
    /// Точное целое `i64`.
    Int(i64),
    /// Безразмерное рациональное число.
    Rational(ExactRational),
    /// Физическая величина СИ.
    Quantity {
        /// Рациональное значение.
        value: ExactRational,
        /// Физическая размерность СИ.
        quantity: PhysicalQuantity,
        /// Единица измерения СИ.
        unit: UnitOfMeasure,
    },
    /// Булево значение.
    Bool(bool),
    /// Строковый литерал.
    String(String),
    /// Код перечисления (`@CODE`).
    Enum(String),
    /// Календарная дата (`date(YYYY-MM-DD)`).
    Date(NormDate),
    /// Предел огнестойкости (`fire_rating(REI120)`).
    FireRating(FireResistanceRating),
    /// Ссылка на класс T-Box (`class(Wall)`).
    Class(String),
}

/// Символическое выражение `Rule DSL` (18 вариантов, 1-в-1 с `Core IR::Expr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DslExpr {
    /// Константный литерал.
    Literal(DslLit),
    /// Свойство проверяемой сущности `self.<prop>`.
    SelfProp(String),
    /// Первичный класс `self.class`.
    SelfClass,
    /// Свойство связанной переменной `<var>.<prop>`.
    VarProp {
        /// Имя переменной итерации.
        var: String,
        /// Код свойства.
        prop: String,
    },
    /// Свойство связанного объекта `self.<rel>-><prop>`.
    RelatedProp {
        /// Код функциональной связи.
        relation: String,
        /// Код свойства.
        prop: String,
    },
    /// Поле `ProjectContextData` (`project.<field>`).
    ProjectField(ProjectContextField),
    /// Поле `SiteContextData` (`site.<field>`).
    SiteField(SiteContextField),
    /// Проверка наличия роли `self.has_role(<Role>)`.
    HasRole(String),
    /// Проверка принадлежности классу `self.is_class(<Class>)`.
    IsClass(String),
    /// Унарная операция (`!`, `-`, `abs`).
    Unary {
        /// Оператор.
        op: UnaryOp,
        /// Операнд.
        expr: Box<Self>,
    },
    /// Бинарная операция.
    Binary {
        /// Оператор.
        op: BinaryOp,
        /// Левый операнд.
        left: Box<Self>,
        /// Правый операнд.
        right: Box<Self>,
    },
    /// Явное округление `round(expr, step [, unit], mode)`.
    Round {
        /// Округляемое выражение.
        expr: Box<Self>,
        /// Строго положительный шаг округления.
        step: ExactRational,
        /// Опциональная целевая единица СИ.
        unit: Option<UnitOfMeasure>,
        /// Режим округления.
        mode: RoundMode,
    },
    /// Ленивое ветвление `if cond then t else e`.
    If {
        /// Условие.
        cond: Box<Self>,
        /// Ветка при истине.
        then_branch: Box<Self>,
        /// Ветка при лжи.
        else_branch: Box<Self>,
    },
    /// Проверка диапазона `expr in [min..max]`.
    InRange {
        /// Проверяемое выражение.
        expr: Box<Self>,
        /// Нижняя граница.
        min: Box<Self>,
        /// Верхняя граница.
        max: Box<Self>,
        /// Включена ли нижняя граница.
        inclusive_min: bool,
        /// Включена ли верхняя граница.
        inclusive_max: bool,
    },
    /// Проверка принадлежности множеству `expr in { ... }`.
    InSet {
        /// Проверяемое выражение.
        expr: Box<Self>,
        /// Список литералов.
        values: Vec<DslLit>,
    },
    /// Вызов скалярной таблицы `table("id", args...)`.
    TableLookup {
        /// Идентификатор таблицы.
        table_id: String,
        /// Аргументы осей.
        args: Vec<Self>,
    },
    /// Агрегация / квантор с явным `AggregationScope`.
    Aggregate {
        /// Вид агрегата.
        op: AggregateOp,
        /// Имя переменной.
        var: String,
        /// Область целевых сущностей.
        target_scope: DslOntologyScope,
        /// Опциональная связь от `self`.
        via_relation: Option<String>,
        /// Пространственный/логический контекст агрегации.
        agg_scope: AggregationScope,
        /// Опциональный код свойства группировки `group_by`.
        group_by: Option<String>,
        /// Опциональный фильтр `where`.
        filter: Option<Box<Self>>,
        /// Опциональное тело агрегата.
        body: Option<Box<Self>>,
        /// Опциональная единица результата для `sum`.
        result_unit: Option<UnitOfMeasure>,
    },
    /// Вызов 3D-геометрического предиката `spatial.<pred>(...)`.
    SpatialCall {
        /// Вид 3D-предиката.
        predicate: SpatialPredicateKind,
        /// Пространственная локальность.
        locality: SpatialLocality,
        /// Опциональная область целевых объектов.
        target_scope: Option<DslOntologyScope>,
        /// Именованные параметры вызова.
        params: Vec<(String, Self)>,
    },
}

impl DslExpr {
    /// Возвращает `true`, если узел не содержит вложенных подвыражений `DslExpr`.
    const fn is_leaf(&self) -> bool {
        matches!(
            self,
            Self::Literal(_)
                | Self::SelfProp(_)
                | Self::SelfClass
                | Self::VarProp { .. }
                | Self::RelatedProp { .. }
                | Self::ProjectField(_)
                | Self::SiteField(_)
                | Self::HasRole(_)
                | Self::IsClass(_)
        )
    }
}

/// Переносит не-листовых потомков `DslExpr` в итеративный стек освобождения.
fn drain_dsl_expr_children(node: &mut DslExpr, stack: &mut Vec<DslExpr>) {
    let mut take_boxes = |boxes: &mut [&mut Box<DslExpr>]| {
        for b in boxes {
            if !b.is_leaf() {
                stack.push(std::mem::replace(b.as_mut(), DslExpr::SelfClass));
            }
        }
    };
    match node {
        DslExpr::Unary { expr, .. } | DslExpr::Round { expr, .. } | DslExpr::InSet { expr, .. } => {
            take_boxes(&mut [expr]);
        }
        DslExpr::Binary { left, right, .. } => take_boxes(&mut [left, right]),
        DslExpr::If {
            cond,
            then_branch,
            else_branch,
        } => take_boxes(&mut [cond, then_branch, else_branch]),
        DslExpr::InRange { expr, min, max, .. } => take_boxes(&mut [expr, min, max]),
        DslExpr::TableLookup { args, .. } => stack.extend(std::mem::take(args)),
        DslExpr::Aggregate { filter, body, .. } => {
            stack.extend(filter.take().into_iter().chain(body.take()).map(|b| *b));
        }
        DslExpr::SpatialCall { params, .. } => {
            stack.extend(std::mem::take(params).into_iter().map(|(_, e)| e));
        }
        _ => {}
    }
}

impl Drop for DslExpr {
    /// Итеративно освобождает дерево `DslExpr`, исключая stack overflow на глубоких AST.
    fn drop(&mut self) {
        if self.is_leaf() {
            return;
        }
        let mut stack = Vec::new();
        drain_dsl_expr_children(self, &mut stack);
        while let Some(mut node) = stack.pop() {
            drain_dsl_expr_children(&mut node, &mut stack);
        }
    }
}
