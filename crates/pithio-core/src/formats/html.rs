//! Web pages → main content as Markdown.
//!
//! The main content region of a page (its article, main or largest text block), with code blocks and table cells kept,
//! as Markdown.

use dom_query::Document;

pub fn main_content_markdown(html: &str, links: bool) -> Option<String> {
    let doc = Document::from(html);
    doc.select(
        "nav, [role=navigation], [role=banner], [role=contentinfo], body > footer, \
                script, style, noscript, template, svg, [hidden], [aria-hidden=true]",
    )
    .remove();
    if !links {
        doc.select("a[href]").remove_attr("href");
    }
    for selector in ["main, [role=main]", "article", "body"] {
        let region = doc.select(selector);
        let [node] = region.nodes() else { continue };
        let md = node.md(None);
        if md.trim().is_empty() {
            continue;
        }
        let title = doc.select_single("head title").text();
        let description = doc.select_single("head meta[name=description]").attr_or("content", "");
        let url = doc.select_single("head link[rel~=canonical]").attr_or("href", "");
        let mut meta = String::new();
        for (key, value) in [("title", title), ("description", description), ("url", url)] {
            if !value.trim().is_empty() {
                let quoted = serde_json::Value::String(value.trim().to_string());
                meta.push_str(&format!("{key}: {quoted}\n"));
            }
        }
        return Some(if meta.is_empty() { md.to_string() } else { format!("---\n{meta}---\n\n{md}") });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::main_content_markdown;

    #[test]
    fn documentation_keeps_code_cells_and_configured_links() {
        let html = r#"<html><head><title>Queue guide</title></head><body>
            <nav>site menu</nav><main><h1>Queue</h1>
            <pre><code>if ready:
    send("&lt;ok&gt;")</code></pre>
            <table><tr><th>Mode</th><th>Limit</th></tr><tr><td>Normal</td><td>73</td></tr></table>
            <p>See the <a href="https://example.org/queue">queue reference</a>.</p>
            <script>tracking_marker</script></main></body></html>"#;
        let text = main_content_markdown(html, false).unwrap();
        assert!(text.contains("Queue guide") && text.contains("# Queue"));
        assert!(text.contains("if ready:\n    send(\"<ok>\")"));
        assert!(text.lines().any(|l| l.contains("Normal") && l.split('|').any(|s| s.trim() == "73")));
        assert!(text.contains("queue reference") && !text.contains("https://example.org/queue"));
        assert!(!text.contains("site menu") && !text.contains("tracking_marker"));
        assert!(main_content_markdown(html, true).unwrap().contains("https://example.org/queue"));
    }

    #[test]
    fn keeps_sibling_articles_and_handles_pages_without_visible_content() {
        let html = "<main></main><article>First issue</article><article>Second issue</article>";
        let text = main_content_markdown(html, false).unwrap();
        assert!(text.contains("First issue") && text.contains("Second issue"));
        assert!(main_content_markdown("<title>Metadata alone</title><nav>Menu</nav>", false).is_none());
    }
}
