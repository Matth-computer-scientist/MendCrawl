use crate::config::CrawlConfig;
use anyhow::{bail, Context, Result};
use reqwest::Client;
use std::time::Duration;
use tracing::{debug, warn};

/// Thin wrapper around a `reqwest::Client` configured from a [`CrawlConfig`].
/// Cheap to clone: `reqwest::Client` is itself a handle around a shared
/// connection pool.
#[derive(Clone)]
pub struct Fetcher {
    client: Client,
    cfg: CrawlConfig,
}

impl Fetcher {
    pub fn new(cfg: CrawlConfig) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        for (key, value) in &cfg.headers {
            let name = reqwest::header::HeaderName::from_bytes(key.as_bytes())
                .with_context(|| format!("invalid header name in crawl.headers: '{key}'"))?;
            let val = reqwest::header::HeaderValue::from_str(value)
                .with_context(|| format!("invalid header value for '{key}' in crawl.headers"))?;
            headers.insert(name, val);
        }

        let client = Client::builder()
            .user_agent(cfg.user_agent.clone())
            .default_headers(headers)
            .cookie_store(cfg.cookies)
            .build()?;
        Ok(Self { client, cfg })
    }

    /// Fetches a URL as text, retrying failed requests with exponential
    /// backoff up to `crawl.max_retries` times.
    pub async fn fetch(&self, url: &str) -> Result<String> {
        let mut attempt = 0;
        loop {
            match self.try_fetch(url).await {
                Ok(body) => return Ok(body),
                Err(err) if attempt < self.cfg.max_retries => {
                    let delay = self.cfg.backoff_base_ms * 2u64.pow(attempt);
                    warn!(url, attempt, delay_ms = delay, %err, "fetch failed, retrying");
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn try_fetch(&self, url: &str) -> Result<String> {
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .with_context(|| format!("request to {url} failed"))?;

        if !resp.status().is_success() {
            bail!("unexpected status {} for {url}", resp.status());
        }

        let body = resp.text().await.context("failed to read response body")?;
        debug!(url, bytes = body.len(), "fetched page");
        Ok(body)
    }

    /// Rate-limit pause between requests, as configured in `crawl.rate_limit_ms`.
    pub async fn throttle(&self) {
        tokio::time::sleep(Duration::from_millis(self.cfg.rate_limit_ms)).await;
    }

    /// Checks whether `path` is allowed for our user agent according to the
    /// site's robots.txt. Fails open (allows) if robots.txt is unreachable
    /// or disabled in config — this is a best-effort courtesy check, not a
    /// security boundary.
    pub async fn is_allowed(&self, base_url: &str, path: &str) -> bool {
        if !self.cfg.respect_robots_txt {
            return true;
        }
        let robots_url = match reqwest::Url::parse(base_url).and_then(|u| u.join("/robots.txt")) {
            Ok(u) => u.to_string(),
            Err(_) => return true,
        };
        let body = match self.client.get(&robots_url).send().await {
            Ok(resp) if resp.status().is_success() => resp.text().await.unwrap_or_default(),
            _ => return true,
        };
        !is_disallowed(&body, path)
    }
}

/// Minimal robots.txt evaluation: looks at rules under `User-agent: *` and
/// checks whether any `Disallow` prefix matches `path`.
fn is_disallowed(robots_txt: &str, path: &str) -> bool {
    let mut in_wildcard_group = false;
    for line in robots_txt.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();

        match key.as_str() {
            "user-agent" => in_wildcard_group = value == "*",
            "disallow" if in_wildcard_group && !value.is_empty() && path.starts_with(value) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disallows_matching_prefix() {
        let robots = "User-agent: *\nDisallow: /private\n";
        assert!(is_disallowed(robots, "/private/data"));
        assert!(!is_disallowed(robots, "/public"));
    }

    #[test]
    fn ignores_rules_outside_wildcard_group() {
        let robots = "User-agent: SomeBot\nDisallow: /all\n";
        assert!(!is_disallowed(robots, "/all"));
    }
}
