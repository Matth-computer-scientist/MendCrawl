use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// A single selector proposed by the LLM, with its self-reported confidence
/// and reasoning. Confidence is advisory only — [`crate::validate`] is what
/// actually decides whether a candidate is trustworthy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SelectorCandidate {
    pub selector: String,
    pub confidence: f32,
    pub reasoning: String,
}

/// Parses the LLM's raw text response into a list of candidates. Tolerant of
/// the model wrapping the JSON array in a markdown code fence.
pub fn parse_candidates(raw: &str) -> Result<Vec<SelectorCandidate>> {
    let json_slice = extract_json_array(raw);
    let candidates: Vec<SelectorCandidate> = serde_json::from_str(json_slice)
        .context("failed to parse LLM response as JSON candidate array")?;
    Ok(candidates)
}

fn extract_json_array(raw: &str) -> &str {
    let start = raw.find('[');
    let end = raw.rfind(']');
    match (start, end) {
        (Some(s), Some(e)) if e > s => &raw[s..=e],
        _ => raw.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json_array() {
        let raw =
            r#"[{"selector": "span.price", "confidence": 0.9, "reasoning": "class matches"}]"#;
        let candidates = parse_candidates(raw).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].selector, "span.price");
    }

    #[test]
    fn parses_json_wrapped_in_markdown_fence() {
        let raw = "Here you go:\n```json\n[{\"selector\": \"div.p\", \"confidence\": 0.7, \"reasoning\": \"ok\"}]\n```";
        let candidates = parse_candidates(raw).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].selector, "div.p");
    }
}
