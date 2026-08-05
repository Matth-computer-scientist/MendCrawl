use scraper::{ElementRef, Html};
use serde::{Deserialize, Serialize};

/// A selector suggested by local heuristics — no LLM involved. Still has to
/// pass the same execution-based validation as an LLM candidate before it's
/// trusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeuristicCandidate {
    pub selector: String,
    /// Similarity score in `[0.0, 1.0]` between the broken selector's last
    /// class/tag token and this candidate's, used as a stand-in for the
    /// LLM's confidence score.
    pub similarity: f32,
    pub reasoning: String,
}

/// Extracts a rough "hint" from a broken CSS selector: its last class token
/// if any, otherwise its tag name. E.g. `"span.old-price"` -> `"old-price"`,
/// `"div#stock"` -> `"stock"`.
fn selector_hint(selector: &str) -> String {
    if let Some(idx) = selector.rfind('.') {
        return selector[idx + 1..].to_string();
    }
    if let Some(idx) = selector.rfind('#') {
        return selector[idx + 1..].to_string();
    }
    selector.to_string()
}

/// Similarity in `[0.0, 1.0]`. Exact (case-insensitive) matches score `1.0`.
/// A substring relationship (e.g. `"price"` inside `"product-price"`, the
/// common shape of a BEM-style class rename) scores highly based on how much
/// of the longer string the shorter one covers. Otherwise falls back to
/// normalized Levenshtein distance.
fn similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a.eq_ignore_ascii_case(b) {
        return 1.0;
    }

    let (lower_a, lower_b) = (a.to_lowercase(), b.to_lowercase());
    let (shorter, longer) = if lower_a.len() <= lower_b.len() {
        (&lower_a, &lower_b)
    } else {
        (&lower_b, &lower_a)
    };
    if longer.contains(shorter.as_str()) {
        return 0.8 + 0.2 * (shorter.len() as f32 / longer.len() as f32);
    }

    let distance = levenshtein(a, b);
    let max_len = a.len().max(b.len()).max(1);
    1.0 - (distance as f32 / max_len as f32)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0usize; m + 1];

    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

fn css_path_for(el: ElementRef) -> String {
    let tag = el.value().name();
    let mut classes: Vec<&str> = el.value().classes().collect();
    classes.sort_unstable();
    if classes.is_empty() {
        tag.to_string()
    } else {
        format!("{tag}.{}", classes.join("."))
    }
}

/// Scans the whole document for elements whose tag/class combination is
/// textually similar to the broken selector's hint (e.g. a class rename from
/// `price` to `product-price`), without calling any LLM. Returns candidates
/// ranked by similarity, above `min_similarity`.
pub fn suggest_selectors(
    html: &str,
    broken_selector: &str,
    min_similarity: f32,
) -> Vec<HeuristicCandidate> {
    let document = Html::parse_document(html);
    let hint = selector_hint(broken_selector);

    let mut seen = std::collections::HashSet::new();
    let mut candidates: Vec<HeuristicCandidate> = document
        .tree
        .nodes()
        .filter_map(ElementRef::wrap)
        .filter_map(|el| {
            let candidate_hint: String = el
                .value()
                .classes()
                .max_by(|a, b| similarity(&hint, a).partial_cmp(&similarity(&hint, b)).unwrap())
                .map(|c| c.to_string())
                .unwrap_or_else(|| el.value().name().to_string());

            let score = similarity(&hint, &candidate_hint);
            if score < min_similarity {
                return None;
            }

            let path = css_path_for(el);
            if !seen.insert(path.clone()) {
                return None;
            }

            Some(HeuristicCandidate {
                selector: path,
                similarity: score,
                reasoning: format!(
                    "class/tag token '{candidate_hint}' is {:.0}% similar to broken selector's '{hint}'",
                    score * 100.0
                ),
            })
        })
        .collect();

    candidates.sort_by(|a, b| b.similarity.partial_cmp(&a.similarity).unwrap());
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_renamed_class_by_similarity() {
        let html = r#"<html><body><span class="product-price">54.99</span></body></html>"#;
        let candidates = suggest_selectors(html, "span.price", 0.4);
        assert!(!candidates.is_empty());
        assert_eq!(candidates[0].selector, "span.product-price");
    }

    #[test]
    fn ignores_unrelated_elements() {
        let html = r#"<html><body><footer class="site-footer">copyright</footer></body></html>"#;
        let candidates = suggest_selectors(html, "span.price", 0.6);
        assert!(candidates.is_empty());
    }
}
