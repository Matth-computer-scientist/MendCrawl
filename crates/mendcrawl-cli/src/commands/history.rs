use anyhow::Result;
use mendcrawl_core::{SiteConfig, Store};

/// Prints every recorded repair attempt for a site — accepted and rejected
/// candidates alike, with the reasoning behind each — so an operator can
/// audit why a given selector was chosen.
pub async fn history(config_path: &str, field: Option<&str>) -> Result<()> {
    let config = SiteConfig::load_from_file(config_path)?;
    let store = Store::open(&config.healing.persist_to).await?;

    let attempts = store.list_history(&config.name, field).await?;
    if attempts.is_empty() {
        println!("No repair attempts recorded for '{}' yet.", config.name);
        return Ok(());
    }

    for attempt in attempts {
        let status = if attempt.accepted {
            "ACCEPTED"
        } else {
            "rejected"
        };
        println!(
            "[{}] {} field={} old='{}' candidate='{}' source={} score={:.2}\n    reasoning: {}",
            attempt.attempted_at,
            status,
            attempt.field,
            attempt.old_selector,
            attempt.candidate_selector,
            attempt.source,
            attempt.score,
            attempt.reasoning
        );
    }
    Ok(())
}
