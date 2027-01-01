//! Валидирующая десериализация `RawSmartTable` и структурные инварианты `SmartTable`.

use std::collections::HashSet;

use normacore_core::{PhysicalQuantity, PropertyType, UnitOfMeasure};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ir::table::{
    AxisKey, AxisMatchMode, CellValue, InterpolationMode, ModifierOp, ModifierPolicy, SmartTable,
    TableAxis, TableDomain, TableEntry, TableModifier,
};
use crate::ir::types::{
    IrValidationError, LiteralValue, MAX_IDENTIFIER_LEN, MAX_IN_SET_ITEMS, MAX_MODIFIERS_PER_TABLE,
    MAX_SOURCE_BYTES, MAX_TABLE_AXES, MAX_TABLE_ENTRIES, check_limit, sanitize_error_snippet,
    validate_ident,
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
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(IrValidationError::SourceTooLarge {
                actual: bytes.len(),
                max: MAX_SOURCE_BYTES,
            });
        }
        serde_json::from_slice(bytes).map_err(|e| {
            IrValidationError::JsonParse(sanitize_error_snippet(&e.to_string(), MAX_IDENTIFIER_LEN))
        })
    }

    /// Проверяет все структурные инварианты, единицы СИ и `DoS`-лимиты таблицы `SmartTable`.
    pub fn validate(&self) -> Result<(), IrValidationError> {
        self.validate_inner(true)
    }

    /// Проверяет структуру таблицы; `validate_exprs = false` пропускает повторный обход `Expr`.
    pub(crate) fn validate_inner(&self, validate_exprs: bool) -> Result<(), IrValidationError> {
        validate_ident("table.id", &self.id)?;
        let invalid = |reason: String| IrValidationError::InvalidTable {
            table_id: self.id.clone(),
            reason,
        };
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
        validate_output_type_and_unit(&self.id, &self.output_type, self.output_unit)?;
        for axis in &self.axes {
            validate_ident("table_axis.name", &axis.name)?;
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
            for (axis, key) in self.axes.iter().zip(&entry.keys) {
                key.validate()?;
                validate_axis_key_for_axis(&self.id, axis, key)?;
            }
            validate_cell_for_output(&self.id, &entry.cell, &self.output_type, validate_exprs)?;
        }
        let mut mod_ids = HashSet::with_capacity(self.modifiers.len());
        for modifier in &self.modifiers {
            validate_ident("table_modifier.id", &modifier.id)?;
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
                validate_exprs,
            )?;
        }
        Ok(())
    }

    /// Проверяет точное соответствие между `self.interpolation` и осями `AxisMatchMode::Interpolate`.
    fn validate_interpolation(&self) -> Result<(), IrValidationError> {
        let invalid = |reason: String| IrValidationError::InvalidTable {
            table_id: self.id.clone(),
            reason,
        };
        let check_axis = |idx: usize| -> Result<(), IrValidationError> {
            let Some(axis) = self.axes.get(idx) else {
                return Err(invalid(format!(
                    "индекс оси интерполяции {idx} вне диапазона"
                )));
            };
            if axis.match_mode != AxisMatchMode::Interpolate {
                return Err(invalid(format!("ось {idx} должна иметь режим Interpolate")));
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
                check_axis(axis)?;
                vec![axis]
            }
            InterpolationMode::Interpolate2DSimplicial { axis_x, axis_y, .. }
            | InterpolationMode::Interpolate2DBilinear { axis_x, axis_y } => {
                if axis_x == axis_y {
                    return Err(invalid(
                        "оси 2D-интерполяции axis_x и axis_y обязаны различаться".to_owned(),
                    ));
                }
                check_axis(axis_x)?;
                check_axis(axis_y)?;
                vec![axis_x, axis_y]
            }
        };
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

/// Проверяет допустимость `output_type` (скаляр/`Range`/`FireRating`, лимиты `Enum`) и `output_unit`.
fn validate_output_type_and_unit(
    table_id: &str,
    output_type: &PropertyType,
    output_unit: Option<UnitOfMeasure>,
) -> Result<(), IrValidationError> {
    let invalid = |reason: String| IrValidationError::InvalidTable {
        table_id: table_id.to_owned(),
        reason,
    };
    if !output_type.has_valid_units() {
        return Err(invalid("некорректные единицы СИ в output_type".to_owned()));
    }
    match output_type {
        PropertyType::ScalarQuantity { quantity, .. } | PropertyType::Range { quantity, .. } => {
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
            Some(u) => Err(invalid(format!(
                "ScalarInt несовместим с output_unit {u:?}"
            ))),
        },
        PropertyType::ScalarEnum { allowed_values } => {
            if allowed_values.is_empty() {
                return Err(invalid(
                    "output_type ScalarEnum не может быть пустым".to_owned(),
                ));
            }
            check_limit("output_enum_values", allowed_values.len(), MAX_IN_SET_ITEMS)?;
            if output_unit.is_some() {
                return Err(invalid("output_unit запрещён для ScalarEnum".to_owned()));
            }
            Ok(())
        }
        PropertyType::ScalarBool
        | PropertyType::ScalarString
        | PropertyType::ScalarDate
        | PropertyType::FireRating => {
            if output_unit.is_some() {
                return Err(invalid(
                    "output_unit запрещён для неразмерного output_type".to_owned(),
                ));
            }
            Ok(())
        }
        PropertyType::Array { .. } | PropertyType::Struct { .. } => Err(invalid(
            "SmartTable поддерживает только скалярный output_type, Range и FireRating".to_owned(),
        )),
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
                "нечисловая ось `{}` не может иметь единицу {u:?}",
                axis.name
            ),
        }),
    }
}

/// Проверяет соответствие ключа `key` домену, режиму и единице оси `axis`.
fn validate_axis_key_for_axis(
    table_id: &str,
    axis: &TableAxis,
    key: &AxisKey,
) -> Result<(), IrValidationError> {
    let bad = |msg: &str| IrValidationError::InvalidTable {
        table_id: table_id.to_owned(),
        reason: format!("ось `{}`: {msg}", axis.name),
    };
    if axis.match_mode == AxisMatchMode::Interpolate && !matches!(key, AxisKey::Exact(_)) {
        return Err(bad("ось Interpolate требует строго AxisKey::Exact"));
    }
    match (&axis.domain, key) {
        (TableDomain::RationalRange { .. }, AxisKey::RationalRange { .. })
        | (
            TableDomain::RationalRange { .. },
            AxisKey::Exact(LiteralValue::Rational(_) | LiteralValue::Int(_)),
        )
        | (TableDomain::IntRange { .. }, AxisKey::IntRange { .. })
        | (TableDomain::IntRange { .. }, AxisKey::Exact(LiteralValue::Int(_)))
        | (
            TableDomain::EnumSet { .. },
            AxisKey::Exact(LiteralValue::Enum(_) | LiteralValue::String(_)),
        )
        | (TableDomain::BoolDomain, AxisKey::Exact(LiteralValue::Bool(_)))
        | (
            TableDomain::Ontology(_),
            AxisKey::OntologyScope(_) | AxisKey::Exact(LiteralValue::Class(_)),
        ) => Ok(()),
        (
            TableDomain::RationalRange { .. },
            AxisKey::Exact(LiteralValue::Quantity { quantity, unit, .. }),
        ) => match axis.unit {
            Some(u) if !unit.is_compatible_with(u.quantity()) => {
                Err(IrValidationError::IncompatibleLiteralUnit {
                    quantity: u.quantity(),
                    unit: *unit,
                })
            }
            None if !matches!(
                quantity,
                PhysicalQuantity::Dimensionless | PhysicalQuantity::Slope | PhysicalQuantity::Count
            ) =>
            {
                Err(bad("размерный ключ на безразмерной оси"))
            }
            _ => Ok(()),
        },
        (TableDomain::IntRange { .. }, AxisKey::Exact(LiteralValue::Rational(r)))
            if r.is_integer() =>
        {
            Ok(())
        }
        (
            TableDomain::IntRange { .. },
            AxisKey::Exact(LiteralValue::Quantity { quantity, unit, .. }),
        ) if matches!(
            quantity,
            PhysicalQuantity::Dimensionless | PhysicalQuantity::Count
        ) && axis
            .unit
            .is_none_or(|u| unit.is_compatible_with(u.quantity())) =>
        {
            Ok(())
        }
        _ => Err(bad("несовместимый тип ключа для домена оси")),
    }
}

/// Проверяет `CellValue` на локальные инварианты и полную совместимость с `output_type`.
fn validate_cell_for_output(
    table_id: &str,
    cell: &CellValue,
    output_type: &PropertyType,
    validate_exprs: bool,
) -> Result<(), IrValidationError> {
    let bad = |msg: &str| IrValidationError::InvalidTable {
        table_id: table_id.to_owned(),
        reason: msg.to_owned(),
    };
    match cell {
        CellValue::Value(lit) => {
            lit.validate()?;
            match (output_type, lit) {
                (
                    PropertyType::ScalarQuantity { quantity, .. },
                    LiteralValue::Quantity { unit, .. },
                ) => {
                    if !unit.is_compatible_with(*quantity) {
                        return Err(IrValidationError::IncompatibleLiteralUnit {
                            quantity: *quantity,
                            unit: *unit,
                        });
                    }
                    Ok(())
                }
                (
                    PropertyType::ScalarQuantity { .. },
                    LiteralValue::Rational(_) | LiteralValue::Int(_),
                )
                | (PropertyType::ScalarInt, LiteralValue::Int(_))
                | (PropertyType::ScalarBool, LiteralValue::Bool(_))
                | (PropertyType::ScalarString, LiteralValue::String(_))
                | (PropertyType::ScalarDate, LiteralValue::Date(_))
                | (PropertyType::FireRating, LiteralValue::FireRating(_)) => Ok(()),
                (
                    PropertyType::ScalarEnum { allowed_values },
                    LiteralValue::Enum(s) | LiteralValue::String(s),
                ) => {
                    if allowed_values.iter().any(|v| v == s) {
                        Ok(())
                    } else {
                        Err(bad(
                            "значение Enum ячейки не входит в output_type.allowed_values",
                        ))
                    }
                }
                (PropertyType::Range { .. }, _) => {
                    Err(bad("ячейка Value недопустима при output_type = Range"))
                }
                _ => Err(bad("тип литерала ячейки несовместим с output_type")),
            }
        }
        CellValue::Range { min, max, unit } => {
            if min > max {
                return Err(IrValidationError::InvalidRangeBounds);
            }
            match output_type {
                PropertyType::Range { quantity, .. } => {
                    if let Some(u) = unit
                        && !u.is_compatible_with(*quantity)
                    {
                        return Err(IrValidationError::IncompatibleLiteralUnit {
                            quantity: *quantity,
                            unit: *u,
                        });
                    }
                    Ok(())
                }
                _ => Err(bad(
                    "ячейка CellValue::Range требует output_type = PropertyType::Range",
                )),
            }
        }
        CellValue::Formula(expr) => {
            if validate_exprs {
                expr.validate()?;
            }
            Ok(())
        }
        CellValue::CrossRef(clause) => validate_ident("cell.cross_ref", clause),
        CellValue::NotRegulated | CellValue::Prohibited => Ok(()),
    }
}

/// Проверяет `ModifierOp`, включая числовой `output_type` и запрет `Scale` для температуры.
fn validate_modifier_op(
    table_id: &str,
    op: &ModifierOp,
    output_type: &PropertyType,
    output_unit: Option<UnitOfMeasure>,
    validate_exprs: bool,
) -> Result<(), IrValidationError> {
    let is_numeric_out = matches!(
        output_type,
        PropertyType::ScalarQuantity { .. } | PropertyType::Range { .. } | PropertyType::ScalarInt
    );
    let is_temp = matches!(
        output_type,
        PropertyType::ScalarQuantity {
            quantity: PhysicalQuantity::Temperature,
            ..
        } | PropertyType::Range {
            quantity: PhysicalQuantity::Temperature,
            ..
        }
    ) || output_unit.is_some_and(|u| u.quantity() == PhysicalQuantity::Temperature);
    match op {
        ModifierOp::Scale(_) | ModifierOp::Add(_) | ModifierOp::Clamp { .. } if !is_numeric_out => {
            Err(IrValidationError::InvalidTable {
                table_id: table_id.to_owned(),
                reason: "числовой модификатор недопустим для нечислового output_type".to_owned(),
            })
        }
        ModifierOp::Scale(k) => {
            if !k.is_positive() {
                return Err(IrValidationError::NonPositiveModifierScale);
            }
            if is_temp {
                return Err(IrValidationError::InvalidTable {
                    table_id: table_id.to_owned(),
                    reason: "модификатор Scale запрещён для аффинной температуры".to_owned(),
                });
            }
            Ok(())
        }
        ModifierOp::Add(_) => Ok(()),
        ModifierOp::OverrideCell(cell) => {
            validate_cell_for_output(table_id, cell, output_type, validate_exprs)
        }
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
        table.validate_inner(false)?;
        Ok(table)
    }
}
