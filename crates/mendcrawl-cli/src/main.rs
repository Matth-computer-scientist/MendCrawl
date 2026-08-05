mod commands;
mod metrics;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "mendcrawl",
    version,
    about = "MendCrawl: self-healing web scraping framework"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a crawl described by a site config YAML file.
    Run {
        #[arg(long)]
        config: String,
    },
    /// Show the audit trail of repair attempts (accepted and rejected) for a site.
    History {
        #[arg(long)]
        config: String,
        /// Restrict to a single field name.
        #[arg(long)]
        field: Option<String>,
    },
    /// Undo a persisted repair for a field, forcing it to be re-attempted next run.
    Rollback {
        #[arg(long)]
        config: String,
        #[arg(long)]
        field: String,
    },
    /// Measure pure extraction throughput (pages/sec) on a local HTML file.
    Bench {
        #[arg(long)]
        config: String,
        #[arg(long)]
        html: String,
        #[arg(long, default_value_t = 10_000)]
        iterations: u32,
    },
    /// Run the crawl repeatedly on an interval until interrupted (Ctrl-C).
    Watch {
        #[arg(long)]
        config: String,
        #[arg(long, default_value_t = 300)]
        interval_seconds: u64,
        /// If set, serves Prometheus-format metrics at http://127.0.0.1:<port>/metrics.
        #[arg(long)]
        metrics_port: Option<u16>,
    },
    /// Bootstrap a site config by asking the LLM to propose selectors for
    /// each named field, validated against a real fetch of --url.
    Init {
        #[arg(long)]
        url: String,
        /// Repeatable: --field title:string --field price:float ...
        #[arg(long = "field")]
        fields: Vec<String>,
        #[arg(long, default_value = "new-site")]
        name: String,
        #[arg(long, default_value = "site.yaml")]
        out: String,
    },
}

/// Structured-logging output. Plain text is friendlier for a human at a
/// terminal; JSON is what a log-aggregation pipeline (Loki, ELK, CloudWatch)
/// actually wants. Controlled by `MENDCRAWL_LOG_FORMAT=json`.
fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    let json = std::env::var("MENDCRAWL_LOG_FORMAT").as_deref() == Ok("json");
    if json {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_logging();

    let cli = Cli::parse();
    match cli.command {
        Command::Run { config } => commands::run::run(&config).await,
        Command::History { config, field } => {
            commands::history::history(&config, field.as_deref()).await
        }
        Command::Rollback { config, field } => commands::rollback::rollback(&config, &field).await,
        Command::Bench {
            config,
            html,
            iterations,
        } => commands::bench::bench(&config, &html, iterations).await,
        Command::Watch {
            config,
            interval_seconds,
            metrics_port,
        } => {
            if let Some(port) = metrics_port {
                tokio::spawn(metrics::serve(port));
            }
            commands::watch::watch(&config, interval_seconds).await
        }
        Command::Init {
            url,
            fields,
            name,
            out,
        } => commands::init::init(&url, &fields, &name, &out).await,
    }
}
