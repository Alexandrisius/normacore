//! Вспомогательные проверки осей, ключей, ячеек и модификаторов `SmartTable`.

use std::collections::HashSet;

use normacore_core::{PhysicalQuantity, PropertyType, UnitOfMeasure, convert_exact};

use crate::ir::table::{AxisKey, AxisMatchMode, CellValue, ModifierOp, TableAxis, TableDomain};
use crate::ir::types::{IrValidationError, LiteralValue, validate_ident};

/// Короткий конструктор `IrValidationError::InvalidTable`.
pub(crate) fn bad_tbl(table_id: &str, reason: impl Into<String>) -> IrValidationError {
    IrValidationError::InvalidTable {
        table_id: table_id.to_owned(),
        reason: reason.into(),
    }
}

/// Проверяет, является ли `PropertyType` числовым скаляром (`ScalarQuantity` или `ScalarInt`).
pub(crate) const fn is_numeric_scalar(ty: &PropertyType) -> bool {
    matches!(
        ty,
        PropertyType::ScalarQuantity { .. } | PropertyType::ScalarInt
    )
}

/// Проверяет совместимость `TableAxis.match_mode` и `TableAxis.unit` с `TableAxis.domain`.
pub(crate) fn validate_axis_mode_and_unit(
    table_id: &str,
    axis: &TableAxis,
) -> Result<(), IrValidationError> {
    if axis.match_mode == AxisMatchMode::Range
        && !matches!(
            axis.domain,
            TableDomain::RationalRange { .. } | TableDomain::IntRange { .. }
        )
    {
        return Err(bad_tbl(
            table_id,
            format!("ось `{}`: режим Range требует числового домена", axis.name),
        ));
    }
    match (&axis.domain, axis.unit) {
        (TableDomain::RationalRange { .. }, _)
        | (_, None)
        | (TableDomain::IntRange { .. }, Some(UnitOfMeasure::Piece)) => Ok(()),
        (TableDomain::IntRange { .. }, Some(u)) => Err(bad_tbl(
            table_id,
            format!("ось IntRange `{}` несовместима с единицей {u:?}", axis.name),
        )),
        (_, Some(u)) => Err(bad_tbl(
            table_id,
            format!(
                "нечисловая ось `{}` не может иметь единицу {u:?}",
                axis.name
            ),
        )),
    }
}

/// Проверяет соответствие ключа `key` домену, режиму (`Exact`/`Range`/`Interpolate`) и единице оси.
pub(crate) fn validate_axis_key_for_axis(
    table_id: &str,
    axis: &TableAxis,
    key: &AxisKey,
) -> Result<(), IrValidationError> {
    let bad = |msg: &str| bad_tbl(table_id, format!("ось `{}`: {msg}", axis.name));
    if axis.match_mode == AxisMatchMode::Interpolate && !matches!(key, AxisKey::Exact(_)) {
        return Err(bad("ось Interpolate требует строго AxisKey::Exact"));
    }
    if axis.match_mode == AxisMatchMode::Exact
        && matches!(
            key,
            AxisKey::RationalRange { .. } | AxisKey::IntRange { .. }
        )
    {
        return Err(bad("ось Exact не принимает диапазонный ключ"));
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
                PhysicalQuantity::Dimensionless | PhysicalQuantity::Slope
            ) =>
            {
                Err(bad("размерный или штучный ключ требует явной axis.unit"))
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
            AxisKey::Exact(LiteralValue::Quantity {
                value,
                quantity: PhysicalQuantity::Count,
                unit,
            }),
        ) if axis
            .unit
            .is_none_or(|u| unit.is_compatible_with(u.quantity())) =>
        {
            let target = axis.unit.unwrap_or(UnitOfMeasure::Piece);
            let conv = convert_exact(value, *unit, target)
                .map_err(|_| bad("несовместимая единица ключа IntRange"))?;
            if conv.is_integer() {
                Ok(())
            } else {
                Err(bad("нецелый Quantity-ключ на оси IntRange"))
            }
        }
        _ => Err(bad("несовместимый тип ключа для домена оси")),
    }
}

/// Проверяет `CellValue` за $O(1)$ по предсобранному `allowed_enum` и совместимость с `output_type`.
pub(crate) fn validate_cell_for_output(
    table_id: &str,
    cell: &CellValue,
    output_type: &PropertyType,
    allowed_enum: Option<&HashSet<&str>>,
    validate_exprs: bool,
) -> Result<(), IrValidationError> {
    match cell {
        CellValue::Value(lit) => {
            lit.validate()?;
            match (output_type, lit) {
                (
                    PropertyType::ScalarQuantity { quantity, .. },
                    LiteralValue::Quantity { unit, .. },
                ) if !unit.is_compatible_with(*quantity) => {
                    Err(IrValidationError::IncompatibleLiteralUnit {
                        quantity: *quantity,
                        unit: *unit,
                    })
                }
                (
                    PropertyType::ScalarQuantity { .. },
                    LiteralValue::Quantity { .. }
                    | LiteralValue::Rational(_)
                    | LiteralValue::Int(_),
                )
                | (PropertyType::ScalarInt, LiteralValue::Int(_))
                | (PropertyType::ScalarBool, LiteralValue::Bool(_))
                | (PropertyType::ScalarString, LiteralValue::String(_))
                | (PropertyType::ScalarDate, LiteralValue::Date(_))
                | (PropertyType::FireRating, LiteralValue::FireRating(_)) => Ok(()),
                (
                    PropertyType::ScalarEnum { allowed_values },
                    LiteralValue::Enum(s) | LiteralValue::String(s),
                ) if allowed_enum.map_or_else(
                    || allowed_values.iter().any(|v| v == s),
                    |set| set.contains(s.as_str()),
                ) =>
                {
                    Ok(())
                }
                (PropertyType::Range { .. }, _) => Err(bad_tbl(
                    table_id,
                    "ячейка Value недопустима при output_type = Range",
                )),
                _ => Err(bad_tbl(
                    table_id,
                    "тип литерала ячейки несовместим с output_type",
                )),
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
                _ => Err(bad_tbl(
                    table_id,
                    "ячейка Range требует output_type = Range",
                )),
            }
        }
        CellValue::Formula(expr) => {
            if matches!(output_type, PropertyType::Range { .. }) {
                return Err(bad_tbl(
                    table_id,
                    "ячейка Formula недопустима при output_type = Range",
                ));
            }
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
pub(crate) fn validate_modifier_op(
    table_id: &str,
    op: &ModifierOp,
    output_type: &PropertyType,
    output_unit: Option<UnitOfMeasure>,
    allowed_enum: Option<&HashSet<&str>>,
    validate_exprs: bool,
) -> Result<(), IrValidationError> {
    let is_numeric_out =
        is_numeric_scalar(output_type) || matches!(output_type, PropertyType::Range { .. });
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
            Err(bad_tbl(
                table_id,
                "числовой модификатор недопустим для нечислового output_type",
            ))
        }
        ModifierOp::Scale(k) => {
            if !k.is_positive() {
                return Err(IrValidationError::NonPositiveModifierScale);
            }
            if is_temp {
                return Err(bad_tbl(
                    table_id,
                    "модификатор Scale запрещён для аффинной температуры",
                ));
            }
            Ok(())
        }
        ModifierOp::Add(_) => Ok(()),
        ModifierOp::OverrideCell(cell) => {
            validate_cell_for_output(table_id, cell, output_type, allowed_enum, validate_exprs)
        }
        ModifierOp::Clamp { .. } => op.validate(),
    }
}
