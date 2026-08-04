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

/// Declarative description of a single field to extract: where to find it
/// (CSS selector) and what shape the value must have.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSchema {
    pub selector: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
    #[serde(default)]
    pub required: bool,
    /// Regex applied to raw text before type coercion (e.g. strip "€" from a price).
    #[serde(default)]
    pub clean_regex: Option<String>,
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
