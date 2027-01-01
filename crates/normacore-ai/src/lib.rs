//! Конвейер автономной оцифровки норм (DOCX XML + VLM PDF),
//! защита чистоты онтологии (Staging & Deduplication Gate)
//! и локальный инференс Decision Models маппинга (`ort` ONNX Runtime + `bosk`).

use normacore_dsl::RuleHeader;
use normacore_formal::is_fully_smt_decidable;

/// Решение серверного Deduplication Gate перед добавлением термина в онтологию (инвариант I7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagingGateDecision {
    /// Высокое сходство (≥ 0.85): связать с существующим концептом и добавить синоним.
    LinkExistingAsSynonym,
    /// Серая зона (0.60..0.85): отправить в очередь ревью методолога.
    RouteForStewardReview,
    /// Новый термин (< 0.60): создать кандидата в Staging под корнем Upper Ontology.
    StageNewCandidate,
}

/// Классифицирует оценку сходства кандидата по трём зонам Deduplication Gate.
#[must_use]
pub fn classify_dedup_score(score: f32) -> StagingGateDecision {
    if score >= 0.85 {
        StagingGateDecision::LinkExistingAsSynonym
    } else if score >= 0.60 {
        StagingGateDecision::RouteForStewardReview
    } else {
        StagingGateDecision::StageNewCandidate
    }
}

/// Возвращает `true`, если сгенерированное агентом правило можно прогнать через полный SMT-гейт.
#[must_use]
pub fn requires_full_smt_gate(rule: &RuleHeader) -> bool {
    is_fully_smt_decidable(rule)
}

#[cfg(test)]
mod tests {
    use super::{StagingGateDecision, classify_dedup_score};

    #[test]
    fn dedup_gate_splits_three_zones_correctly() {
        assert_eq!(
            classify_dedup_score(0.91),
            StagingGateDecision::LinkExistingAsSynonym
        );
        assert_eq!(
            classify_dedup_score(0.72),
            StagingGateDecision::RouteForStewardReview
        );
        assert_eq!(
            classify_dedup_score(0.40),
            StagingGateDecision::StageNewCandidate
        );
    }
}
