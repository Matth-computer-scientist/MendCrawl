//! Headless-Chrome fallback for JavaScript-rendered pages. Gated behind the
//! `js-render` feature: the static `Fetcher` path stays fast and dependency-light
//! for the common case, and this is only invoked when static extraction fails
//! on a required field, on the assumption the content is client-rendered.

#[cfg(feature = "js-render")]
use anyhow::{Context, Result};
#[cfg(feature = "js-render")]
use chromiumoxide::browser::{Browser, BrowserConfig};
#[cfg(feature = "js-render")]
use futures::StreamExt;
#[cfg(feature = "js-render")]
use std::time::Duration;

/// Renders `url` in a headless Chrome instance and returns the resulting DOM
/// as HTML, after JavaScript has run. Requires a local Chrome/Chromium
/// install discoverable by `chromiumoxide`.
#[cfg(feature = "js-render")]
pub async fn render_with_headless_browser(url: &str, wait: Duration) -> Result<String> {
    let config = BrowserConfig::builder()
        .build()
        .map_err(|e| anyhow::anyhow!("failed to build browser config: {e}"))?;

    let (browser, mut handler) = Browser::launch(config)
        .await
        .context("failed to launch headless Chrome — is it installed and on PATH?")?;

    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });

    let page = browser
        .new_page(url)
        .await
        .with_context(|| format!("failed to open page {url}"))?;

    page.wait_for_navigation()
        .await
        .context("navigation did not complete")?;

    // Give client-side rendering a moment to settle after the initial
    // navigation event fires (React/Vue hydration, lazy content, etc.).
    tokio::time::sleep(wait).await;

    let html = page
        .content()
        .await
        .context("failed to read rendered page content")?;

    drop(browser);
    handler_task.abort();

    Ok(html)
}

/// Heuristic: does this static HTML look like an empty/near-empty JS shell
/// rather than real content? Used to decide whether the headless fallback is
/// worth trying at all, without hardcoding site-specific rules.
pub fn looks_like_js_shell(html: &str) -> bool {
    let document = scraper::Html::parse_document(html);
    let body_text_len: usize = document.root_element().text().map(|t| t.trim().len()).sum();
    body_text_len < 15
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_empty_js_shell() {
        let shell = r#"<html><head></head><body><div id="root"></div><script src="app.js"></script></body></html>"#;
        assert!(looks_like_js_shell(shell));
    }

    #[test]
    fn does_not_flag_real_content() {
        let real =
            r#"<html><body><h1>Widget Pro 3000</h1><span class="price">49.99</span></body></html>"#;
        assert!(!looks_like_js_shell(real));
    }
}
