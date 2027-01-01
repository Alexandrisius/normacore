//! Валидирующая десериализация `RawSmartTable` и структурные инварианты `SmartTable`.

use std::collections::HashSet;

use normacore_core::{PhysicalQuantity, PropertyType, UnitOfMeasure};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::table::{
    AxisMatchMode, CellValue, InterpolationMode, ModifierOp, ModifierPolicy, SmartTable, TableAxis,
    TableDomain, TableEntry, TableModifier,
};
use crate::ir::types::{
    IrValidationError, LiteralValue, MAX_MODIFIERS_PER_TABLE, MAX_TABLE_AXES, MAX_TABLE_ENTRIES,
    check_limit,
};

/// Непроверенный DTO для валидирующей десериализации `SmartTable`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(rename = "SmartTable")]
pub(crate) struct RawSmartTable {
    /// Уникальный идентификатор таблицы в пакете.
    id: String,
    /// Ссылка на номер таблицы в нормативном документе.
    source_span: String,
    /// Оси входных параметров таблицы (`1..=MAX_TABLE_AXES`).
    axes: Vec<TableAxis>,
    /// Режим интерполяции (единый в VM и `Z3`).
    interpolation: InterpolationMode,
    /// Ожидаемый тип результата ячейки.
    output_type: PropertyType,
    /// Единица измерения СИ для числовых ячеек и модификаторов `Add`/`Clamp`.
    output_unit: Option<UnitOfMeasure>,
    /// Список ячеек таблицы (`<= MAX_TABLE_ENTRIES`).
    entries: Vec<TableEntry>,
    /// Политика комбинирования сработавших модификаторов.
    modifier_policy: ModifierPolicy,
    /// Список сносок-модификаторов (`<= MAX_MODIFIERS_PER_TABLE`).
    modifiers: Vec<TableModifier>,
}

impl SmartTable {
    /// Проверяет все структурные инварианты, единицы СИ и `DoS`-лимиты таблицы `SmartTable`.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Проверяет структуру таблицы; `validate_exprs = false` пропускает повторный обход `Expr`.
    pub(crate) fn validate_inner(&self, validate_exprs: bool) -> Result<(), IrValidationError> {
        let invalid = |reason: String| IrValidationError::InvalidTable {
            table_id: self.id.clone(),
            reason,
        };
        if self.id.trim().is_empty() {
            return Err(invalid("пустой идентификатор таблицы".to_owned()));
        }
        if self.axes.is_empty() {
            return Err(invalid("таблица обязана иметь хотя бы одну ось".to_owned()));
        }
        check_limit("table_axes", self.axes.len(), MAX_TABLE_AXES)?;
        check_limit("table_entries", self.entries.len(), MAX_TABLE_ENTRIES)?;
        check_limit(
            "table_modifiers",
            self.modifiers.len(),
            MAX_MODIFIERS_PER_TABLE,
        )?;
        if !self.output_type.has_valid_units() {
            return Err(invalid("некорректные единицы СИ в output_type".to_owned()));
        }
        let out_qty = output_quantity(&self.output_type);
        if let Some(unit) = self.output_unit
            && let Some(quantity) = out_qty
            && !unit.is_compatible_with(quantity)
        {
            return Err(IrValidationError::IncompatibleLiteralUnit { quantity, unit });
        }
        for axis in &self.axes {
            axis.domain.validate(&self.id)?;
            validate_axis_unit(&self.id, axis)?;
        }
        self.validate_interpolation()?;
        for entry in &self.entries {
            if entry.keys.len() != self.axes.len() {
                return Err(invalid(format!(
                    "число ключей ячейки ({}) != числу осей ({})",
                    entry.keys.len(),
                    self.axes.len()
                )));
            }
            for key in &entry.keys {
                key.validate()?;
            }
            validate_cell_for_output(&entry.cell, out_qty, validate_exprs)?;
        }
        let mut mod_ids = HashSet::with_capacity(self.modifiers.len());
        for modifier in &self.modifiers {
            if modifier.id.trim().is_empty() {
                return Err(IrValidationError::EmptyIdentifier {
                    kind: "table_modifier.id",
                });
            }
            if !mod_ids.insert(modifier.id.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "table_modifier",
                    id: modifier.id.clone(),
                });
            }
            if validate_exprs {
                modifier.when.validate()?;
            }
            validate_modifier_op(&self.id, &modifier.op, out_qty, validate_exprs)?;
        }
        Ok(())
    }

    /// Проверяет точное соответствие между `self.interpolation` и осями `AxisMatchMode::Interpolate`.
    fn validate_interpolation(&self) -> Result<(), IrValidationError> {
        let invalid = |reason: String| IrValidationError::InvalidTable {
            table_id: self.id.clone(),
            reason,
        };
        let check_interp_axis = |idx: usize| -> Result<(), IrValidationError> {
            let Some(axis) = self.axes.get(idx) else {
                return Err(invalid(format!(
                    "индекс оси интерполяции {idx} вне диапазона"
                )));
            };
            if axis.match_mode != AxisMatchMode::Interpolate {
                return Err(invalid(format!(
                    "ось {idx} должна иметь режим AxisMatchMode::Interpolate"
                )));
            }
            if !matches!(
                axis.domain,
                TableDomain::RationalRange { .. } | TableDomain::IntRange { .. }
            ) {
                return Err(invalid(format!(
                    "ось интерполяции {idx} обязана иметь числовой домен"
                )));
            }
            Ok(())
        };
        let expected: Vec<usize> = match self.interpolation {
            InterpolationMode::ExactMatch => Vec::new(),
            InterpolationMode::Interpolate1D { axis } => {
                check_interp_axis(axis)?;
                vec![axis]
            }
            InterpolationMode::Interpolate2DSimplicial { axis_x, axis_y, .. }
            | InterpolationMode::Interpolate2DBilinear { axis_x, axis_y } => {
                if axis_x == axis_y {
                    return Err(invalid(
                        "оси 2D-интерполяции axis_x и axis_y обязаны различаться".to_owned(),
                    ));
                }
                check_interp_axis(axis_x)?;
                check_interp_axis(axis_y)?;
                vec![axis_x, axis_y]
            }
        };
        // Осиротевшие `Interpolate`-оси, не указанные в `interpolation`, запрещены (Fail-Closed).
        for (idx, axis) in self.axes.iter().enumerate() {
            if axis.match_mode == AxisMatchMode::Interpolate && !expected.contains(&idx) {
                return Err(invalid(format!(
                    "ось {idx} имеет режим Interpolate, но не указана в interpolation"
                )));
            }
        }
        Ok(())
    }
}

/// Извлекает физическую размерность из `output_type`, если выход таблицы размерный.
const fn output_quantity(output_type: &PropertyType) -> Option<PhysicalQuantity> {
    match output_type {
        PropertyType::ScalarQuantity { quantity, .. } | PropertyType::Range { quantity, .. } => {
            Some(*quantity)
        }
        _ => None,
    }
}

/// Проверяет совместимость `TableAxis.unit` с `TableAxis.domain`.
fn validate_axis_unit(table_id: &str, axis: &TableAxis) -> Result<(), IrValidationError> {
    match (&axis.domain, axis.unit) {
        (TableDomain::RationalRange { .. }, _)
        | (_, None)
        | (TableDomain::IntRange { .. }, Some(UnitOfMeasure::Piece)) => Ok(()),
        (TableDomain::IntRange { .. }, Some(u)) => Err(IrValidationError::InvalidTable {
            table_id: table_id.to_owned(),
            reason: format!("ось IntRange `{}` несовместима с единицей {u:?}", axis.name),
        }),
        (_, Some(u)) => Err(IrValidationError::InvalidTable {
            table_id: table_id.to_owned(),
            reason: format!(
                "нечисловая ось `{}` не может иметь единицу измерения {u:?}",
                axis.name
            ),
        }),
    }
}

/// Проверяет `CellValue` на локальные инварианты и совместимость единиц СИ с `output_type`.
fn validate_cell_for_output(
    cell: &CellValue,
    out_qty: Option<PhysicalQuantity>,
    validate_exprs: bool,
) -> Result<(), IrValidationError> {
    match cell {
        CellValue::Value(lit) => {
            lit.validate()?;
            if let (Some(expected), LiteralValue::Quantity { unit, .. }) = (out_qty, lit)
                && !unit.is_compatible_with(expected)
            {
                return Err(IrValidationError::IncompatibleLiteralUnit {
                    quantity: expected,
                    unit: *unit,
                });
            }
            Ok(())
        }
        CellValue::Range { min, max, unit } => {
            if min > max {
                return Err(IrValidationError::InvalidRangeBounds);
            }
            if let (Some(expected), Some(u)) = (out_qty, unit)
                && !u.is_compatible_with(expected)
            {
                return Err(IrValidationError::IncompatibleLiteralUnit {
                    quantity: expected,
                    unit: *u,
                });
            }
            Ok(())
        }
        CellValue::Formula(expr) => {
            if validate_exprs {
                expr.validate()?;
            }
            Ok(())
        }
        CellValue::NotRegulated | CellValue::Prohibited | CellValue::CrossRef(_) => Ok(()),
    }
}

/// Проверяет `ModifierOp`, включая запрет `Scale` для аффинной температуры.
fn validate_modifier_op(
    table_id: &str,
    op: &ModifierOp,
    out_qty: Option<PhysicalQuantity>,
    validate_exprs: bool,
) -> Result<(), IrValidationError> {
    match op {
        ModifierOp::Scale(k) => {
            if !k.is_positive() {
                return Err(IrValidationError::NonPositiveModifierScale);
            }
            if out_qty == Some(PhysicalQuantity::Temperature) {
                return Err(IrValidationError::InvalidTable {
                    table_id: table_id.to_owned(),
                    reason: "модификатор Scale запрещён для аффинной температуры".to_owned(),
                });
            }
            Ok(())
        }
        ModifierOp::Add(_) => Ok(()),
        ModifierOp::OverrideCell(cell) => validate_cell_for_output(cell, out_qty, validate_exprs),
        ModifierOp::Clamp { .. } => op.validate(),
    }
}

impl TryFrom<RawSmartTable> for SmartTable {
    type Error = IrValidationError;

    fn try_from(raw: RawSmartTable) -> Result<Self, Self::Error> {
        let table = Self {
            id: raw.id,
            source_span: raw.source_span,
            axes: raw.axes,
            interpolation: raw.interpolation,
            output_type: raw.output_type,
            output_unit: raw.output_unit,
            entries: raw.entries,
            modifier_policy: raw.modifier_policy,
            modifiers: raw.modifiers,
        };
        // `Expr` внутри `raw` уже провалидированы `TryFrom<RawExpr>`, повторный обход не нужен.
        table.validate_inner(false)?;
        Ok(table)
    }
}
