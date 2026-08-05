use anyhow::Result;
use mendcrawl_core::{
    check_anomaly, compute_fingerprint, detect_drift, discover_item_links, discover_next_page,
    extract_page, html_to_markdown, looks_like_js_shell, suggest_selectors, try_selector,
};
use mendcrawl_core::{coerce, ExtractedValue, Fetcher, FieldSchema, SiteConfig, Store};
use mendcrawl_heal::{
    build_repair_prompt, build_schema_extraction_prompt, parse_candidates, parse_schema_extraction,
    validate_candidates, LlmClient,
};
use serde_json::json;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::task::JoinSet;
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
    anomalies: usize,
    llm_calls: usize,
    llm_cost_usd: f64,
}

impl RunSummary {
    fn merge(&mut self, other: RunSummary) {
        self.pages_crawled += other.pages_crawled;
        self.heuristic_repairs += other.heuristic_repairs;
        self.llm_repairs += other.llm_repairs;
        self.definitive_failures += other.definitive_failures;
        self.drift_warnings += other.drift_warnings;
        self.anomalies += other.anomalies;
        self.llm_calls += other.llm_calls;
        self.llm_cost_usd += other.llm_cost_usd;
    }
}

/// Shared, run-wide cap on LLM usage, checked atomically before every call so
/// concurrent tasks can't collectively blow past `healing.max_llm_calls_per_run`
/// / `healing.budget_usd_per_run` — a single per-task counter wouldn't see
/// calls made by sibling tasks running in parallel.
#[derive(Default)]
struct LlmBudget {
    calls_used: AtomicU32,
    cost_micros_used: AtomicU64,
}

impl LlmBudget {
    /// Returns `true` (and reserves a slot) if this call is still within
    /// both caps; `false` if either cap is already exhausted.
    fn try_reserve_call(&self, max_calls: Option<u32>, budget_usd: Option<f64>) -> bool {
        if let Some(max) = max_calls {
            if self.calls_used.load(Ordering::SeqCst) >= max {
                return false;
            }
        }
        if let Some(budget) = budget_usd {
            let used_usd = self.cost_micros_used.load(Ordering::SeqCst) as f64 / 1_000_000.0;
            if used_usd >= budget {
                return false;
            }
        }
        self.calls_used.fetch_add(1, Ordering::SeqCst);
        true
    }

    fn record_cost(&self, cost_usd: f64) {
        self.cost_micros_used
            .fetch_add((cost_usd * 1_000_000.0).max(0.0) as u64, Ordering::SeqCst);
    }
}

/// Result of processing one target URL end to end: its exported row (`None`
/// if skipped, e.g. by robots.txt) plus the summary deltas it contributed.
struct TargetOutcome {
    row: Option<serde_json::Value>,
    summary: RunSummary,
}

/// Per-host semaphore registry, so `crawl.per_domain_concurrency` can bound
/// how many requests are in flight to any single domain independently of
/// the global `crawl.concurrency` cap — without this, one slow or
/// large domain could occupy the entire worker pool and starve every other
/// target in the same run.
struct HostSemaphores {
    limit: usize,
    map: std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>>,
}

impl HostSemaphores {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            map: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    fn for_host(&self, host: &str) -> Arc<tokio::sync::Semaphore> {
        let mut map = self.map.lock().expect("host semaphore map poisoned");
        map.entry(host.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(self.limit)))
            .clone()
    }
}

fn host_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| url.to_string())
}

pub async fn run(config_path: &str) -> Result<()> {
    let config = SiteConfig::load_from_file(config_path)?;

    let fetcher = Fetcher::new(config.crawl.clone())?;
    if let Some(login) = &config.crawl.login {
        fetcher.login(login).await?;
    }
    let store = Store::open(&config.healing.persist_to).await?;
    let llm_client = if config.healing.enabled {
        LlmClient::from_env().ok()
    } else {
        None
    };
    if config.healing.enabled && llm_client.is_none() {
        warn!("healing.enabled is true but ANTHROPIC_API_KEY is not set — LLM repairs will be skipped (local heuristics still run)");
    }

    let target_urls = resolve_target_urls(&config, &fetcher).await?;
    let concurrency = config.crawl.concurrency.max(1);
    info!(site = %config.name, targets = target_urls.len(), concurrency, "starting run");

    // Bounded worker pool: each target runs as its own task, but at most
    // `concurrency` fetches are in flight at once. Store/Fetcher/LlmClient
    // are cheap to clone (each wraps a shared connection pool), so every
    // task gets its own handle rather than fighting over a borrow.
    let semaphore = Arc::new(tokio::sync::Semaphore::new(concurrency));
    let host_semaphores = Arc::new(HostSemaphores::new(config.crawl.per_domain_concurrency));
    let llm_budget = Arc::new(LlmBudget::default());
    let mut join_set: JoinSet<Result<TargetOutcome>> = JoinSet::new();

    for url in target_urls {
        let semaphore = semaphore.clone();
        let host_semaphore = host_semaphores.for_host(&host_of(&url));
        let config = config.clone();
        let fetcher = fetcher.clone();
        let store = store.clone();
        let llm_client = llm_client.clone();
        let llm_budget = llm_budget.clone();

        join_set.spawn(async move {
            let _permit = semaphore
                .acquire_owned()
                .await
                .expect("semaphore is never closed");
            let _host_permit = host_semaphore
                .acquire_owned()
                .await
                .expect("host semaphore is never closed");
            process_target(&config, &fetcher, &store, &llm_client, &llm_budget, url).await
        });
    }

    let mut summary = RunSummary::default();
    let mut all_rows: Vec<serde_json::Value> = Vec::new();

    while let Some(joined) = join_set.join_next().await {
        let outcome = joined??;
        summary.merge(outcome.summary);
        if let Some(row) = outcome.row {
            all_rows.push(row);
        }
    }

    // Concurrent tasks can finish in any order; sort by URL so output is
    // stable regardless of `crawl.concurrency`.
    all_rows.sort_by(|a, b| {
        let ua = a.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let ub = b.get("url").and_then(|v| v.as_str()).unwrap_or("");
        ua.cmp(ub)
    });

    export_results(&all_rows, &config.name, &config.output).await?;
    print_summary(&summary);
    crate::metrics::record(
        summary.pages_crawled,
        summary.heuristic_repairs,
        summary.llm_repairs,
        summary.definitive_failures,
        summary.drift_warnings,
        summary.anomalies,
        summary.llm_calls,
        summary.llm_cost_usd,
    );

    Ok(())
}

/// Fetches, extracts, heals, checks drift/anomalies, and builds the output
/// row for exactly one target URL. Pulled out of `run` so it can be spawned
/// as an independent task in the bounded worker pool.
async fn process_target(
    config: &SiteConfig,
    fetcher: &Fetcher,
    store: &Store,
    llm_client: &Option<LlmClient>,
    llm_budget: &LlmBudget,
    url: String,
) -> Result<TargetOutcome> {
    let mut summary = RunSummary::default();

    if !fetcher.is_allowed(&config.base_url, &url).await {
        warn!(%url, "disallowed by robots.txt, skipping");
        return Ok(TargetOutcome { row: None, summary });
    }

    let mut html = fetcher.fetch(&url).await?;
    fetcher.throttle().await;

    check_drift(store, &config.name, &url, &html, &mut summary).await?;

    let mut result = extract_page(&html, &config.schema);

    let any_required_missing = config
        .schema
        .fields
        .iter()
        .any(|(name, f)| f.required && matches!(result.fields.get(name), Some(Err(_))));

    if any_required_missing && looks_like_js_shell(&html) {
        warn!(%url, "page looks like an unrendered JS shell, trying headless fallback");
        match render_js_fallback(&url).await {
            Some(rendered) => {
                html = rendered;
                result = extract_page(&html, &config.schema);
            }
            None => {
                warn!(%url, "headless fallback unavailable or failed; continuing with static HTML");
            }
        }
    }

    summary.pages_crawled += 1;

    for (field_name, field_schema) in &config.schema.fields {
        let is_broken = matches!(result.fields.get(field_name), Some(Err(_)));
        if !is_broken || !config.healing.enabled {
            continue;
        }

        let Some(old_selector) = &field_schema.selector else {
            // Selector-less field: no CSS to repair, no cache to consult —
            // ask the LLM to read the page and return the value directly.
            match llm_client {
                Some(client) => {
                    match try_llm_schema_extraction(
                        client,
                        store,
                        config,
                        llm_budget,
                        field_name,
                        field_schema,
                        &html,
                        &mut summary,
                    )
                    .await
                    {
                        Some(value) => {
                            result.fields.insert(field_name.clone(), Ok(value));
                        }
                        None => summary.definitive_failures += 1,
                    }
                }
                None => summary.definitive_failures += 1,
            }
            continue;
        };

        let already_healed = store
            .get_healed_selector(&config.name, field_name, old_selector)
            .await?;

        let healed_selector = if let Some(cached) = already_healed {
            info!(field = field_name, selector = %cached.new_selector, source = %cached.source, "reusing previously healed selector");
            Some(cached.new_selector)
        } else if let Some(new_selector) = try_heuristic_repair(
            store,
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
        } else if let Some(client) = llm_client {
            try_llm_repair(
                client,
                store,
                config,
                llm_budget,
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
                    f.selector = Some(new_selector);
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

    check_anomalies(store, config, &url, &result, &mut summary).await?;

    let mut row = serde_json::Map::new();
    row.insert("url".to_string(), json!(url));
    for (field, outcome) in &result.fields {
        row.insert(field.clone(), value_to_json(outcome));
    }
    if config.output.format == mendcrawl_core::config::OutputFormat::Markdown {
        row.insert("markdown".to_string(), json!(html_to_markdown(&html)));
    }

    Ok(TargetOutcome {
        row: Some(serde_json::Value::Object(row)),
        summary,
    })
}

/// Resolves the final list of page URLs to crawl. If `discovery` is
/// configured, `config.targets` are treated as listing/seed pages: MendCrawl
/// fetches each one, follows `next_page_selector` up to `max_pages`, and
/// collects every link matched by `item_link_selector`. Without `discovery`,
/// falls back to the explicit `targets` list as before.
async fn resolve_target_urls(config: &SiteConfig, fetcher: &Fetcher) -> Result<Vec<String>> {
    let Some(discovery) = &config.discovery else {
        return Ok(config.targets.iter().map(|t| t.url.clone()).collect());
    };

    let mut discovered = Vec::new();
    let mut seen = HashSet::new();

    for seed in &config.targets {
        let mut current_url = seed.url.clone();

        for page_num in 1..=discovery.max_pages {
            if !fetcher.is_allowed(&config.base_url, &current_url).await {
                warn!(url = %current_url, "listing page disallowed by robots.txt, stopping pagination here");
                break;
            }

            let html = fetcher.fetch(&current_url).await?;
            fetcher.throttle().await;

            let links = discover_item_links(&html, &current_url, discovery);
            info!(url = %current_url, page = page_num, found = links.len(), "discovered item links");
            for link in links {
                if seen.insert(link.clone()) {
                    discovered.push(link);
                }
            }

            match discover_next_page(&html, &current_url, discovery) {
                Some(next) if next != current_url => current_url = next,
                _ => break,
            }
        }
    }

    Ok(discovered)
}

/// Renders `url` via headless Chrome when the `js-render` feature is
/// compiled in; returns `None` (a no-op) otherwise, or if rendering fails.
#[cfg(feature = "js-render")]
async fn render_js_fallback(url: &str) -> Option<String> {
    mendcrawl_core::render_with_headless_browser(url, std::time::Duration::from_millis(500))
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
            warn!(%url, score = event.score, "structural drift detected — selectors may need attention soon");
            summary.drift_warnings += 1;
        }
    }
    store.save_fingerprint(site, url, current).await?;
    Ok(())
}

/// Compares each successfully extracted field against its previously
/// recorded value (kept in the healing store, independent of the output
/// sink) and flags suspicious swings per the field's `anomaly` rule — the
/// complement to selector-breakage detection: the selector still resolves,
/// but the *value* itself looks wrong (a huge price swing, a watched
/// "Out of stock" string). Always records the current value for next run's
/// comparison, whether or not a rule is configured for the field.
async fn check_anomalies(
    store: &Store,
    config: &SiteConfig,
    url: &str,
    result: &mendcrawl_core::PageExtractionResult,
    summary: &mut RunSummary,
) -> Result<()> {
    for (field_name, field_schema) in &config.schema.fields {
        let Some(Ok(value)) = result.fields.get(field_name) else {
            continue;
        };

        if let Some(rule) = &field_schema.anomaly {
            let previous = store
                .last_result_value(&config.name, url, field_name)
                .await?;
            if let Some(event) = check_anomaly(field_name, rule, previous.as_deref(), value) {
                warn!(
                    field = %event.field,
                    previous = %event.previous,
                    current = %event.current,
                    "data anomaly detected: {}",
                    event.reason
                );
                summary.anomalies += 1;
            }
        }

        store
            .record_result(&config.name, url, field_name, &value.as_raw_string())
            .await?;
    }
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
    field_type: mendcrawl_core::FieldType,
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
    llm_budget: &LlmBudget,
    field_name: &str,
    old_selector: &str,
    field_type: mendcrawl_core::FieldType,
    clean_regex: Option<&str>,
    html: &str,
    summary: &mut RunSummary,
) -> Option<String> {
    if !llm_budget.try_reserve_call(
        config.healing.max_llm_calls_per_run,
        config.healing.budget_usd_per_run,
    ) {
        warn!(
            field = field_name,
            "LLM call skipped: healing.max_llm_calls_per_run or healing.budget_usd_per_run reached for this run"
        );
        return None;
    }

    let prompt = build_repair_prompt(
        html,
        field_name,
        old_selector,
        field_type,
        config.healing.max_candidates,
    );
    let completion = match client.complete(&prompt).await {
        Ok(c) => c,
        Err(err) => {
            warn!(field = field_name, %err, "LLM repair call failed");
            return None;
        }
    };
    let cost_usd = completion.estimated_cost_usd();
    llm_budget.record_cost(cost_usd);
    summary.llm_calls += 1;
    summary.llm_cost_usd += cost_usd;

    let proposed = match parse_candidates(&completion.text) {
        Ok(c) => c,
        Err(err) => {
            warn!(field = field_name, %err, "failed to parse LLM candidate response");
            return None;
        }
    };

    let validated = validate_candidates(
        html,
        &proposed,
        field_type,
        config.healing.min_confidence,
        clean_regex,
    );
    let winner = validated.first().cloned();

    for candidate in &proposed {
        let accepted = winner
            .as_ref()
            .is_some_and(|w| w.selector == candidate.selector);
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

/// Extracts a selector-less field's value by asking the LLM to read the page
/// directly, instead of repairing a CSS selector — there is no old selector
/// to repair, so this is called every run rather than cached like a healed
/// selector. Shares the same LLM budget as selector repair.
#[allow(clippy::too_many_arguments)]
async fn try_llm_schema_extraction(
    client: &LlmClient,
    store: &Store,
    config: &SiteConfig,
    llm_budget: &LlmBudget,
    field_name: &str,
    field_schema: &FieldSchema,
    html: &str,
    summary: &mut RunSummary,
) -> Option<ExtractedValue> {
    if !llm_budget.try_reserve_call(
        config.healing.max_llm_calls_per_run,
        config.healing.budget_usd_per_run,
    ) {
        warn!(
            field = field_name,
            "LLM call skipped: healing.max_llm_calls_per_run or healing.budget_usd_per_run reached for this run"
        );
        return None;
    }

    let prompt = build_schema_extraction_prompt(
        html,
        field_name,
        field_schema.field_type,
        field_schema.description.as_deref(),
    );
    let completion = match client.complete(&prompt).await {
        Ok(c) => c,
        Err(err) => {
            warn!(field = field_name, %err, "LLM schema extraction call failed");
            return None;
        }
    };
    let cost_usd = completion.estimated_cost_usd();
    llm_budget.record_cost(cost_usd);
    summary.llm_calls += 1;
    summary.llm_cost_usd += cost_usd;

    let parsed = match parse_schema_extraction(&completion.text) {
        Ok(p) => p,
        Err(err) => {
            warn!(field = field_name, %err, "failed to parse LLM schema extraction response");
            return None;
        }
    };

    if !parsed.found {
        if let Err(err) = store
            .record_attempt(
                &config.name,
                field_name,
                "(no selector)",
                "(schema extraction: not found)",
                "llm-schema",
                0.0,
                false,
                "LLM reported the field is not present on this page",
            )
            .await
        {
            warn!(field = field_name, %err, "failed to record repair attempt");
        }
        return None;
    }

    match coerce(
        &parsed.value,
        field_schema.field_type,
        field_schema.required,
        field_name,
    ) {
        Ok(value) => {
            info!(
                field = field_name,
                "extracted value via selector-less LLM schema extraction"
            );
            if let Err(err) = store
                .record_attempt(
                    &config.name,
                    field_name,
                    "(no selector)",
                    "(schema extraction)",
                    "llm-schema",
                    1.0,
                    true,
                    "LLM read the page directly and returned a value",
                )
                .await
            {
                warn!(field = field_name, %err, "failed to record repair attempt");
            }
            summary.llm_repairs += 1;
            Some(value)
        }
        Err(err) => {
            warn!(field = field_name, %err, "LLM schema extraction returned a value that failed type coercion");
            if let Err(err) = store
                .record_attempt(
                    &config.name,
                    field_name,
                    "(no selector)",
                    &parsed.value,
                    "llm-schema",
                    0.0,
                    false,
                    "value failed type coercion",
                )
                .await
            {
                warn!(field = field_name, %err, "failed to record repair attempt");
            }
            None
        }
    }
}

fn value_to_json(
    outcome: &Result<ExtractedValue, mendcrawl_core::ExtractError>,
) -> serde_json::Value {
    match outcome {
        Ok(ExtractedValue::String(s)) => json!(s),
        Ok(ExtractedValue::Float(f)) => json!(f),
        Ok(ExtractedValue::Int(i)) => json!(i),
        Err(e) => json!({ "error": e.to_string() }),
    }
}

/// Writes this run's rows to whichever destination `output` describes.
/// `json`/`csv` overwrite a local file each run; `sqlite` appends to a
/// `results` table (so history accumulates instead of being overwritten);
/// `webhook` POSTs the rows as JSON to an external endpoint — the three
/// integration points a real pipeline actually needs, beyond a one-off file.
async fn export_results(
    rows: &[serde_json::Value],
    site: &str,
    output: &mendcrawl_core::config::OutputConfig,
) -> Result<()> {
    use mendcrawl_core::config::OutputFormat;

    match output.format {
        OutputFormat::Json => {
            if let Some(parent) = std::path::Path::new(&output.path).parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&output.path, serde_json::to_string_pretty(rows)?)?;
        }
        OutputFormat::Csv => {
            if let Some(parent) = std::path::Path::new(&output.path).parent() {
                std::fs::create_dir_all(parent)?;
            }
            let csv = csv_writer(rows)?;
            std::fs::write(&output.path, csv)?;
        }
        OutputFormat::Sqlite => {
            let store = Store::open(&output.path).await?;
            for row in rows {
                let Some(obj) = row.as_object() else { continue };
                let Some(url) = obj.get("url").and_then(|v| v.as_str()) else {
                    continue;
                };
                for (field, value) in obj {
                    if field == "url" {
                        continue;
                    }
                    store
                        .record_result(site, url, field, &value.to_string())
                        .await?;
                }
            }
        }
        OutputFormat::Webhook => {
            let url = output.webhook_url.as_deref().ok_or_else(|| {
                anyhow::anyhow!("output.format is 'webhook' but output.webhook_url is not set")
            })?;
            let client = reqwest::Client::new();
            let resp = client.post(url).json(rows).send().await?;
            if !resp.status().is_success() {
                anyhow::bail!("webhook POST to {url} failed with status {}", resp.status());
            }
        }
        OutputFormat::Markdown => {
            std::fs::create_dir_all(&output.path)?;
            for row in rows {
                let Some(obj) = row.as_object() else { continue };
                let Some(url) = obj.get("url").and_then(|v| v.as_str()) else {
                    continue;
                };
                let markdown = obj.get("markdown").and_then(|v| v.as_str()).unwrap_or("");
                let file_path =
                    std::path::Path::new(&output.path).join(format!("{}.md", slugify_url(url)));
                let contents = format!("<!-- source: {url} -->\n\n{markdown}");
                std::fs::write(file_path, contents)?;
            }
        }
        OutputFormat::Ndjson => {
            if let Some(parent) = std::path::Path::new(&output.path).parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&output.path)?;
            use std::io::Write;
            for row in rows {
                writeln!(file, "{}", serde_json::to_string(row)?)?;
            }
        }
    }
    Ok(())
}

/// Turns a URL into a filesystem-safe filename: keeps alphanumerics and a
/// few separators, replaces everything else with `_`, and caps the length
/// so deeply nested paths don't blow past filesystem limits.
fn slugify_url(url: &str) -> String {
    let slug: String = url
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    slug.chars().take(150).collect()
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
    println!(
        "selectors repaired:   {} (heuristic: {}, llm: {})",
        summary.heuristic_repairs + summary.llm_repairs,
        summary.heuristic_repairs,
        summary.llm_repairs
    );
    println!("drift warnings:       {}", summary.drift_warnings);
    println!("data anomalies:       {}", summary.anomalies);
    println!("definitive failures:  {}", summary.definitive_failures);
    println!(
        "llm calls / cost:     {} / ${:.4} (estimated)",
        summary.llm_calls, summary.llm_cost_usd
    );
}
