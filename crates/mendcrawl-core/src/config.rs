use crate::schema::SiteSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrawlConfig {
    #[serde(default = "default_rate_limit_ms")]
    pub rate_limit_ms: u64,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_backoff_base_ms")]
    pub backoff_base_ms: u64,
    #[serde(default = "default_true")]
    pub respect_robots_txt: bool,
    #[serde(default = "default_user_agent")]
    pub user_agent: String,
    /// Max number of pages fetched concurrently, across all domains. `1`
    /// (the default) keeps the original strictly-sequential behavior.
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// Max number of pages fetched concurrently *per domain*, independent of
    /// the global `concurrency` cap. Prevents one slow or large site from
    /// consuming the entire worker pool at the expense of other targets in
    /// the same run.
    #[serde(default = "default_per_domain_concurrency")]
    pub per_domain_concurrency: usize,
    /// Extra HTTP headers sent with every request — e.g. `Authorization:
    /// Bearer <token>` for sites that require a static credential. Prefer an
    /// env var reference in your own tooling over committing real secrets
    /// into a config file (MendCrawl reads this verbatim, no interpolation).
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Keeps cookies set by `Set-Cookie` responses and replays them on
    /// subsequent requests within the same run — needed for sites that use a
    /// session cookie after an initial login/consent request.
    #[serde(default)]
    pub cookies: bool,
    /// Pool of proxy URLs (e.g. `"http://user:pass@host:port"`) to rotate
    /// requests through, one `reqwest::Client` per proxy. Empty (the
    /// default) makes requests directly, no proxy. On a blocked response
    /// (403/429/503) the next fetch attempt rotates to the next proxy in the
    /// pool before retrying, instead of hammering the same IP.
    #[serde(default)]
    pub proxies: Vec<String>,
    /// Pool of `User-Agent` strings to rotate through, one chosen at random
    /// per request. Empty (the default) always sends `user_agent`. Basic
    /// fingerprint diversity for sites that fingerprint on a static UA
    /// string; not a defeat for real bot-detection/CAPTCHA systems.
    #[serde(default)]
    pub user_agents: Vec<String>,
    /// Optional form-based login performed once before crawling starts.
    /// When set, the resulting session cookie is what carries
    /// authentication to every subsequent request — `cookies` is treated as
    /// implicitly `true`, and proxy rotation is pinned to a single identity
    /// for the whole run (a login session is bound to one client anyway).
    #[serde(default)]
    pub login: Option<LoginConfig>,
}

/// A one-shot form POST performed before crawling starts, for sites that
/// gate content behind a login. Not a general browser-automation login flow
/// (no JS execution, no multi-page wizards, no 2FA/CAPTCHA) — just the
/// common case of posting credentials to a login endpoint and keeping the
/// session cookie it sets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginConfig {
    /// URL the login form POSTs to.
    pub url: String,
    /// Form fields to submit, e.g. `{ username: "...", password: "..." }`.
    /// A value of the form `env:VAR_NAME` is resolved from the environment
    /// at run time instead of being read literally — use this for
    /// credentials rather than committing them into the config file.
    pub fields: HashMap<String, String>,
    /// Optional substring expected in the login response body when it
    /// succeeds (e.g. a "Sign out" link or a welcome message). If set and
    /// absent from the response, the login is treated as failed and the run
    /// aborts instead of silently crawling as an anonymous session.
    #[serde(default)]
    pub success_indicator: Option<String>,
}

fn default_rate_limit_ms() -> u64 {
    500
}
fn default_max_retries() -> u32 {
    3
}
fn default_backoff_base_ms() -> u64 {
    200
}
fn default_true() -> bool {
    true
}
fn default_user_agent() -> String {
    "MendCrawlBot/0.1".to_string()
}
fn default_concurrency() -> usize {
    1
}
fn default_per_domain_concurrency() -> usize {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    pub url: String,
}

/// Optional link-discovery rules: lets a config describe a listing page
/// instead of (or in addition to) an exhaustive `targets` list — MendCrawl
/// follows item links and paginates on its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryConfig {
    /// CSS selector matching `<a>` elements that link to individual item
    /// pages to crawl (e.g. product pages linked from a category listing).
    pub item_link_selector: Option<String>,
    /// CSS selector matching the "next page" link on a listing page.
    pub next_page_selector: Option<String>,
    /// Safety cap on how many listing pages to paginate through per run.
    #[serde(default = "default_max_pages")]
    pub max_pages: u32,
}

fn default_max_pages() -> u32 {
    10
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Json,
    Csv,
    /// Appends each run's rows to a `results` table in a SQLite database
    /// (see `output.path`), so results accumulate as a real, queryable
    /// history instead of being overwritten file-to-file.
    Sqlite,
    /// POSTs each run's rows as a JSON array to `output.webhook_url`.
    Webhook,
    /// Writes each crawled page as a cleaned Markdown file into the
    /// directory at `output.path` (one `.md` file per URL) — the raw page
    /// content in a form meant for feeding an LLM/RAG pipeline, as opposed
    /// to the typed per-field extraction the other formats produce.
    Markdown,
    /// Appends each run's rows as newline-delimited JSON (one JSON object
    /// per line) to the file at `output.path` — the bulk-load format both
    /// Snowflake (`COPY INTO ... FILE_FORMAT=(TYPE=JSON)`) and BigQuery
    /// (`bq load --source_format=NEWLINE_DELIMITED_JSON`) ingest directly,
    /// without a dedicated warehouse connector or client library.
    Ndjson,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    pub format: OutputFormat,
    /// File path for `json`/`csv`/`sqlite`/`ndjson`. A directory for
    /// `markdown` (one file written per crawled URL). Ignored for `webhook`.
    #[serde(default)]
    pub path: String,
    /// Destination URL for the `webhook` format.
    #[serde(default)]
    pub webhook_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealingConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_max_candidates")]
    pub max_candidates: u32,
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f32,
    pub persist_to: String,
    /// Safety cap on LLM calls per `run` invocation. Once reached, remaining
    /// broken fields fall through to a definitive failure instead of calling
    /// the LLM again — heuristic repair and cached selectors are unaffected.
    #[serde(default)]
    pub max_llm_calls_per_run: Option<u32>,
    /// Safety cap on estimated LLM spend (USD) per `run` invocation, based on
    /// the token-usage cost estimate in `mendcrawl_heal::Completion`.
    #[serde(default)]
    pub budget_usd_per_run: Option<f64>,
}

fn default_max_candidates() -> u32 {
    3
}
fn default_min_confidence() -> f32 {
    0.6
}

/// A full, declarative site configuration loaded from YAML: crawl behavior,
/// target URLs, extraction schema, output, and healing policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiteConfig {
    pub name: String,
    pub base_url: String,
    #[serde(default = "default_crawl_config")]
    pub crawl: CrawlConfig,
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default)]
    pub discovery: Option<DiscoveryConfig>,
    pub schema: SiteSchema,
    pub output: OutputConfig,
    pub healing: HealingConfig,
}

impl Default for CrawlConfig {
    fn default() -> Self {
        CrawlConfig {
            rate_limit_ms: default_rate_limit_ms(),
            max_retries: default_max_retries(),
            backoff_base_ms: default_backoff_base_ms(),
            respect_robots_txt: true,
            user_agent: default_user_agent(),
            concurrency: default_concurrency(),
            per_domain_concurrency: default_per_domain_concurrency(),
            headers: HashMap::new(),
            cookies: false,
            proxies: Vec::new(),
            user_agents: Vec::new(),
            login: None,
        }
    }
}

fn default_crawl_config() -> CrawlConfig {
    CrawlConfig::default()
}

impl SiteConfig {
    /// Loads and parses a site configuration from a YAML file on disk.
    pub fn load_from_file(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let cfg: SiteConfig = serde_yaml::from_str(&raw)?;
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_config() {
        let yaml = r#"
name: test-site
base_url: "https://example.com"
targets:
  - url: "https://example.com/1"
schema:
  fields:
    title:
      selector: "h1"
      type: string
      required: true
output:
  format: json
  path: "./out.json"
healing:
  persist_to: "./healed.sqlite"
"#;
        let cfg: SiteConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(cfg.name, "test-site");
        assert_eq!(cfg.crawl.rate_limit_ms, 500);
        assert_eq!(cfg.crawl.concurrency, 1);
        assert!(cfg.schema.fields.contains_key("title"));
        assert!(cfg.healing.enabled);
        assert!(cfg.discovery.is_none());
    }

    #[test]
    fn parses_discovery_config() {
        let yaml = r#"
name: test-site
base_url: "https://example.com"
discovery:
  item_link_selector: "a.product-link"
  next_page_selector: "a.next"
  max_pages: 5
schema:
  fields:
    title:
      selector: "h1"
      type: string
      required: true
output:
  format: json
  path: "./out.json"
healing:
  persist_to: "./healed.sqlite"
"#;
        let cfg: SiteConfig = serde_yaml::from_str(yaml).unwrap();
        let discovery = cfg.discovery.expect("discovery should parse");
        assert_eq!(discovery.max_pages, 5);
        assert_eq!(
            discovery.item_link_selector.as_deref(),
            Some("a.product-link")
        );
    }

    #[test]
    fn parses_login_config() {
        let yaml = r#"
name: test-site
base_url: "https://example.com"
targets:
  - url: "https://example.com/account"
crawl:
  login:
    url: "https://example.com/login"
    fields:
      username: "alice"
      password: "env:TEST_SITE_PASSWORD"
    success_indicator: "Sign out"
schema:
  fields:
    title:
      selector: "h1"
      type: string
      required: true
output:
  format: json
  path: "./out.json"
healing:
  persist_to: "./healed.sqlite"
"#;
        let cfg: SiteConfig = serde_yaml::from_str(yaml).unwrap();
        let login = cfg.crawl.login.expect("login should parse");
        assert_eq!(login.url, "https://example.com/login");
        assert_eq!(
            login.fields.get("username").map(String::as_str),
            Some("alice")
        );
        assert_eq!(login.success_indicator.as_deref(), Some("Sign out"));
    }
}
