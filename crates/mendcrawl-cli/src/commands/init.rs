use anyhow::{bail, Context, Result};
use mendcrawl_core::config::{CrawlConfig, HealingConfig, OutputConfig, OutputFormat, Target};
use mendcrawl_core::{try_selector, Fetcher, FieldSchema, FieldType, SiteConfig, SiteSchema};
use mendcrawl_heal::{build_bootstrap_prompt, parse_candidates, validate_candidates, LlmClient};
use std::collections::HashMap;
use tracing::{info, warn};

/// One `name:type` pair parsed from `--field`.
struct FieldRequest {
    name: String,
    field_type: FieldType,
}

fn parse_field_type(raw: &str) -> Result<FieldType> {
    match raw.to_ascii_lowercase().as_str() {
        "string" | "str" => Ok(FieldType::String),
        "float" | "f64" | "number" => Ok(FieldType::Float),
        "int" | "i64" | "integer" => Ok(FieldType::Int),
        other => bail!("unknown field type '{other}' (expected string, float, or int)"),
    }
}

fn parse_field_request(raw: &str) -> Result<FieldRequest> {
    let (name, ty) = raw.split_once(':').with_context(|| {
        format!("--field '{raw}' must be in the form name:type, e.g. price:float")
    })?;
    Ok(FieldRequest {
        name: name.trim().to_string(),
        field_type: parse_field_type(ty.trim())?,
    })
}

/// Bootstraps a site config by fetching `url`, asking the LLM to propose a
/// selector for each requested field (from scratch, no prior selector to
/// repair), validating every proposal by execution against the real page,
/// and writing the resulting schema to a YAML file. Turns "write selectors
/// by hand" into "point at a page and a list of field names."
pub async fn init(
    url: &str,
    field_specs: &[String],
    site_name: &str,
    out_path: &str,
) -> Result<()> {
    if field_specs.is_empty() {
        bail!("at least one --field name:type is required, e.g. --field title:string --field price:float");
    }
    let requests: Vec<FieldRequest> = field_specs
        .iter()
        .map(|s| parse_field_request(s))
        .collect::<Result<_>>()?;

    let base_url = reqwest::Url::parse(url)
        .with_context(|| format!("'{url}' is not a valid URL"))?
        .origin()
        .ascii_serialization();

    let fetcher = Fetcher::new(CrawlConfig::default())?;
    info!(url, "fetching page to bootstrap schema from");
    let html = fetcher.fetch(url).await?;

    let client = LlmClient::from_env().context(
        "ANTHROPIC_API_KEY must be set to bootstrap a schema (this command relies on the LLM to propose selectors)",
    )?;

    let mut fields = HashMap::new();
    for request in &requests {
        let prompt = build_bootstrap_prompt(&html, &request.name, request.field_type, 3);
        let completion = client.complete(&prompt).await?;
        let candidates = parse_candidates(&completion.text)?;
        let validated = validate_candidates(&html, &candidates, request.field_type, 0.0, None);

        match validated.into_iter().next() {
            Some(best) => {
                info!(field = %request.name, selector = %best.selector, confidence = best.confidence, "selector proposed and validated");
                fields.insert(
                    request.name.clone(),
                    FieldSchema {
                        selector: Some(best.selector),
                        field_type: request.field_type,
                        required: true,
                        clean_regex: None,
                        anomaly: None,
                        description: None,
                    },
                );
            }
            None => {
                warn!(field = %request.name, "no candidate selector validated; writing a placeholder to fill in by hand");
                fields.insert(
                    request.name.clone(),
                    FieldSchema {
                        selector: Some("TODO-fill-in-selector".to_string()),
                        field_type: request.field_type,
                        required: true,
                        clean_regex: None,
                        anomaly: None,
                        description: None,
                    },
                );
            }
        }
    }

    // Sanity-check the assembled schema against the same page before writing
    // it out, so an operator immediately sees which fields still need
    // manual attention rather than discovering it on the next `run`.
    for (name, field) in &fields {
        let Some(selector) = &field.selector else {
            continue;
        };
        if try_selector(&html, selector, field.field_type, None).is_err() {
            warn!(field = name, %selector, "this selector does not currently validate against the fetched page");
        }
    }

    let config = SiteConfig {
        name: site_name.to_string(),
        base_url,
        crawl: CrawlConfig::default(),
        targets: vec![Target {
            url: url.to_string(),
        }],
        discovery: None,
        schema: SiteSchema { fields },
        output: OutputConfig {
            format: OutputFormat::Json,
            path: "./output/results.json".to_string(),
            webhook_url: None,
        },
        healing: HealingConfig {
            enabled: true,
            max_candidates: 3,
            min_confidence: 0.6,
            persist_to: "./output/healed_selectors.sqlite".to_string(),
            max_llm_calls_per_run: None,
            budget_usd_per_run: None,
        },
    };

    let yaml = serde_yaml::to_string(&config)?;
    if let Some(parent) = std::path::Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(out_path, yaml)?;

    println!("Wrote scaffold config to {out_path}. Review the selectors (especially any marked TODO) before running.");
    Ok(())
}
