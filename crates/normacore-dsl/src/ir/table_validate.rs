//! Валидирующая десериализация `RawSmartTable` и структурные инварианты `SmartTable`.

use std::collections::HashSet;

use normacore_core::{PropertyType, UnitOfMeasure};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::table::{
    AxisMatchMode, InterpolationMode, ModifierPolicy, SmartTable, TableAxis, TableDomain,
    TableEntry, TableModifier,
};
use crate::ir::table_checks::{
    bad_tbl, is_numeric_scalar, validate_axis_key_for_axis, validate_axis_mode_and_unit,
    validate_cell_for_output, validate_modifier_op,
};
use crate::ir::types::{
    IrValidationError, MAX_IN_SET_ITEMS, MAX_MODIFIERS_PER_TABLE, MAX_TABLE_AXES,
    MAX_TABLE_ENTRIES, check_limit, parse_json_bounded, validate_ident, validate_text,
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
    /// Десериализует `SmartTable` из среза `JSON`-байтов с Fail-Closed лимитом `MAX_SOURCE_BYTES`.
    pub fn from_json_slice_bounded(bytes: &[u8]) -> Result<Self, IrValidationError> {
        parse_json_bounded(bytes)
    }

    /// Проверяет все структурные инварианты, единицы СИ и `DoS`-лимиты таблицы `SmartTable`.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Проверяет структуру таблицы; `validate_exprs = false` пропускает повторный обход `Expr`.
    pub(crate) fn validate_inner(&self, validate_exprs: bool) -> Result<(), IrValidationError> {
        validate_ident("table.id", &self.id)?;
        validate_text("table.source_span", &self.source_span)?;
        if self.axes.is_empty() {
            return Err(bad_tbl(&self.id, "таблица обязана иметь хотя бы одну ось"));
        }
        check_limit("table_axes", self.axes.len(), MAX_TABLE_AXES)?;
        check_limit("table_entries", self.entries.len(), MAX_TABLE_ENTRIES)?;
        check_limit(
            "table_modifiers",
            self.modifiers.len(),
            MAX_MODIFIERS_PER_TABLE,
        )?;
        validate_output_type_and_unit(&self.id, &self.output_type, self.output_unit)?;
        if matches!(self.modifier_policy, ModifierPolicy::BestOf(_))
            && !is_numeric_scalar(&self.output_type)
            && (!self.modifiers.is_empty()
                || matches!(self.output_type, PropertyType::Range { .. }))
        {
            return Err(bad_tbl(
                &self.id,
                "политика BestOf требует числового скалярного output_type",
            ));
        }
        let mut axis_names = HashSet::with_capacity(self.axes.len());
        for axis in &self.axes {
            validate_ident("table_axis.name", &axis.name)?;
            if !axis_names.insert(axis.name.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "table_axis",
                    id: axis.name.clone(),
                });
            }
            axis.domain.validate(&self.id)?;
            validate_axis_mode_and_unit(&self.id, axis)?;
        }
        self.validate_interpolation()?;
        let allowed_enum: Option<HashSet<&str>> = match &self.output_type {
            PropertyType::ScalarEnum { allowed_values } => {
                Some(allowed_values.iter().map(String::as_str).collect())
            }
            _ => None,
        };
        for entry in &self.entries {
            if entry.keys.len() != self.axes.len() {
                return Err(bad_tbl(
                    &self.id,
                    format!(
                        "число ключей ячейки ({}) != числу осей ({})",
                        entry.keys.len(),
                        self.axes.len()
                    ),
                ));
            }
            for (axis, key) in self.axes.iter().zip(&entry.keys) {
                key.validate()?;
                validate_axis_key_for_axis(&self.id, axis, key)?;
            }
            validate_cell_for_output(
                &self.id,
                &entry.cell,
                &self.output_type,
                allowed_enum.as_ref(),
                validate_exprs,
            )?;
        }
        let mut mod_ids = HashSet::with_capacity(self.modifiers.len());
        for modifier in &self.modifiers {
            validate_ident("table_modifier.id", &modifier.id)?;
            validate_text("table_modifier.source_note", &modifier.source_note)?;
            if !mod_ids.insert(modifier.id.as_str()) {
                return Err(IrValidationError::DuplicateId {
                    kind: "table_modifier",
                    id: modifier.id.clone(),
                });
            }
            if validate_exprs {
                modifier.when.validate()?;
            }
            validate_modifier_op(
                &self.id,
                &modifier.op,
                &self.output_type,
                self.output_unit,
                allowed_enum.as_ref(),
                validate_exprs,
            )?;
        }
        Ok(())
    }

    /// Проверяет соответствие `self.interpolation`, `output_type` и осей `AxisMatchMode::Interpolate`.
    fn validate_interpolation(&self) -> Result<(), IrValidationError> {
        if self.interpolation != InterpolationMode::ExactMatch
            && !is_numeric_scalar(&self.output_type)
        {
            return Err(bad_tbl(
                &self.id,
                "1D/2D-интерполяция требует числового скалярного output_type",
            ));
        }
        let check_axis = |idx: usize| -> Result<(), IrValidationError> {
            let axis = self.axes.get(idx).ok_or_else(|| {
                bad_tbl(&self.id, format!("ось интерполяции {idx} вне диапазона"))
            })?;
            if axis.match_mode != AxisMatchMode::Interpolate {
                return Err(bad_tbl(
                    &self.id,
                    format!("ось {idx} не в режиме Interpolate"),
                ));
            }
            if !matches!(
                axis.domain,
                TableDomain::RationalRange { .. } | TableDomain::IntRange { .. }
            ) {
                return Err(bad_tbl(
                    &self.id,
                    format!("ось {idx} требует числового домена"),
                ));
            }
            Ok(())
        };
        let expected: &[usize] = match self.interpolation {
            InterpolationMode::ExactMatch => &[],
            InterpolationMode::Interpolate1D { axis } => {
                check_axis(axis)?;
                &[axis]
            }
            InterpolationMode::Interpolate2DSimplicial { axis_x, axis_y, .. }
            | InterpolationMode::Interpolate2DBilinear { axis_x, axis_y } => {
                if axis_x == axis_y {
                    return Err(bad_tbl(&self.id, "axis_x и axis_y обязаны различаться"));
                }
                check_axis(axis_x)?;
                check_axis(axis_y)?;
                &[axis_x, axis_y]
            }
        };
        for (idx, axis) in self.axes.iter().enumerate() {
            if axis.match_mode == AxisMatchMode::Interpolate && !expected.contains(&idx) {
                return Err(bad_tbl(
                    &self.id,
                    format!("ось {idx} имеет режим Interpolate, но не указана в interpolation"),
                ));
            }
        }
        Ok(())
    }
}

/// Проверяет допустимость `output_type` (отсекая `Array`/`Struct` ДО обхода единиц) и `output_unit`.
fn validate_output_type_and_unit(
    table_id: &str,
    output_type: &PropertyType,
    output_unit: Option<UnitOfMeasure>,
) -> Result<(), IrValidationError> {
    match output_type {
        PropertyType::Array { .. } | PropertyType::Struct { .. } => Err(bad_tbl(
            table_id,
            "SmartTable поддерживает только скалярный output_type, Range и FireRating",
        )),
        PropertyType::ScalarQuantity {
            quantity,
            canonical_unit,
        }
        | PropertyType::Range {
            quantity,
            canonical_unit,
        } => {
            if !canonical_unit.is_compatible_with(*quantity) {
                return Err(bad_tbl(
                    table_id,
                    "некорректная canonical_unit в output_type",
                ));
            }
            if let Some(unit) = output_unit
                && !unit.is_compatible_with(*quantity)
            {
                return Err(IrValidationError::IncompatibleLiteralUnit {
                    quantity: *quantity,
                    unit,
                });
            }
            Ok(())
        }
        PropertyType::ScalarInt => match output_unit {
            None | Some(UnitOfMeasure::Piece) => Ok(()),
            Some(u) => Err(bad_tbl(
                table_id,
                format!("ScalarInt несовместим с output_unit {u:?}"),
            )),
        },
        PropertyType::ScalarEnum { allowed_values } => {
            if output_unit.is_some() {
                return Err(bad_tbl(table_id, "output_unit запрещён для ScalarEnum"));
            }
            if allowed_values.is_empty() {
                return Err(bad_tbl(table_id, "ScalarEnum не может быть пустым"));
            }
            check_limit("output_enum_values", allowed_values.len(), MAX_IN_SET_ITEMS)?;
            allowed_values
                .iter()
                .try_for_each(|v| validate_ident("output_enum.value", v))
        }
        PropertyType::ScalarBool
        | PropertyType::ScalarString
        | PropertyType::ScalarDate
        | PropertyType::FireRating => output_unit.map_or(Ok(()), |_| {
            Err(bad_tbl(table_id, "output_unit запрещён для output_type"))
        }),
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
        table.validate_inner(false)?;
        Ok(table)
    }
}
