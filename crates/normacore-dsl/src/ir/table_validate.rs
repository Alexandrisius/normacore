//! Валидирующая десериализация `RawSmartTable` и структурные инварианты `SmartTable`.

use normacore_core::{PropertyType, UnitOfMeasure};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::table::{
    AxisMatchMode, InterpolationMode, ModifierPolicy, SmartTable, TableAxis, TableEntry,
    TableModifier,
};
use crate::ir::types::{
    IrValidationError, MAX_MODIFIERS_PER_TABLE, MAX_TABLE_AXES, MAX_TABLE_ENTRIES,
};

/// Непроверенный DTO для валидирующей десериализации `SmartTable`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(rename = "SmartTable")]
pub(crate) struct RawSmartTable {
    id: String,
    source_span: String,
    axes: Vec<TableAxis>,
    interpolation: InterpolationMode,
    output_type: PropertyType,
    output_unit: Option<UnitOfMeasure>,
    entries: Vec<TableEntry>,
    modifier_policy: ModifierPolicy,
    modifiers: Vec<TableModifier>,
}

impl SmartTable {
    /// Проверяет все структурные инварианты и `DoS`-лимиты таблицы `SmartTable`.
    pub fn validate(&self) -> Result<(), IrValidationError> {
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
        let check_len = |kind, actual, max| {
            if actual > max {
                Err(IrValidationError::CollectionLimitExceeded { kind, actual, max })
            } else {
                Ok(())
            }
        };
        check_len("table_axes", self.axes.len(), MAX_TABLE_AXES)?;
        check_len("table_entries", self.entries.len(), MAX_TABLE_ENTRIES)?;
        check_len(
            "table_modifiers",
            self.modifiers.len(),
            MAX_MODIFIERS_PER_TABLE,
        )?;
        if !self.output_type.has_valid_units() {
            return Err(invalid("некорректные единицы СИ в output_type".to_owned()));
        }
        if let Some(unit) = self.output_unit
            && let PropertyType::ScalarQuantity { quantity, .. }
            | PropertyType::Range { quantity, .. } = &self.output_type
            && !unit.is_compatible_with(*quantity)
        {
            return Err(IrValidationError::IncompatibleLiteralUnit {
                quantity: *quantity,
                unit,
            });
        }
        for axis in &self.axes {
            axis.domain.validate(&self.id)?;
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
            entry.cell.validate()?;
        }
        for modifier in &self.modifiers {
            modifier.when.validate()?;
            modifier.op.validate()?;
        }
        Ok(())
    }

    /// Проверяет корректность ссылок на оси в `self.interpolation`.
    fn validate_interpolation(&self) -> Result<(), IrValidationError> {
        let check_interp_axis = |idx: usize| -> Result<(), IrValidationError> {
            let Some(axis) = self.axes.get(idx) else {
                return Err(IrValidationError::InvalidTable {
                    table_id: self.id.clone(),
                    reason: format!("индекс оси интерполяции {idx} вне диапазона"),
                });
            };
            if axis.match_mode != AxisMatchMode::Interpolate {
                return Err(IrValidationError::InvalidTable {
                    table_id: self.id.clone(),
                    reason: format!("ось {idx} должна иметь режим AxisMatchMode::Interpolate"),
                });
            }
            Ok(())
        };
        match self.interpolation {
            InterpolationMode::ExactMatch => Ok(()),
            InterpolationMode::Interpolate1D { axis } => check_interp_axis(axis),
            InterpolationMode::Interpolate2DSimplicial { axis_x, axis_y, .. }
            | InterpolationMode::Interpolate2DBilinear { axis_x, axis_y } => {
                if axis_x == axis_y {
                    return Err(IrValidationError::InvalidTable {
                        table_id: self.id.clone(),
                        reason: "оси 2D-интерполяции axis_x и axis_y обязаны различаться"
                            .to_owned(),
                    });
                }
                check_interp_axis(axis_x)?;
                check_interp_axis(axis_y)
            }
        }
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
        table.validate()?;
        Ok(table)
    }
}
