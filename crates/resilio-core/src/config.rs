use crate::schema::SiteSchema;
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Json,
    Csv,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    pub format: OutputFormat,
    pub path: String,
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
    pub targets: Vec<Target>,
    pub schema: SiteSchema,
    pub output: OutputConfig,
    pub healing: HealingConfig,
}

fn default_crawl_config() -> CrawlConfig {
    CrawlConfig {
        rate_limit_ms: default_rate_limit_ms(),
        max_retries: default_max_retries(),
        backoff_base_ms: default_backoff_base_ms(),
        respect_robots_txt: true,
        user_agent: default_user_agent(),
    }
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
        assert!(cfg.schema.fields.contains_key("title"));
        assert!(cfg.healing.enabled);
    }
}
