use crate::candidate::SelectorCandidate;
use mendcrawl_core::{try_selector, FieldType};
use serde::Serialize;

/// A candidate that was actually executed against the real HTML and
/// confirmed to produce a value of the expected type — not just trusted
/// because the LLM said so.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ValidatedSelector {
    pub selector: String,
    pub confidence: f32,
    pub reasoning: String,
    pub extracted_preview: String,
}

/// Runs every candidate against `html`, keeping only those that actually
/// extract a value of `expected_type`, then returns them ordered by
/// descending confidence with entries below `min_confidence` dropped.
pub fn validate_candidates(
    html: &str,
    candidates: &[SelectorCandidate],
    expected_type: FieldType,
    min_confidence: f32,
    clean_regex: Option<&str>,
) -> Vec<ValidatedSelector> {
    let mut validated: Vec<ValidatedSelector> = candidates
        .iter()
        .filter(|c| c.confidence >= min_confidence)
        .filter_map(|c| {
            let value = try_selector(html, &c.selector, expected_type, clean_regex).ok()?;
            Some(ValidatedSelector {
                selector: c.selector.clone(),
                confidence: c.confidence,
                reasoning: c.reasoning.clone(),
                extracted_preview: value.as_raw_string(),
            })
        })
        .collect();

    validated.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap());
    validated
}

/// Convenience: the single best validated candidate, if any survived.
pub fn best_candidate(
    html: &str,
    candidates: &[SelectorCandidate],
    expected_type: FieldType,
    min_confidence: f32,
    clean_regex: Option<&str>,
) -> Option<ValidatedSelector> {
    validate_candidates(html, candidates, expected_type, min_confidence, clean_regex)
        .into_iter()
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_candidate_that_does_not_match() {
        let html = r#"<html><body><span class="price">19.99</span></body></html>"#;
        let candidates = vec![SelectorCandidate {
            selector: "span.nonexistent".to_string(),
            confidence: 0.9,
            reasoning: "guess".to_string(),
        }];
        let result = validate_candidates(html, &candidates, FieldType::Float, 0.5, None);
        assert!(result.is_empty());
    }

    #[test]
    fn accepts_and_ranks_valid_candidates() {
        let html = r#"<html><body><span class="new-price">29.99</span></body></html>"#;
        let candidates = vec![
            SelectorCandidate {
                selector: "span.new-price".to_string(),
                confidence: 0.95,
                reasoning: "class rename detected".to_string(),
            },
            SelectorCandidate {
                selector: "span.missing".to_string(),
                confidence: 0.4,
                reasoning: "low confidence guess".to_string(),
            },
        ];
        let best = best_candidate(html, &candidates, FieldType::Float, 0.6, None).unwrap();
        assert_eq!(best.selector, "span.new-price");
        assert_eq!(best.extracted_preview, "29.99");
    }
}
