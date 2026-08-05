use anyhow::Result;
use tracing::{error, info};

/// Runs a crawl repeatedly, sleeping `interval_seconds` between runs, until
/// interrupted (Ctrl-C). This turns MendCrawl from a one-shot CLI tool into
/// a lightweight continuous-monitoring service, without needing an external
/// cron/scheduler for the common case.
pub async fn watch(config_path: &str, interval_seconds: u64) -> Result<()> {
    info!(
        config = config_path,
        interval_seconds, "starting watch mode (Ctrl-C to stop)"
    );

    loop {
        if let Err(err) = super::run::run(config_path).await {
            error!(%err, "run failed; will retry on the next interval");
        }

        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(interval_seconds)) => {}
            _ = tokio::signal::ctrl_c() => {
                info!("received Ctrl-C, stopping watch mode");
                return Ok(());
            }
        }
    }
}
