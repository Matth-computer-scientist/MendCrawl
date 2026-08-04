//! LLM-assisted selector repair. Never used for extraction itself — only to
//! propose replacement selectors when `mendcrawl-core` detects a break, and
//! every proposal is executed against real HTML before being trusted.

pub mod candidate;
pub mod client;
pub mod prompt;
pub mod validate;

pub use candidate::{parse_candidates, SelectorCandidate};
pub use client::LlmClient;
pub use prompt::{build_bootstrap_prompt, build_repair_prompt};
pub use validate::{best_candidate, validate_candidates, ValidatedSelector};

use mendcrawl_core::FieldType;

/// End-to-end repair attempt for one broken field: builds the prompt, calls
/// the LLM, parses candidates, and validates them against `html`. Returns
/// `Ok(None)` if no candidate passed validation (a "definitive failure" for
/// this run, to be surfaced in the run summary).
pub async fn heal_field(
    client: &LlmClient,
    html: &str,
    field_name: &str,
    old_selector: &str,
    expected_type: FieldType,
    max_candidates: u32,
    min_confidence: f32,
    clean_regex: Option<&str>,
) -> anyhow::Result<Option<ValidatedSelector>> {
    let prompt = build_repair_prompt(html, field_name, old_selector, expected_type, max_candidates);
    let raw_response = client.complete(&prompt).await?;
    let candidates = parse_candidates(&raw_response)?;
    Ok(best_candidate(html, &candidates, expected_type, min_confidence, clean_regex))
}
