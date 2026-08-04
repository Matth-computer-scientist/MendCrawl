use crate::extract::{ExtractError, PageExtractionResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// A single detected selector failure: which field, on which site/URL, why,
/// and when. This is what gets handed to `mendcrawl-heal` for repair.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakageEvent {
    pub site: String,
    pub url: String,
    pub field: String,
    pub selector: String,
    pub reason: String,
    pub occurred_at: DateTime<Utc>,
}

/// Scans a page's extraction result and returns one [`BreakageEvent`] per
/// field that failed — either because its selector matched nothing or
/// because the matched text didn't fit the expected type.
pub fn detect_breakages(
    site: &str,
    url: &str,
    result: &PageExtractionResult,
    selectors: &std::collections::HashMap<String, String>,
) -> Vec<BreakageEvent> {
    result
        .fields
        .iter()
        .filter_map(|(field, outcome)| {
            let err = outcome.as_ref().err()?;
            let selector = selectors.get(field).cloned().unwrap_or_default();
            Some(BreakageEvent {
                site: site.to_string(),
                url: url.to_string(),
                field: field.clone(),
                selector,
                reason: describe(err),
                occurred_at: Utc::now(),
            })
        })
        .collect()
}

fn describe(err: &ExtractError) -> String {
    match err {
        ExtractError::NoMatch(s) => format!("no element matched selector '{s}'"),
        ExtractError::InvalidSelector(s) => format!("invalid CSS selector '{s}'"),
        ExtractError::TypeMismatch {
            selector,
            raw,
            expected,
        } => format!("selector '{selector}' returned '{raw}', expected {expected:?}"),
        ExtractError::Required => "required field was empty".to_string(),
    }
}

/// In-memory rolling history of breakage events per site, used to decide
/// whether a selector is chronically broken vs. a one-off page anomaly.
#[derive(Debug, Default)]
pub struct BreakageHistory {
    events: Vec<BreakageEvent>,
}

impl BreakageHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, events: impl IntoIterator<Item = BreakageEvent>) {
        self.events.extend(events);
    }

    pub fn failures_for(&self, site: &str, field: &str) -> usize {
        self.events
            .iter()
            .filter(|e| e.site == site && e.field == field)
            .count()
    }

    pub fn all(&self) -> &[BreakageEvent] {
        &self.events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::ExtractError;
    use std::collections::HashMap;

    #[test]
    fn detects_no_match_breakage() {
        let mut fields = HashMap::new();
        fields.insert(
            "price".to_string(),
            Err(ExtractError::NoMatch("span.price".to_string())),
        );
        let result = PageExtractionResult { fields };
        let mut selectors = HashMap::new();
        selectors.insert("price".to_string(), "span.price".to_string());

        let events = detect_breakages("site-a", "https://x/1", &result, &selectors);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].field, "price");
    }

    #[test]
    fn history_counts_failures_per_field() {
        let mut history = BreakageHistory::new();
        let event = BreakageEvent {
            site: "site-a".to_string(),
            url: "https://x/1".to_string(),
            field: "price".to_string(),
            selector: "span.price".to_string(),
            reason: "no match".to_string(),
            occurred_at: Utc::now(),
        };
        history.record(vec![event.clone(), event]);
        assert_eq!(history.failures_for("site-a", "price"), 2);
    }
}
