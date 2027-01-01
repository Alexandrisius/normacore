//! Высокопроизводительная виртуальная машина исполнения правил (`Rule VM`).
//! Использует Sparse Typed CSC (`RoaringBitmap` + `ScaledI64`), sound `RuleSelector` pushdown, `ExactRational`, `rayon` и `ClashMatrix`.

use normacore_core::ComplianceStatus;
use normacore_dsl::RuleHeader;
use normacore_geo::ElementGeometryMeta;

/// Результат проверки одного элемента по одному скомпилированному правилу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFinding {
    /// Идентификатор проверенного правила.
    pub rule_id: String,
    /// Внутренний индекс элемента в снапшоте модели.
    pub element_idx: u32,
    /// Итоговый статус соответствия.
    pub status: ComplianceStatus,
}

/// Базовый Fail-Closed фильтр геометрии перед запуском пространственного правила (инвариант I8).
#[must_use]
pub fn evaluate_geometry_gate(rule: &RuleHeader, geo: &ElementGeometryMeta) -> Option<RuleFinding> {
    if geo.quality.is_usable_for_strict_check() {
        return None;
    }
    Some(RuleFinding {
        rule_id: rule.id.clone(),
        element_idx: geo.element_idx,
        status: ComplianceStatus::Indeterminate,
    })
}

#[cfg(test)]
mod tests {
    use normacore_core::{ComplianceStatus, DeonticModality, GeometryQuality};
    use normacore_dsl::{DecidabilityProfile, RuleHeader};
    use normacore_geo::{ElementGeometryMeta, LocalPoint3};

    use super::evaluate_geometry_gate;

    #[test]
    fn failed_geometry_returns_indeterminate_not_pass() {
        let rule = RuleHeader {
            id: String::from("r-geo-1"),
            source_span: String::from("СН п. 5.1"),
            modality: DeonticModality::Must,
            profile: DecidabilityProfile::SpatialOracle,
        };
        let bad_geo = ElementGeometryMeta {
            element_idx: 42,
            quality: GeometryQuality::Failed,
            anchor: LocalPoint3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        };
        let finding = evaluate_geometry_gate(&rule, &bad_geo);
        assert_eq!(
            finding.map(|f| f.status),
            Some(ComplianceStatus::Indeterminate)
        );
    }
}
