use crate::schema::{ExtractedValue, FieldSchema, FieldType, SiteSchema};
use regex::Regex;
use scraper::{Html, Selector};
use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ExtractError {
    #[error("selector '{0}' matched no element")]
    NoMatch(String),
    #[error("selector '{0}' is not a valid CSS selector")]
    InvalidSelector(String),
    #[error("value '{raw}' from '{selector}' could not be parsed as {expected:?}")]
    TypeMismatch {
        selector: String,
        raw: String,
        expected: FieldType,
    },
    #[error("required field is missing")]
    Required,
    /// Field has no `selector` configured — it's a selector-less field that
    /// must go through LLM schema extraction instead of CSS matching.
    #[error("field has no selector configured (selector-less extraction required)")]
    NoSelector,
}

pub type FieldResult = Result<ExtractedValue, ExtractError>;

/// The outcome of extracting every field of a [`SiteSchema`] from one page.
#[derive(Debug, Clone)]
pub struct PageExtractionResult {
    pub fields: HashMap<String, FieldResult>,
}

/// Applies a single [`FieldSchema`] to a parsed HTML document and coerces the
/// matched text into the expected [`FieldType`]. Returns
/// [`ExtractError::NoSelector`] for a field with no `selector` configured —
/// the caller is expected to route those to selector-less LLM extraction.
pub fn extract_field(document: &Html, field: &FieldSchema) -> FieldResult {
    let Some(selector_str) = &field.selector else {
        return Err(ExtractError::NoSelector);
    };
    let selector = Selector::parse(selector_str)
        .map_err(|_| ExtractError::InvalidSelector(selector_str.clone()))?;

    let element = document
        .select(&selector)
        .next()
        .ok_or_else(|| ExtractError::NoMatch(selector_str.clone()))?;

    let mut raw: String = element
        .text()
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_string();

    if let Some(pattern) = &field.clean_regex {
        if let Ok(re) = Regex::new(pattern) {
            raw = re.replace_all(&raw, "").to_string();
        }
    }

    coerce(&raw, field.field_type, field.required, selector_str)
}

/// Coerces raw extracted text into the expected [`FieldType`]. Shared by
/// selector-based extraction and selector-less LLM extraction; `context` is
/// only used to label a `TypeMismatch` error (a selector string, or a field
/// name when there was no selector to name).
pub fn coerce(raw: &str, field_type: FieldType, required: bool, context: &str) -> FieldResult {
    match field_type {
        FieldType::String => {
            if raw.is_empty() && required {
                Err(ExtractError::Required)
            } else {
                Ok(ExtractedValue::String(raw.to_string()))
            }
        }
        FieldType::Float => raw
            .trim()
            .parse::<f64>()
            .map(ExtractedValue::Float)
            .map_err(|_| ExtractError::TypeMismatch {
                selector: context.to_string(),
                raw: raw.to_string(),
                expected: FieldType::Float,
            }),
        FieldType::Int => raw
            .trim()
            .parse::<i64>()
            .map(ExtractedValue::Int)
            .map_err(|_| ExtractError::TypeMismatch {
                selector: context.to_string(),
                raw: raw.to_string(),
                expected: FieldType::Int,
            }),
    }
}

/// Runs the full [`SiteSchema`] against one HTML page, extracting every field
/// independently so a single broken selector doesn't abort the others.
pub fn extract_page(html: &str, schema: &SiteSchema) -> PageExtractionResult {
    let document = Html::parse_document(html);
    let fields = schema
        .fields
        .iter()
        .map(|(name, field_schema)| (name.clone(), extract_field(&document, field_schema)))
        .collect();
    PageExtractionResult { fields }
}

/// Tests a single candidate CSS selector string against real HTML and, if it
/// matches, coerces the result to the expected type. Used to validate
/// LLM-proposed selectors before they are trusted. `clean_regex` should
/// normally be copied from the original field's schema, since a repaired
/// selector still needs the same text cleanup (e.g. stripping a currency
/// symbol) to produce a valid value.
pub fn try_selector(
    html: &str,
    selector_str: &str,
    field_type: FieldType,
    clean_regex: Option<&str>,
) -> FieldResult {
    let document = Html::parse_document(html);
    let probe = FieldSchema {
        selector: Some(selector_str.to_string()),
        field_type,
        required: false,
        clean_regex: clean_regex.map(|s| s.to_string()),
        anomaly: None,
        description: None,
    };
    extract_field(&document, &probe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn schema_with(field: FieldSchema) -> SiteSchema {
        let mut fields = HashMap::new();
        fields.insert("f".to_string(), field);
        SiteSchema { fields }
    }

    #[test]
    fn extracts_string_field() {
        let html = r#"<html><body><h1 class="title">Hello World</h1></body></html>"#;
        let schema = schema_with(FieldSchema {
            selector: Some("h1.title".to_string()),
            field_type: FieldType::String,
            required: true,
            clean_regex: None,
            anomaly: None,
            description: None,
        });
        let result = extract_page(html, &schema);
        assert_eq!(
            result.fields["f"],
            Ok(ExtractedValue::String("Hello World".to_string()))
        );
    }

    #[test]
    fn extracts_float_with_clean_regex() {
        let html = r#"<html><body><span class="price">€19.99</span></body></html>"#;
        let schema = schema_with(FieldSchema {
            selector: Some("span.price".to_string()),
            field_type: FieldType::Float,
            required: true,
            clean_regex: Some("[^0-9.]".to_string()),
            anomaly: None,
            description: None,
        });
        let result = extract_page(html, &schema);
        assert_eq!(result.fields["f"], Ok(ExtractedValue::Float(19.99)));
    }

    #[test]
    fn missing_selector_is_no_match() {
        let html = r#"<html><body><span class="price">19.99</span></body></html>"#;
        let schema = schema_with(FieldSchema {
            selector: Some("span.old-price".to_string()),
            field_type: FieldType::Float,
            required: true,
            clean_regex: None,
            anomaly: None,
            description: None,
        });
        let result = extract_page(html, &schema);
        assert_eq!(
            result.fields["f"],
            Err(ExtractError::NoMatch("span.old-price".to_string()))
        );
    }

    #[test]
    fn type_mismatch_when_not_numeric() {
        let html = r#"<html><body><span class="price">Out of stock</span></body></html>"#;
        let schema = schema_with(FieldSchema {
            selector: Some("span.price".to_string()),
            field_type: FieldType::Float,
            required: true,
            clean_regex: None,
            anomaly: None,
            description: None,
        });
        let result = extract_page(html, &schema);
        assert!(matches!(
            result.fields["f"],
            Err(ExtractError::TypeMismatch { .. })
        ));
    }

    #[test]
    fn field_without_selector_is_no_selector() {
        let html = r#"<html><body><span class="price">19.99</span></body></html>"#;
        let schema = schema_with(FieldSchema {
            selector: None,
            field_type: FieldType::Float,
            required: true,
            clean_regex: None,
            anomaly: None,
            description: Some("the product's price".to_string()),
        });
        let result = extract_page(html, &schema);
        assert_eq!(result.fields["f"], Err(ExtractError::NoSelector));
    }
}
