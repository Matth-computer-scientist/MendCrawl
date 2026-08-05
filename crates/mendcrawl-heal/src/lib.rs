//! LLM-assisted selector repair. Never used for extraction itself — only to
//! propose replacement selectors when `mendcrawl-core` detects a break, and
//! every proposal is executed against real HTML before being trusted.

pub mod candidate;
pub mod client;
pub mod prompt;
pub mod schema_extract;
pub mod validate;

pub use candidate::{parse_candidates, SelectorCandidate};
pub use client::{Completion, LlmClient};
pub use prompt::{build_bootstrap_prompt, build_repair_prompt};
pub use schema_extract::{
    build_schema_extraction_prompt, parse_schema_extraction, SchemaExtraction,
};
pub use validate::{best_candidate, validate_candidates, ValidatedSelector};
