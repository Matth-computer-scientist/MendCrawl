//! End-to-end healing pipeline test, without hitting the real Claude API:
//! it exercises detect -> (simulated LLM candidates) -> validate -> persist,
//! using the same fixtures the CLI demo uses.

use mendcrawl_core::{
    extract_page, suggest_selectors, try_selector, FieldSchema, FieldType, SiteSchema, Store,
};
use mendcrawl_heal::{best_candidate, SelectorCandidate};
use std::collections::HashMap;

fn fixture(name: &str) -> String {
    let path = format!("{}/../../tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).expect("fixture should exist")
}

fn price_schema() -> SiteSchema {
    let mut fields = HashMap::new();
    fields.insert(
        "price".to_string(),
        FieldSchema {
            selector: Some("span.price".to_string()),
            field_type: FieldType::Float,
            required: true,
            clean_regex: Some("[^0-9.]".to_string()),
            anomaly: None,
            description: None,
        },
    );
    SiteSchema { fields }
}

#[test]
fn detects_breakage_after_site_redesign() {
    let ok_html = fixture("page_ok.html");
    let schema = price_schema();
    let ok_result = extract_page(&ok_html, &schema);
    assert!(
        ok_result.fields["price"].is_ok(),
        "selector should work on the original page"
    );

    let broken_html = fixture("page_broken.html");
    let broken_result = extract_page(&broken_html, &schema);
    assert!(
        broken_result.fields["price"].is_err(),
        "selector should break after the redesign"
    );
}

#[tokio::test]
async fn heals_and_persists_repaired_selector() {
    let broken_html = fixture("page_broken.html");

    // Simulates what the LLM would return for this HTML/old-selector pair,
    // without making a real network call in tests.
    let simulated_candidates = vec![
        SelectorCandidate {
            selector: "span.product-price".to_string(),
            confidence: 0.92,
            reasoning: "class renamed from 'price' to 'product-price' in the redesign".to_string(),
        },
        SelectorCandidate {
            selector: "span.nonexistent".to_string(),
            confidence: 0.3,
            reasoning: "low-confidence fallback guess".to_string(),
        },
    ];

    let validated = best_candidate(
        &broken_html,
        &simulated_candidates,
        FieldType::Float,
        0.6,
        Some("[^0-9.]"),
    )
    .expect("a valid candidate should be found and pass validation");

    assert_eq!(validated.selector, "span.product-price");
    assert_eq!(validated.extracted_preview, "54.99");

    let db_path = std::env::temp_dir().join(format!(
        "mendcrawl-heal-test-{}.sqlite",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let db_path_str = db_path.to_string_lossy().to_string();

    let store = Store::open(&db_path_str).await.unwrap();
    store
        .save_healed_selector(
            "widget-shop",
            "price",
            "span.price",
            &validated.selector,
            validated.confidence as f64,
            "llm",
        )
        .await
        .unwrap();

    let reused = store
        .get_healed_selector("widget-shop", "price", "span.price")
        .await
        .unwrap()
        .expect("healed selector should be persisted for reuse, avoiding a second LLM call");
    assert_eq!(reused.new_selector, "span.product-price");
    assert_eq!(reused.source, "llm");

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn heuristic_repair_resolves_class_rename_without_any_llm_call() {
    let broken_html = fixture("page_broken.html");

    // No LLM involved at all: local heuristics should already find the
    // renamed class ("price" -> "product-price") by string similarity.
    let candidates = suggest_selectors(&broken_html, "span.price", 0.45);
    assert!(
        !candidates.is_empty(),
        "heuristics should propose at least one candidate"
    );

    let best = candidates
        .into_iter()
        .find(|c| {
            try_selector(&broken_html, &c.selector, FieldType::Float, Some("[^0-9.]")).is_ok()
        })
        .expect("at least one heuristic candidate should validate against the real HTML");

    assert_eq!(best.selector, "span.product-price");
}
