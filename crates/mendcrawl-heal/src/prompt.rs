use mendcrawl_core::FieldType;

/// Truncates HTML to a rough character budget so prompts stay within
/// reasonable token limits, cutting on a line boundary when possible.
pub fn clean_and_truncate_html(html: &str, max_chars: usize) -> String {
    if html.len() <= max_chars {
        return html.to_string();
    }
    let truncated = &html[..max_chars];
    match truncated.rfind('\n') {
        Some(idx) => truncated[..idx].to_string(),
        None => truncated.to_string(),
    }
}

/// Builds the repair prompt sent to the LLM: the current HTML, the selector
/// that used to work, and the type the extracted value must satisfy. Asks
/// for a strict JSON array response so it can be parsed deterministically.
pub fn build_repair_prompt(
    html: &str,
    field_name: &str,
    old_selector: &str,
    expected_type: FieldType,
    max_candidates: u32,
) -> String {
    let html_excerpt = clean_and_truncate_html(html, 8000);
    format!(
        r#"You are helping repair a broken CSS selector used to scrape a web page.

Field name: {field_name}
Expected value type: {expected_type:?}
Previously working selector (now broken): {old_selector}

Below is the current HTML of the page (possibly truncated):

```html
{html_excerpt}
```

Propose up to {max_candidates} candidate CSS selectors that would correctly extract the "{field_name}" field from this HTML, matching a value of type {expected_type:?}.

Respond with ONLY a JSON array, no other text, in this exact shape:
[
  {{"selector": "css selector string", "confidence": 0.0-1.0, "reasoning": "short explanation"}}
]
"#
    )
}

/// Builds the config-bootstrap prompt: given a real page and a field the
/// user wants to extract (but no prior selector to repair), asks the LLM to
/// propose CSS selectors from scratch. Used by `mendcrawl init` to scaffold a
/// site config without the user having to inspect HTML by hand.
pub fn build_bootstrap_prompt(
    html: &str,
    field_name: &str,
    expected_type: FieldType,
    max_candidates: u32,
) -> String {
    let html_excerpt = clean_and_truncate_html(html, 8000);
    format!(
        r#"You are helping write a CSS-selector-based web scraper configuration.

Field name to extract: {field_name}
Expected value type: {expected_type:?}

Below is the HTML of a real page this scraper will run against (possibly truncated):

```html
{html_excerpt}
```

Propose up to {max_candidates} candidate CSS selectors that would correctly extract the "{field_name}" field from this HTML, producing a value of type {expected_type:?}. Prefer specific, stable selectors (e.g. a distinctive class name) over generic tag selectors.

Respond with ONLY a JSON array, no other text, in this exact shape:
[
  {{"selector": "css selector string", "confidence": 0.0-1.0, "reasoning": "short explanation"}}
]
"#
    )
}
