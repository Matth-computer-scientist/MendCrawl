use crate::config::{CrawlConfig, LoginConfig};
use anyhow::{bail, Context, Result};
use rand::Rng;
use reqwest::Client;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info, warn};

/// HTTP statuses treated as "this IP/UA got blocked" rather than an ordinary
/// transient failure: worth rotating proxy/UA before the next attempt
/// instead of just waiting and hammering the same identity again.
fn looks_blocked(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 403 | 429 | 503)
}

/// Thin wrapper around one `reqwest::Client` per configured proxy (or a
/// single direct client if `crawl.proxies` is empty), rotating between them
/// on every fetch and immediately on a blocked response. Cheap to clone:
/// each `reqwest::Client` is itself a handle around a shared connection
/// pool, and the rotation index is shared via `Arc`.
#[derive(Clone)]
pub struct Fetcher {
    clients: Arc<Vec<Client>>,
    next_client: Arc<AtomicUsize>,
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

        // A login session lives in one client's cookie jar, so `cookies` is
        // implied whenever `login` is configured, and — crucially — every
        // request has to go through the *same* client that performed the
        // login, or the session cookie simply isn't there. Proxy rotation
        // and a login session are fundamentally incompatible; login mode
        // wins and pins to a single identity.
        let cookies_enabled = cfg.cookies || cfg.login.is_some();

        let build_client = |proxy_url: Option<&str>| -> Result<Client> {
            let mut builder = Client::builder()
                .user_agent(cfg.user_agent.clone())
                .default_headers(headers.clone())
                .cookie_store(cookies_enabled);
            if let Some(proxy_url) = proxy_url {
                let proxy = reqwest::Proxy::all(proxy_url).with_context(|| {
                    format!("invalid proxy URL in crawl.proxies: '{proxy_url}'")
                })?;
                builder = builder.proxy(proxy);
            }
            Ok(builder.build()?)
        };

        let clients = if cfg.login.is_some() {
            if cfg.proxies.len() > 1 {
                warn!(
                    "crawl.login is set: pinning to a single proxy identity, ignoring the rest of crawl.proxies"
                );
            }
            vec![build_client(cfg.proxies.first().map(String::as_str))?]
        } else if cfg.proxies.is_empty() {
            vec![build_client(None)?]
        } else {
            cfg.proxies
                .iter()
                .map(|p| build_client(Some(p)))
                .collect::<Result<Vec<_>>>()?
        };

        Ok(Self {
            clients: Arc::new(clients),
            next_client: Arc::new(AtomicUsize::new(0)),
            cfg,
        })
    }

    /// Picks the next client round-robin (wrapping); with a single/no-proxy
    /// pool this is always the same client.
    fn pick_client(&self) -> &Client {
        let idx = self.next_client.fetch_add(1, Ordering::Relaxed) % self.clients.len();
        &self.clients[idx]
    }

    /// Picks a random `User-Agent` from `crawl.user_agents` if non-empty,
    /// falling back to the client's default (`crawl.user_agent`) otherwise.
    fn pick_user_agent(&self) -> Option<&str> {
        if self.cfg.user_agents.is_empty() {
            return None;
        }
        let idx = rand::thread_rng().gen_range(0..self.cfg.user_agents.len());
        Some(&self.cfg.user_agents[idx])
    }

    /// Fetches a URL as text, retrying failed requests with exponential
    /// backoff up to `crawl.max_retries` times. A blocked response
    /// (403/429/503) rotates to the next proxy/user-agent before the retry,
    /// on the theory that the current IP/identity is the problem, not the
    /// request itself.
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
        let client = self.pick_client();
        let mut req = client.get(url);
        if let Some(ua) = self.pick_user_agent() {
            req = req.header(reqwest::header::USER_AGENT, ua);
        }

        let resp = req
            .send()
            .await
            .with_context(|| format!("request to {url} failed"))?;

        if looks_blocked(resp.status()) {
            bail!(
                "request to {url} looks blocked (status {}) — will rotate proxy/UA on retry",
                resp.status()
            );
        }
        if !resp.status().is_success() {
            bail!("unexpected status {} for {url}", resp.status());
        }

        let body = resp.text().await.context("failed to read response body")?;
        debug!(url, bytes = body.len(), "fetched page");
        Ok(body)
    }

    /// Performs the one-shot form login described by `crawl.login`, if any,
    /// leaving the resulting session cookie in the pinned client so every
    /// subsequent `fetch` carries it automatically. Bails if the request
    /// fails outright, or if `success_indicator` is set and absent from the
    /// response — better to stop the run than silently crawl as a logged-out
    /// anonymous session.
    pub async fn login(&self, login: &LoginConfig) -> Result<()> {
        let mut resolved = std::collections::HashMap::new();
        for (key, value) in &login.fields {
            resolved.insert(key.clone(), resolve_login_field(value)?);
        }

        let client = &self.clients[0];
        let resp = client
            .post(&login.url)
            .form(&resolved)
            .send()
            .await
            .with_context(|| format!("login POST to {} failed", login.url))?;

        if !resp.status().is_success() {
            bail!(
                "login POST to {} returned status {}",
                login.url,
                resp.status()
            );
        }

        let body = resp
            .text()
            .await
            .context("failed to read login response body")?;
        if let Some(indicator) = &login.success_indicator {
            if !body.contains(indicator.as_str()) {
                bail!(
                    "login to {} did not look successful — expected response to contain '{indicator}'",
                    login.url
                );
            }
        }

        info!(url = %login.url, "logged in, session cookie will carry to subsequent requests");
        Ok(())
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
        let body = match self.pick_client().get(&robots_url).send().await {
            Ok(resp) if resp.status().is_success() => resp.text().await.unwrap_or_default(),
            _ => return true,
        };
        !is_disallowed(&body, path)
    }
}

/// Resolves one `crawl.login.fields` value: `env:VAR_NAME` is read from the
/// environment at run time (for credentials, so they never sit in the
/// config file); anything else is used literally.
fn resolve_login_field(value: &str) -> Result<String> {
    match value.strip_prefix("env:") {
        Some(var_name) => std::env::var(var_name)
            .with_context(|| format!("crawl.login field references env:{var_name}, but that environment variable is not set")),
        None => Ok(value.to_string()),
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
    fn resolves_literal_login_field() {
        assert_eq!(resolve_login_field("alice").unwrap(), "alice");
    }

    #[test]
    fn resolves_env_login_field() {
        std::env::set_var("MENDCRAWL_TEST_LOGIN_FIELD", "s3cret");
        assert_eq!(
            resolve_login_field("env:MENDCRAWL_TEST_LOGIN_FIELD").unwrap(),
            "s3cret"
        );
        std::env::remove_var("MENDCRAWL_TEST_LOGIN_FIELD");
    }

    #[test]
    fn missing_env_login_field_errors() {
        std::env::remove_var("MENDCRAWL_TEST_MISSING_LOGIN_FIELD");
        assert!(resolve_login_field("env:MENDCRAWL_TEST_MISSING_LOGIN_FIELD").is_err());
    }

    #[test]
    fn ignores_rules_outside_wildcard_group() {
        let robots = "User-agent: SomeBot\nDisallow: /all\n";
        assert!(!is_disallowed(robots, "/all"));
    }
}
