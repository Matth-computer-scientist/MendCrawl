use crate::config::DiscoveryConfig;
use scraper::{Html, Selector};

/// Extracts every `href` from elements matching `selector`, resolving
/// relative URLs against `base_url`. Invalid hrefs or an invalid selector
/// are skipped rather than failing the whole page.
fn extract_links(html: &str, base_url: &str, selector_str: &str) -> Vec<String> {
    let Ok(selector) = Selector::parse(selector_str) else {
        return Vec::new();
    };
    let Ok(base) = reqwest::Url::parse(base_url) else {
        return Vec::new();
    };
    let document = Html::parse_document(html);

    document
        .select(&selector)
        .filter_map(|el| el.value().attr("href"))
        .filter_map(|href| base.join(href).ok())
        .map(|url| url.to_string())
        .collect()
}

/// Finds every item-page link on a listing page, per
/// `discovery.item_link_selector`. Returns an empty list if that selector
/// isn't configured.
pub fn discover_item_links(html: &str, base_url: &str, discovery: &DiscoveryConfig) -> Vec<String> {
    match &discovery.item_link_selector {
        Some(selector) => extract_links(html, base_url, selector),
        None => Vec::new(),
    }
}

/// Finds the "next page" link on a listing page, per
/// `discovery.next_page_selector`. Returns `None` if not configured or not
/// found (typically the last page).
pub fn discover_next_page(
    html: &str,
    base_url: &str,
    discovery: &DiscoveryConfig,
) -> Option<String> {
    let selector = discovery.next_page_selector.as_ref()?;
    extract_links(html, base_url, selector).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discovery(item: Option<&str>, next: Option<&str>) -> DiscoveryConfig {
        DiscoveryConfig {
            item_link_selector: item.map(|s| s.to_string()),
            next_page_selector: next.map(|s| s.to_string()),
            max_pages: 10,
        }
    }

    #[test]
    fn finds_item_links_and_resolves_relative_urls() {
        let html = r#"
            <html><body>
                <a class="product-link" href="/products/1">P1</a>
                <a class="product-link" href="/products/2">P2</a>
                <a class="unrelated" href="/about">About</a>
            </body></html>
        "#;
        let cfg = discovery(Some("a.product-link"), None);
        let links = discover_item_links(html, "https://shop.test/category", &cfg);
        assert_eq!(
            links,
            vec![
                "https://shop.test/products/1",
                "https://shop.test/products/2"
            ]
        );
    }

    #[test]
    fn finds_next_page_link() {
        let html = r#"<html><body><a class="next" href="/category?page=2">Next</a></body></html>"#;
        let cfg = discovery(None, Some("a.next"));
        let next = discover_next_page(html, "https://shop.test/category?page=1", &cfg);
        assert_eq!(next.as_deref(), Some("https://shop.test/category?page=2"));
    }

    #[test]
    fn returns_none_when_no_next_page_present() {
        let html = r#"<html><body><p>last page</p></body></html>"#;
        let cfg = discovery(None, Some("a.next"));
        assert!(discover_next_page(html, "https://shop.test/category", &cfg).is_none());
    }
}
