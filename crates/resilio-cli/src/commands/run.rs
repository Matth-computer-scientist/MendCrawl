use anyhow::Result;
use resilio_core::{compute_fingerprint, detect_drift, extract_page, looks_like_js_shell, suggest_selectors, try_selector};
use resilio_core::{ExtractedValue, Fetcher, SiteConfig, Store};
use resilio_heal::{build_repair_prompt, parse_candidates, validate_candidates, LlmClient};
use serde_json::json;
use tracing::{info, warn};

/// Minimum local-heuristic similarity worth attempting to validate. Below
/// this, a candidate is almost certainly unrelated to the broken field.
const HEURISTIC_MIN_SIMILARITY: f32 = 0.45;

/// Aggregate outcome of one full crawl run, printed at the end per the
/// project's observability requirements.
#[derive(Debug, Default)]
struct RunSummary {
    pages_crawled: usize,
    heuristic_repairs: usize,
    llm_repairs: usize,
    definitive_failures: usize,
    drift_warnings: usize,
}

pub async fn run(config_path: &str) -> Result<()> {
    let config = SiteConfig::load_from_file(config_path)?;
    info!(site = %config.name, targets = config.targets.len(), "starting run");

    let fetcher = Fetcher::new(config.crawl.clone())?;
    let store = Store::open(&config.healing.persist_to).await?;
    let llm_client = if config.healing.enabled {
        LlmClient::from_env().ok()
    } else {
        None
    };
    if config.healing.enabled && llm_client.is_none() {
        warn!("healing.enabled is true but ANTHROPIC_API_KEY is not set — LLM repairs will be skipped (local heuristics still run)");
    }

    let mut summary = RunSummary::default();
    let mut all_rows: Vec<serde_json::Value> = Vec::new();

    for target in &config.targets {
        if !fetcher.is_allowed(&config.base_url, &target.url).await {
            warn!(url = %target.url, "disallowed by robots.txt, skipping");
            continue;
        }

        let mut html = fetcher.fetch(&target.url).await?;
        fetcher.throttle().await;

        check_drift(&store, &config.name, &target.url, &html, &mut summary).await?;

        let mut result = extract_page(&html, &config.schema);

        let any_required_missing = config
            .schema
            .fields
            .iter()
            .any(|(name, f)| f.required && matches!(result.fields.get(name), Some(Err(_))));

        if any_required_missing && looks_like_js_shell(&html) {
            warn!(url = %target.url, "page looks like an unrendered JS shell, trying headless fallback");
            match render_js_fallback(&target.url).await {
                Some(rendered) => {
                    html = rendered;
                    result = extract_page(&html, &config.schema);
                }
                None => {
                    warn!(url = %target.url, "headless fallback unavailable or failed; continuing with static HTML");
                }
            }
        }

        summary.pages_crawled += 1;

        for (field_name, field_schema) in &config.schema.fields {
            let is_broken = matches!(result.fields.get(field_name), Some(Err(_)));
            if !is_broken || !config.healing.enabled {
                continue;
            }

            let old_selector = &field_schema.selector;

            let already_healed = store
                .get_healed_selector(&config.name, field_name, old_selector)
                .await?;

            let healed_selector = if let Some(cached) = already_healed {
                info!(field = field_name, selector = %cached.new_selector, source = %cached.source, "reusing previously healed selector");
                Some(cached.new_selector)
            } else if let Some(new_selector) = try_heuristic_repair(
                &store,
                &config.name,
                field_name,
                old_selector,
                field_schema.field_type,
                field_schema.clean_regex.as_deref(),
                &html,
                &mut summary,
            )
            .await?
            {
                Some(new_selector)
            } else if let Some(client) = &llm_client {
                try_llm_repair(
                    client,
                    &store,
                    &config,
                    field_name,
                    old_selector,
                    field_schema.field_type,
                    field_schema.clean_regex.as_deref(),
                    &html,
                    &mut summary,
                )
                .await
            } else {
                None
            };

            match healed_selector {
                Some(new_selector) => {
                    let mut patched_schema = config.schema.clone();
                    if let Some(f) = patched_schema.fields.get_mut(field_name) {
                        f.selector = new_selector;
                    }
                    let retried = extract_page(&html, &patched_schema);
                    if let Some(value) = retried.fields.get(field_name) {
                        result.fields.insert(field_name.clone(), value.clone());
                    }
                }
                None => {
                    summary.definitive_failures += 1;
                }
            }
        }

        let mut row = serde_json::Map::new();
        row.insert("url".to_string(), json!(target.url));
        for (field, outcome) in &result.fields {
            row.insert(field.clone(), value_to_json(outcome));
        }
        all_rows.push(serde_json::Value::Object(row));
    }

    export_results(&all_rows, &config.output.path, config.output.format)?;
    print_summary(&summary);

    Ok(())
}

/// Renders `url` via headless Chrome when the `js-render` feature is
/// compiled in; returns `None` (a no-op) otherwise, or if rendering fails.
#[cfg(feature = "js-render")]
async fn render_js_fallback(url: &str) -> Option<String> {
    resilio_core::render_with_headless_browser(url, std::time::Duration::from_millis(500))
        .await
        .map_err(|err| warn!(%err, "headless render failed"))
        .ok()
}

#[cfg(not(feature = "js-render"))]
async fn render_js_fallback(_url: &str) -> Option<String> {
    None
}

/// Compares this fetch's structural fingerprint against the last recorded
/// one for this URL and logs a warning if the page has drifted structurally
/// — a heads-up that selectors may be about to break, even if extraction
/// still technically succeeded this run.
async fn check_drift(
    store: &Store,
    site: &str,
    url: &str,
    html: &str,
    summary: &mut RunSummary,
) -> Result<()> {
    let current = compute_fingerprint(html);
    if let Some(previous) = store.get_fingerprint(site, url).await? {
        if let Some(event) = detect_drift(site, url, &previous, &current) {
            warn!(url, score = event.score, "structural drift detected — selectors may need attention soon");
            summary.drift_warnings += 1;
        }
    }
    store.save_fingerprint(site, url, current).await?;
    Ok(())
}

/// Tries to repair a broken field using local, LLM-free heuristics (class/tag
/// similarity to the old selector). Only calls out to the LLM as a fallback
/// when nothing here validates — this is the cheap, fast path.
#[allow(clippy::too_many_arguments)]
async fn try_heuristic_repair(
    store: &Store,
    site: &str,
    field_name: &str,
    old_selector: &str,
    field_type: resilio_core::FieldType,
    clean_regex: Option<&str>,
    html: &str,
    summary: &mut RunSummary,
) -> Result<Option<String>> {
    let candidates = suggest_selectors(html, old_selector, HEURISTIC_MIN_SIMILARITY);
    let mut winner: Option<String> = None;

    for candidate in candidates {
        let passed = try_selector(html, &candidate.selector, field_type, clean_regex).is_ok();
        let accepted = passed && winner.is_none();

        store
            .record_attempt(
                site,
                field_name,
                old_selector,
                &candidate.selector,
                "heuristic",
                candidate.similarity as f64,
                accepted,
                &candidate.reasoning,
            )
            .await?;

        if accepted {
            info!(
                field = field_name,
                selector = %candidate.selector,
                similarity = candidate.similarity,
                "healed selector via local heuristic (no LLM call needed)"
            );
            store
                .save_healed_selector(
                    site,
                    field_name,
                    old_selector,
                    &candidate.selector,
                    candidate.similarity as f64,
                    "heuristic",
                )
                .await?;
            summary.heuristic_repairs += 1;
            winner = Some(candidate.selector);
        }
    }
    Ok(winner)
}

/// Runs the LLM repair pipeline by hand (rather than the opaque `heal_field`
/// helper) so every candidate the LLM proposed — accepted or rejected — can
/// be written to the audit trail, not just the winner.
#[allow(clippy::too_many_arguments)]
async fn try_llm_repair(
    client: &LlmClient,
    store: &Store,
    config: &SiteConfig,
    field_name: &str,
    old_selector: &str,
    field_type: resilio_core::FieldType,
    clean_regex: Option<&str>,
    html: &str,
    summary: &mut RunSummary,
) -> Option<String> {
    let prompt = build_repair_prompt(html, field_name, old_selector, field_type, config.healing.max_candidates);
    let raw_response = match client.complete(&prompt).await {
        Ok(r) => r,
        Err(err) => {
            warn!(field = field_name, %err, "LLM repair call failed");
            return None;
        }
    };
    let proposed = match parse_candidates(&raw_response) {
        Ok(c) => c,
        Err(err) => {
            warn!(field = field_name, %err, "failed to parse LLM candidate response");
            return None;
        }
    };

    let validated = validate_candidates(html, &proposed, field_type, config.healing.min_confidence, clean_regex);
    let winner = validated.first().cloned();

    for candidate in &proposed {
        let accepted = winner.as_ref().is_some_and(|w| w.selector == candidate.selector);
        if let Err(err) = store
            .record_attempt(
                &config.name,
                field_name,
                old_selector,
                &candidate.selector,
                "llm",
                candidate.confidence as f64,
                accepted,
                &candidate.reasoning,
            )
            .await
        {
            warn!(field = field_name, %err, "failed to record repair attempt");
        }
    }

    match winner {
        Some(validated) => {
            info!(field = field_name, selector = %validated.selector, confidence = validated.confidence, "healed selector via LLM");
            if let Err(err) = store
                .save_healed_selector(
                    &config.name,
                    field_name,
                    old_selector,
                    &validated.selector,
                    validated.confidence as f64,
                    "llm",
                )
                .await
            {
                warn!(field = field_name, %err, "failed to persist LLM-healed selector");
            }
            summary.llm_repairs += 1;
            Some(validated.selector)
        }
        None => None,
    }
}

fn value_to_json(outcome: &Result<ExtractedValue, resilio_core::ExtractError>) -> serde_json::Value {
    match outcome {
        Ok(ExtractedValue::String(s)) => json!(s),
        Ok(ExtractedValue::Float(f)) => json!(f),
        Ok(ExtractedValue::Int(i)) => json!(i),
        Err(e) => json!({ "error": e.to_string() }),
    }
}

fn export_results(
    rows: &[serde_json::Value],
    path: &str,
    format: resilio_core::config::OutputFormat,
) -> Result<()> {
    if let Some(parent) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    match format {
        resilio_core::config::OutputFormat::Json => {
            std::fs::write(path, serde_json::to_string_pretty(rows)?)?;
        }
        resilio_core::config::OutputFormat::Csv => {
            let csv = csv_writer(rows)?;
            std::fs::write(path, csv)?;
        }
    }
    Ok(())
}

fn csv_writer(rows: &[serde_json::Value]) -> Result<String> {
    let mut headers: Vec<String> = Vec::new();
    for row in rows {
        if let Some(obj) = row.as_object() {
            for key in obj.keys() {
                if !headers.contains(key) {
                    headers.push(key.clone());
                }
            }
        }
    }
    let mut out = headers.join(",") + "\n";
    for row in rows {
        let obj = row.as_object().cloned().unwrap_or_default();
        let line: Vec<String> = headers
            .iter()
            .map(|h| obj.get(h).map(|v| v.to_string()).unwrap_or_default())
            .collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    Ok(out)
}

fn print_summary(summary: &RunSummary) {
    println!("--- MendCrawl run summary ---");
    println!("pages crawled:        {}", summary.pages_crawled);
    println!("selectors repaired:   {} (heuristic: {}, llm: {})", summary.heuristic_repairs + summary.llm_repairs, summary.heuristic_repairs, summary.llm_repairs);
    println!("drift warnings:       {}", summary.drift_warnings);
    println!("definitive failures:  {}", summary.definitive_failures);
}
