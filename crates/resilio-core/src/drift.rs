use scraper::Html;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// A lightweight structural signature of a page: independent of text content
/// (prices, titles change constantly) but sensitive to the DOM skeleton
/// (tags, classes, nesting) that selectors actually depend on.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageFingerprint {
    /// Hash of the ordered sequence of "tag.class1.class2" tokens in the document.
    pub skeleton_hash: u64,
    pub element_count: usize,
    pub max_depth: usize,
}

/// Walks the parsed DOM and builds a [`PageFingerprint`] from its tag/class
/// skeleton, ignoring text content so that normal data changes (a new price,
/// a new title) don't look like drift.
pub fn compute_fingerprint(html: &str) -> PageFingerprint {
    let document = Html::parse_document(html);
    let mut hasher = DefaultHasher::new();
    let mut element_count = 0usize;
    let mut max_depth = 0usize;

    for node in document.tree.nodes() {
        if let scraper::node::Node::Element(el) = node.value() {
            element_count += 1;
            let depth = node.ancestors().count();
            max_depth = max_depth.max(depth);

            el.name().hash(&mut hasher);
            let mut classes: Vec<&str> = el.classes().collect();
            classes.sort_unstable();
            for class in classes {
                class.hash(&mut hasher);
            }
            depth.hash(&mut hasher);
        }
    }

    PageFingerprint {
        skeleton_hash: hasher.finish(),
        element_count,
        max_depth,
    }
}

/// Normalized dissimilarity between two fingerprints in `[0.0, 1.0]`: `0.0`
/// means identical skeleton, higher means more structural change. A changed
/// `skeleton_hash` always contributes a baseline of `0.5`; the rest comes
/// from the relative change in element count and nesting depth.
pub fn drift_score(previous: &PageFingerprint, current: &PageFingerprint) -> f32 {
    let hash_component = if previous.skeleton_hash == current.skeleton_hash {
        0.0
    } else {
        0.5
    };

    let count_diff = (previous.element_count as f32 - current.element_count as f32).abs();
    let count_baseline = previous.element_count.max(1) as f32;
    let count_component = (count_diff / count_baseline).min(1.0) * 0.3;

    let depth_diff = (previous.max_depth as f32 - current.max_depth as f32).abs();
    let depth_baseline = previous.max_depth.max(1) as f32;
    let depth_component = (depth_diff / depth_baseline).min(1.0) * 0.2;

    (hash_component + count_component + depth_component).min(1.0)
}

/// A detected structural change for a site/URL, worth surfacing even when
/// extraction still technically succeeds — an early warning that selectors
/// may be about to break.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriftEvent {
    pub site: String,
    pub url: String,
    pub score: f32,
}

/// Threshold above which a fingerprint change is reported as drift rather
/// than normal page-to-page noise (dynamic ad slots, A/B tests, etc.).
pub const DRIFT_WARNING_THRESHOLD: f32 = 0.4;

/// Compares a page's current fingerprint against its last known one and
/// returns a [`DriftEvent`] if the change crosses [`DRIFT_WARNING_THRESHOLD`].
pub fn detect_drift(
    site: &str,
    url: &str,
    previous: &PageFingerprint,
    current: &PageFingerprint,
) -> Option<DriftEvent> {
    let score = drift_score(previous, current);
    if score >= DRIFT_WARNING_THRESHOLD {
        Some(DriftEvent {
            site: site.to_string(),
            url: url.to_string(),
            score,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_pages_have_zero_drift() {
        let html = r#"<html><body><div class="a"><span class="b">x</span></div></body></html>"#;
        let a = compute_fingerprint(html);
        let b = compute_fingerprint(html);
        assert_eq!(drift_score(&a, &b), 0.0);
    }

    #[test]
    fn text_only_changes_do_not_trigger_drift() {
        let html_v1 = r#"<html><body><div class="product"><span class="price">19.99</span></div></body></html>"#;
        let html_v2 = r#"<html><body><div class="product"><span class="price">24.50</span></div></body></html>"#;
        let a = compute_fingerprint(html_v1);
        let b = compute_fingerprint(html_v2);
        assert!(detect_drift("site-a", "https://x/1", &a, &b).is_none());
    }

    #[test]
    fn structural_redesign_triggers_drift() {
        let html_v1 = r#"<html><body><div class="product"><span class="price">19.99</span></div></body></html>"#;
        let html_v2 = r#"<html><body><section class="card"><div class="wrapper"><p class="amount">19.99</p><p class="tag">new</p></div></section></body></html>"#;
        let a = compute_fingerprint(html_v1);
        let b = compute_fingerprint(html_v2);
        let event = detect_drift("site-a", "https://x/1", &a, &b);
        assert!(event.is_some());
        assert!(event.unwrap().score >= DRIFT_WARNING_THRESHOLD);
    }
}
