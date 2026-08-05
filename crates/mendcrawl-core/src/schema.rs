use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The expected type of a scraped field's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Float,
    Int,
}

/// Optional rule for flagging a suspicious *value* change on an otherwise
/// successfully extracted field — the complement to selector-breakage
/// detection. A working selector that suddenly returns "price: $0.01" or
/// "Out of stock" is a signal worth surfacing even though nothing broke
/// structurally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyRule {
    /// For `float`/`int` fields: flag a run-over-run relative change larger
    /// than this fraction (e.g. `0.5` flags a >50% jump or drop).
    #[serde(default)]
    pub max_pct_change: Option<f64>,
    /// For any field: flag when the new value exactly matches one of these
    /// strings (e.g. `["Out of stock", "Unavailable"]`).
    #[serde(default)]
    pub alert_on_values: Option<Vec<String>>,
}

/// Declarative description of a single field to extract: where to find it
/// (CSS selector) and what shape the value must have.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSchema {
    /// CSS selector to extract this field. Omit it (or leave `null`) to use
    /// selector-less extraction instead: the LLM reads the page directly and
    /// returns the field's value according to `description`, with no CSS to
    /// write or maintain. Requires `healing.enabled` and an LLM client, and
    /// (unlike selector repair) calls the LLM on every run since there is no
    /// selector to cache.
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    #[serde(default)]
    pub required: bool,
    /// Regex applied to raw text before type coercion (e.g. strip "€" from a price).
    #[serde(default)]
    pub clean_regex: Option<String>,
    /// Optional anomaly rule for this field's *value*, independent of
    /// whether the selector itself still resolves.
    #[serde(default)]
    pub anomaly: Option<AnomalyRule>,
    /// Human-readable hint for what this field means, used to guide
    /// selector-less LLM extraction (ignored when `selector` is set).
    #[serde(default)]
    pub description: Option<String>,
}

/// The full extraction schema for a site: one [`FieldSchema`] per named field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteSchema {
    pub fields: HashMap<String, FieldSchema>,
}

/// A value successfully extracted and coerced to its expected [`FieldType`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum ExtractedValue {
    String(String),
    Float(f64),
    Int(i64),
}

impl ExtractedValue {
    pub fn as_raw_string(&self) -> String {
        match self {
            ExtractedValue::String(s) => s.clone(),
            ExtractedValue::Float(f) => f.to_string(),
            ExtractedValue::Int(i) => i.to_string(),
        }
    }
}
