use anyhow::Result;
use mendcrawl_core::{SiteConfig, Store};

/// Deletes a persisted healed selector for `field`, forcing the next `run`
/// to re-attempt repair from scratch (heuristic first, then LLM) instead of
/// reusing a past decision that turned out to be wrong.
pub async fn rollback(config_path: &str, field: &str) -> Result<()> {
    let config = SiteConfig::load_from_file(config_path)?;
    let store = Store::open(&config.healing.persist_to).await?;

    let deleted = store.delete_healed_selector(&config.name, field).await?;
    if deleted > 0 {
        println!(
            "Rolled back {deleted} healed selector(s) for field '{field}' on site '{}'.",
            config.name
        );
        println!("The next `run` will re-attempt repair for this field.");
    } else {
        println!(
            "No healed selector found for field '{field}' on site '{}'.",
            config.name
        );
    }
    Ok(())
}
