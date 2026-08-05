use crate::schema::{AnomalyRule, ExtractedValue};
use serde::{Deserialize, Serialize};

/// A flagged value change on a successfully extracted field — the
/// complement to selector-breakage detection: the selector still works,
/// but the *value* looks suspicious (a huge swing, or a watched value like
/// "Out of stock").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnomalyEvent {
    pub field: String,
    pub previous: String,
    pub current: String,
    pub reason: String,
}

/// Evaluates `rule` against the previous and current value of a field.
/// `previous` is the raw string last recorded for this (site, url, field);
/// `None` means there's no history yet (first crawl), which never counts as
/// an anomaly.
pub fn check_anomaly(
    field_name: &str,
    rule: &AnomalyRule,
    previous: Option<&str>,
    current: &ExtractedValue,
) -> Option<AnomalyEvent> {
    let current_str = current.as_raw_string();

    if let Some(watched) = &rule.alert_on_values {
        if watched.iter().any(|v| v == &current_str) {
            return Some(AnomalyEvent {
                field: field_name.to_string(),
                previous: previous.unwrap_or("").to_string(),
                current: current_str.clone(),
                reason: format!("value '{current_str}' is in the watched values list"),
            });
        }
    }

    if let (Some(max_pct), Some(prev_str)) = (rule.max_pct_change, previous) {
        if let (Ok(prev_num), Some(curr_num)) = (prev_str.parse::<f64>(), numeric_value(current)) {
            if prev_num != 0.0 {
                let pct_change = ((curr_num - prev_num) / prev_num).abs();
                if pct_change > max_pct {
                    return Some(AnomalyEvent {
                        field: field_name.to_string(),
                        previous: prev_str.to_string(),
                        current: current_str,
                        reason: format!(
                            "value changed by {:.0}% (from {prev_num} to {curr_num}), exceeding the {:.0}% threshold",
                            pct_change * 100.0,
                            max_pct * 100.0
                        ),
                    });
                }
            }
        }
    }

    None
}

fn numeric_value(value: &ExtractedValue) -> Option<f64> {
    match value {
        ExtractedValue::Float(f) => Some(*f),
        ExtractedValue::Int(i) => Some(*i as f64),
        ExtractedValue::String(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_anomaly_without_history() {
        let rule = AnomalyRule {
            max_pct_change: Some(0.3),
            alert_on_values: None,
        };
        let event = check_anomaly("price", &rule, None, &ExtractedValue::Float(99.99));
        assert!(event.is_none());
    }

    #[test]
    fn flags_large_percentage_change() {
        let rule = AnomalyRule {
            max_pct_change: Some(0.3),
            alert_on_values: None,
        };
        let event = check_anomaly("price", &rule, Some("100.0"), &ExtractedValue::Float(10.0));
        assert!(event.is_some());
    }

    #[test]
    fn does_not_flag_small_percentage_change() {
        let rule = AnomalyRule {
            max_pct_change: Some(0.3),
            alert_on_values: None,
        };
        let event = check_anomaly("price", &rule, Some("100.0"), &ExtractedValue::Float(105.0));
        assert!(event.is_none());
    }

    #[test]
    fn flags_watched_string_value() {
        let rule = AnomalyRule {
            max_pct_change: None,
            alert_on_values: Some(vec!["Out of stock".to_string()]),
        };
        let event = check_anomaly(
            "availability",
            &rule,
            Some("In stock"),
            &ExtractedValue::String("Out of stock".to_string()),
        );
        assert!(event.is_some());
        assert!(event.unwrap().reason.contains("watched values"));
    }
}
