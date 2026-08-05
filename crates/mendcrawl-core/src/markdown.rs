//! Minimal HTML-to-Markdown conversion for the `output.format: markdown`
//! sink — the same idea competitors ship as "clean page content for LLM
//! consumption," without pulling in a dedicated conversion crate. Not a
//! general-purpose HTML renderer: it covers the tags that matter for
//! readable page content (headings, paragraphs, links, lists, emphasis,
//! images) and falls back to plain text for everything else, while
//! dropping non-content elements (`script`, `style`, `nav`, `header`,
//! `footer`, `noscript`) entirely.

use scraper::{ElementRef, Html, Node};

const SKIP_TAGS: &[&str] = &["script", "style", "nav", "header", "footer", "noscript"];

/// Converts a full HTML page into a Markdown string.
pub fn html_to_markdown(html: &str) -> String {
    let document = Html::parse_document(html);
    let mut out = String::new();
    for child in document.root_element().children() {
        render_node(child, &mut out);
    }
    collapse_blank_lines(&out)
}

fn render_node(node: ego_tree::NodeRef<'_, Node>, out: &mut String) {
    match node.value() {
        Node::Text(text) => {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push_str(trimmed);
                out.push(' ');
            }
        }
        Node::Element(el) => {
            let tag = el.name();
            if SKIP_TAGS.contains(&tag) {
                return;
            }
            let Some(element_ref) = ElementRef::wrap(node) else {
                return;
            };

            match tag {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = tag[1..].parse::<usize>().unwrap_or(1);
                    out.push_str(&"#".repeat(level));
                    out.push(' ');
                    push_inline_children(element_ref, out);
                    out.push_str("\n\n");
                }
                "p" | "div" | "section" | "article" => {
                    let before = out.len();
                    push_inline_children(element_ref, out);
                    if out.len() > before {
                        out.push_str("\n\n");
                    }
                }
                "br" => out.push('\n'),
                "hr" => out.push_str("\n---\n\n"),
                "li" => {
                    out.push_str("- ");
                    push_inline_children(element_ref, out);
                    out.push('\n');
                }
                "ul" | "ol" => {
                    for child in element_ref.children() {
                        render_node(child, out);
                    }
                    out.push('\n');
                }
                "a" => {
                    let href = element_ref.value().attr("href").unwrap_or("");
                    let text = element_ref
                        .text()
                        .collect::<Vec<_>>()
                        .join("")
                        .trim()
                        .to_string();
                    if href.is_empty() || text.is_empty() {
                        out.push_str(&text);
                    } else {
                        out.push_str(&format!("[{text}]({href})"));
                    }
                    out.push(' ');
                }
                "img" => {
                    let alt = element_ref.value().attr("alt").unwrap_or("");
                    let src = element_ref.value().attr("src").unwrap_or("");
                    if !src.is_empty() {
                        out.push_str(&format!("![{alt}]({src}) "));
                    }
                }
                "strong" | "b" => {
                    out.push_str("**");
                    push_inline_children(element_ref, out);
                    out.push_str("** ");
                }
                "em" | "i" => {
                    out.push('*');
                    push_inline_children(element_ref, out);
                    out.push_str("* ");
                }
                "code" => {
                    out.push('`');
                    push_inline_children(element_ref, out);
                    out.push_str("` ");
                }
                _ => {
                    for child in element_ref.children() {
                        render_node(child, out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn push_inline_children(element: ElementRef<'_>, out: &mut String) {
    for child in element.children() {
        render_node(child, out);
    }
}

/// Collapses runs of 3+ blank lines down to 2, and trims trailing whitespace
/// on each line — the naive per-tag concatenation above tends to leave a lot
/// of it.
fn collapse_blank_lines(raw: &str) -> String {
    let mut out = String::new();
    let mut blank_run = 0;
    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    out.trim().to_string() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_heading_and_paragraph() {
        let html = "<html><body><h1>Title</h1><p>Hello world.</p></body></html>";
        let md = html_to_markdown(html);
        assert!(md.contains("# Title"));
        assert!(md.contains("Hello world."));
    }

    #[test]
    fn converts_link() {
        let html = r#"<html><body><a href="https://example.com">Example</a></body></html>"#;
        let md = html_to_markdown(html);
        assert!(md.contains("[Example](https://example.com)"));
    }

    #[test]
    fn drops_script_and_style() {
        let html = "<html><body><script>evil()</script><style>.x{}</style><p>Real content</p></body></html>";
        let md = html_to_markdown(html);
        assert!(!md.contains("evil()"));
        assert!(!md.contains(".x{}"));
        assert!(md.contains("Real content"));
    }

    #[test]
    fn converts_list_items() {
        let html = "<html><body><ul><li>One</li><li>Two</li></ul></body></html>";
        let md = html_to_markdown(html);
        assert!(md.contains("- One"));
        assert!(md.contains("- Two"));
    }
}
