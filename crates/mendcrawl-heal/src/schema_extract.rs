use crate::prompt::clean_and_truncate_html;
use anyhow::{Context, Result};
use mendcrawl_core::FieldType;
use serde::Deserialize;

/// Builds a prompt asking the LLM to read a page's content directly and
/// return one field's value — no CSS selector involved. Used for
/// selector-less fields (`schema.fields.<name>.selector` omitted), where
/// there's nothing to repair because there was never a selector to begin
/// with.
pub fn build_schema_extraction_prompt(
    html: &str,
    field_name: &str,
    field_type: FieldType,
    description: Option<&str>,
) -> String {
    let html_excerpt = clean_and_truncate_html(html, 8000);
    let hint = description
        .map(|d| format!("Field meaning: {d}\n"))
        .unwrap_or_default();
    format!(
        r#"You are extracting structured data directly from a web page's content — there is no CSS selector involved, just read the page like a human would.

Field name: {field_name}
Expected value type: {field_type:?}
{hint}
Below is the current HTML of the page (possibly truncated):

```html
{html_excerpt}
```

Determine the value of the "{field_name}" field from this page.

Respond with ONLY a JSON object, no other text, in this exact shape:
{{"value": "the extracted value as a plain string", "found": true}}

If the field genuinely cannot be found on this page, respond with:
{{"value": "", "found": false}}
"#
    )
}

/// The LLM's answer to a selector-less schema-extraction request.
#[derive(Debug, Clone, Deserialize)]
pub struct SchemaExtraction {
    pub value: String,
    #[serde(default = "default_found")]
    pub found: bool,
}

fn default_found() -> bool {
    true
}

/// Parses the LLM's raw text response into a [`SchemaExtraction`]. Tolerant
/// of the model wrapping the JSON object in a markdown code fence.
pub fn parse_schema_extraction(raw: &str) -> Result<SchemaExtraction> {
    let json_slice = extract_json_object(raw);
    serde_json::from_str(json_slice)
        .context("failed to parse LLM response as a JSON extraction object")
}

fn extract_json_object(raw: &str) -> &str {
    let start = raw.find('{');
    let end = raw.rfind('}');
    match (start, end) {
        (Some(s), Some(e)) if e > s => &raw[s..=e],
        _ => raw.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json_object() {
        let raw = r#"{"value": "19.99", "found": true}"#;
        let parsed = parse_schema_extraction(raw).unwrap();
        assert_eq!(parsed.value, "19.99");
        assert!(parsed.found);
    }

    #[test]
    fn parses_json_wrapped_in_markdown_fence() {
        let raw = "Sure, here it is:\n```json\n{\"value\": \"In stock\", \"found\": true}\n```";
        let parsed = parse_schema_extraction(raw).unwrap();
        assert_eq!(parsed.value, "In stock");
    }

    #[test]
    fn defaults_found_to_true_when_omitted() {
        let raw = r#"{"value": "42"}"#;
        let parsed = parse_schema_extraction(raw).unwrap();
        assert!(parsed.found);
    }
}
