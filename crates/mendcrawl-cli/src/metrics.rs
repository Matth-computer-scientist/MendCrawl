//! Minimal Prometheus-style metrics: a handful of process-wide counters,
//! updated after each `run`, exposed over plain HTTP in the text exposition
//! format. No metrics crate dependency — this is deliberately small, just
//! enough to plug into a real monitoring stack (Prometheus scrape, or any
//! tool that speaks the same text format).

use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::{error, info, warn};

#[derive(Debug, Default)]
pub struct Counters {
    pub runs_total: AtomicU64,
    pub pages_crawled_total: AtomicU64,
    pub heuristic_repairs_total: AtomicU64,
    pub llm_repairs_total: AtomicU64,
    pub definitive_failures_total: AtomicU64,
    pub drift_warnings_total: AtomicU64,
    pub anomalies_total: AtomicU64,
    pub llm_calls_total: AtomicU64,
    /// Estimated LLM spend in micro-dollars (USD * 1_000_000), so it fits in
    /// an integer counter without floating-point drift.
    pub llm_cost_micros_total: AtomicU64,
}

static COUNTERS: Counters = Counters {
    runs_total: AtomicU64::new(0),
    pages_crawled_total: AtomicU64::new(0),
    heuristic_repairs_total: AtomicU64::new(0),
    llm_repairs_total: AtomicU64::new(0),
    definitive_failures_total: AtomicU64::new(0),
    drift_warnings_total: AtomicU64::new(0),
    anomalies_total: AtomicU64::new(0),
    llm_calls_total: AtomicU64::new(0),
    llm_cost_micros_total: AtomicU64::new(0),
};

pub fn counters() -> &'static Counters {
    &COUNTERS
}

/// Folds one completed run's summary into the process-wide counters.
#[allow(clippy::too_many_arguments)]
pub fn record(
    pages_crawled: usize,
    heuristic_repairs: usize,
    llm_repairs: usize,
    definitive_failures: usize,
    drift_warnings: usize,
    anomalies: usize,
    llm_calls: usize,
    llm_cost_usd: f64,
) {
    let c = counters();
    c.runs_total.fetch_add(1, Ordering::Relaxed);
    c.pages_crawled_total
        .fetch_add(pages_crawled as u64, Ordering::Relaxed);
    c.heuristic_repairs_total
        .fetch_add(heuristic_repairs as u64, Ordering::Relaxed);
    c.llm_repairs_total
        .fetch_add(llm_repairs as u64, Ordering::Relaxed);
    c.definitive_failures_total
        .fetch_add(definitive_failures as u64, Ordering::Relaxed);
    c.drift_warnings_total
        .fetch_add(drift_warnings as u64, Ordering::Relaxed);
    c.anomalies_total
        .fetch_add(anomalies as u64, Ordering::Relaxed);
    c.llm_calls_total
        .fetch_add(llm_calls as u64, Ordering::Relaxed);
    c.llm_cost_micros_total.fetch_add(
        (llm_cost_usd * 1_000_000.0).max(0.0) as u64,
        Ordering::Relaxed,
    );
}

fn render_prometheus_text() -> String {
    let c = counters();
    let cost_usd = c.llm_cost_micros_total.load(Ordering::Relaxed) as f64 / 1_000_000.0;
    format!(
        "# HELP mendcrawl_runs_total Total number of `run` invocations completed.\n\
         # TYPE mendcrawl_runs_total counter\n\
         mendcrawl_runs_total {}\n\
         # HELP mendcrawl_pages_crawled_total Total pages successfully crawled.\n\
         # TYPE mendcrawl_pages_crawled_total counter\n\
         mendcrawl_pages_crawled_total {}\n\
         # HELP mendcrawl_heuristic_repairs_total Selectors repaired by local heuristics (no LLM call).\n\
         # TYPE mendcrawl_heuristic_repairs_total counter\n\
         mendcrawl_heuristic_repairs_total {}\n\
         # HELP mendcrawl_llm_repairs_total Selectors repaired via an LLM call.\n\
         # TYPE mendcrawl_llm_repairs_total counter\n\
         mendcrawl_llm_repairs_total {}\n\
         # HELP mendcrawl_definitive_failures_total Fields that could not be repaired.\n\
         # TYPE mendcrawl_definitive_failures_total counter\n\
         mendcrawl_definitive_failures_total {}\n\
         # HELP mendcrawl_drift_warnings_total Structural drift warnings raised.\n\
         # TYPE mendcrawl_drift_warnings_total counter\n\
         mendcrawl_drift_warnings_total {}\n\
         # HELP mendcrawl_anomalies_total Data anomalies flagged.\n\
         # TYPE mendcrawl_anomalies_total counter\n\
         mendcrawl_anomalies_total {}\n\
         # HELP mendcrawl_llm_calls_total Total LLM API calls made for repair.\n\
         # TYPE mendcrawl_llm_calls_total counter\n\
         mendcrawl_llm_calls_total {}\n\
         # HELP mendcrawl_llm_cost_usd_total Estimated cumulative LLM spend in USD.\n\
         # TYPE mendcrawl_llm_cost_usd_total counter\n\
         mendcrawl_llm_cost_usd_total {:.6}\n",
        c.runs_total.load(Ordering::Relaxed),
        c.pages_crawled_total.load(Ordering::Relaxed),
        c.heuristic_repairs_total.load(Ordering::Relaxed),
        c.llm_repairs_total.load(Ordering::Relaxed),
        c.definitive_failures_total.load(Ordering::Relaxed),
        c.drift_warnings_total.load(Ordering::Relaxed),
        c.anomalies_total.load(Ordering::Relaxed),
        c.llm_calls_total.load(Ordering::Relaxed),
        cost_usd,
    )
}

/// Starts a minimal HTTP server on `127.0.0.1:<port>` that answers any
/// request with the current counters in Prometheus text exposition format.
/// Intended for `mendcrawl watch --metrics-port`; runs until the process
/// exits.
pub async fn serve(port: u16) {
    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(err) => {
            error!(%err, addr, "failed to bind metrics listener");
            return;
        }
    };
    info!(addr, "metrics endpoint listening (GET /metrics)");

    loop {
        let (mut socket, _) = match listener.accept().await {
            Ok(pair) => pair,
            Err(err) => {
                warn!(%err, "failed to accept metrics connection");
                continue;
            }
        };
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            // We don't need to parse the request; any GET to this
            // single-purpose listener gets the same response.
            let _ = socket.read(&mut buf).await;

            let body = render_prometheus_text();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_prometheus_text() {
        counters().runs_total.store(3, Ordering::Relaxed);
        counters().pages_crawled_total.store(42, Ordering::Relaxed);
        let text = render_prometheus_text();
        assert!(text.contains("mendcrawl_runs_total 3"));
        assert!(text.contains("mendcrawl_pages_crawled_total 42"));
        assert!(text.starts_with("# HELP"));
    }
}
