//! HTML-to-Markdown conversion and safeguards for rich clipboard paste.
//!
//! Converts clipboard HTML (`public.html` / `CF_HTML` / `text/html`) to CommonMark/GFM
//! via [`htmd`], while falling back to plain text when the HTML is oversized,
//! purely styled `<span>`/`<div>` markup (e.g. VS Code / terminal copies), or
//! produces no meaningful formatting difference from the plain-text flavour.

use std::sync::LazyLock;

use htmd::element_handler::{Context, ContextKind, Element, Handlers};
use htmd::node::Node;
use htmd::options::{
    BrStyle, BulletListMarker, CodeBlockFence, CodeBlockStyle, HeadingStyle, HrStyle, LinkStyle,
    Options, TranslationMode,
};
use htmd::{HtmlToMarkdown, HtmlToMarkdownBuilder};

use crate::clipboard_html::MAX_HTML_BYTES;

static CONVERTER: LazyLock<HtmlToMarkdown> = LazyLock::new(build_converter);

fn build_converter() -> HtmlToMarkdown {
    let options = Options {
        heading_style: HeadingStyle::Atx,
        hr_style: HrStyle::Dashes,
        br_style: BrStyle::TwoSpaces,
        link_style: LinkStyle::Inlined,
        code_block_style: CodeBlockStyle::Fenced,
        code_block_fence: CodeBlockFence::Backticks,
        bullet_list_marker: BulletListMarker::Dash,
        ul_bullet_spacing: 1,
        ol_number_spacing: 1,
        pad_table_cells: true,
        bare_pre_as_code_block: true,
        translation_mode: TranslationMode::Pure,
        ..Options::default()
    };

    HtmlToMarkdownBuilder::new()
        .options(options)
        .scripting_enabled(true)
        .skip_tags(vec!["script", "style", "meta", "noscript", "title", "link"])
        .add_handler(
            vec!["del", "s", "strike"],
            |handlers: &dyn Handlers, element: &Element| {
                let content = handlers.walk_children_content(
                    element.node,
                    Context {
                        kind: ContextKind::Inline,
                        ..element.context
                    },
                );
                let trimmed = content.trim();
                if trimmed.is_empty() {
                    return Some(content.into());
                }
                let lead_len = content.len() - content.trim_start().len();
                let trail_start = content.trim_end().len();
                let leading = &content[..lead_len];
                let trailing = &content[trail_start..];
                Some(format!("{leading}~~{trimmed}~~{trailing}").into())
            },
        )
        .add_handler(vec!["a"], |handlers: &dyn Handlers, element: &Element| {
            let href = element.node.attr("href");
            if href.as_deref().is_some_and(is_unsafe_url) {
                let content = handlers.walk_children_content(
                    element.node,
                    Context {
                        kind: ContextKind::Inline,
                        ..element.context
                    },
                );
                return Some(content.into());
            }
            handlers.fallback(element)
        })
        .add_handler(vec!["img"], |handlers: &dyn Handlers, element: &Element| {
            let src = element.node.attr("src");
            if src.as_deref().is_none_or(is_unsafe_url) {
                return None;
            }
            handlers.fallback(element)
        })
        .build()
}

/// Returns `true` if `url` uses a dangerous or embedded scheme (`javascript:`,
/// `data:`, `vbscript:`), ignoring ASCII whitespace and control characters.
fn is_unsafe_url(url: &str) -> bool {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect();
    let lower = cleaned.to_ascii_lowercase();
    lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("vbscript:")
}

/// Converts clipboard HTML to normalized Markdown, or returns `None` if the
/// input is empty, exceeds [`MAX_HTML_BYTES`], or yields no content.
#[allow(dead_code)] // Public conversion helper; editor paste uses `convert_if_rich`.
pub fn html_to_markdown(html: &str) -> Option<String> {
    if html.len() > MAX_HTML_BYTES || html.trim().is_empty() {
        return None;
    }
    let converter = &*CONVERTER;
    let tree = converter.html_to_tree(html).ok()?;
    let raw_md = converter.convert(&tree).ok()?;
    post_process(&raw_md)
}

/// Pure decision predicate: whether clipboard `html` should be pasted as
/// converted Markdown rather than using the `plain`-text clipboard flavour.
///
/// Uses HTML only when:
/// - `html.len() <= MAX_HTML_BYTES`,
/// - the DOM contains at least one structural HTML tag (excluding `script`,
///   `style`, `meta`, etc.), and
/// - converting to Markdown produces text differing from `plain` beyond
///   whitespace.
#[allow(dead_code)] // Public predicate; `convert_if_rich` shares its exact logic.
pub fn should_use_html(html: &str, plain: &str) -> bool {
    convert_if_rich(html, plain).is_some()
}

/// Single-pass helper used by the editor paste path: returns converted Markdown
/// if [`should_use_html`] holds, otherwise `None` so the caller uses plain text.
pub fn convert_if_rich(html: &str, plain: &str) -> Option<String> {
    if html.len() > MAX_HTML_BYTES || html.trim().is_empty() {
        return None;
    }
    let converter = &*CONVERTER;
    let tree = converter.html_to_tree(html).ok()?;
    if !has_structural_tag(&tree.root()) {
        return None;
    }
    let raw_md = converter.convert(&tree).ok()?;
    let md = post_process(&raw_md)?;
    if eq_ignoring_whitespace(&md, plain) {
        return None;
    }
    Some(md)
}

fn has_structural_tag(node: &Node<'_>) -> bool {
    if let Some(tag) = node.tag_name() {
        if matches!(
            tag,
            "script" | "style" | "meta" | "noscript" | "title" | "link"
        ) {
            return false;
        }
        let structural = match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "ul" | "ol" | "li" | "table"
            | "strong" | "b" | "em" | "i" | "pre" | "blockquote" | "hr" | "del" | "s"
            | "strike" => true,
            "a" => node
                .attr("href")
                .is_some_and(|v| !v.trim().is_empty() && !is_unsafe_url(&v)),
            "img" => node
                .attr("src")
                .is_some_and(|v| !v.trim().is_empty() && !is_unsafe_url(&v)),
            _ => false,
        };
        if structural {
            return true;
        }
    }
    node.children()
        .iter()
        .any(|child| has_structural_tag(&child))
}

fn eq_ignoring_whitespace(a: &str, b: &str) -> bool {
    a.chars()
        .filter(|c| !c.is_whitespace())
        .eq(b.chars().filter(|c| !c.is_whitespace()))
}

/// Normalises CRLF/CR to LF, collapses 3+ consecutive newlines to 2, and trims
/// leading and trailing blank lines.
fn post_process(md: &str) -> Option<String> {
    let normalized = normalise_line_endings(md);
    let collapsed = collapse_blank_runs(&normalized);
    let lines: Vec<&str> = collapsed.split('\n').collect();
    let start = lines.iter().position(|l| !l.trim().is_empty())?;
    let end = lines.iter().rposition(|l| !l.trim().is_empty())?;
    let out = lines[start..=end].join("\n");
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn normalise_line_endings(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn collapse_blank_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut nl_run = 0usize;
    for ch in s.chars() {
        if ch == '\n' {
            nl_run += 1;
            if nl_run <= 2 {
                out.push('\n');
            }
        } else {
            nl_run = 0;
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_realistic_web_article_to_markdown() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8">
  <title>Ignored Title</title>
  <style>body { color: red; }</style>
  <script>console.log("xss");</script>
</head>
<body>
  <h1>Article Heading</h1>
  <h2>Subheading &amp; Entities</h2>
  <p>Intro with <strong>bold</strong>, <em>italic</em>, <del>struck</del>, <code>inline()</code>, and a <a href="https://example.com/docs">link</a>.</p>
  <p>Image: <img src="https://example.com/pic.png" alt="Diagram"></p>
  <blockquote>
    <p>Quoted wisdom from &ldquo;someone&rdquo; &lt;dev@example.com&gt;.</p>
  </blockquote>
  <ul>
    <li>Top bullet
      <ul>
        <li>Nested bullet</li>
      </ul>
    </li>
    <li>Second bullet</li>
  </ul>
  <ol>
    <li>First step</li>
    <li>Second step</li>
  </ol>
  <pre><code class="language-rust">fn main() {
    println!("hello");
}</code></pre>
  <table>
    <thead>
      <tr><th>Col A</th><th>Col B</th></tr>
    </thead>
    <tbody>
      <tr><td>1</td><td>2</td></tr>
    </tbody>
  </table>
  <hr>
  <p>ภาษาไทย ทดสอบ UTF-8 🎉</p>
</body>
</html>"#;

        let md = html_to_markdown(html).expect("article converts");
        assert!(md.contains("# Article Heading"), "missing h1: {md}");
        assert!(
            md.contains("## Subheading") && md.contains("Entities"),
            "missing h2/entities: {md}"
        );
        assert!(md.contains("**bold**"), "missing bold: {md}");
        assert!(md.contains("*italic*"), "missing italic: {md}");
        assert!(md.contains("~~struck~~"), "missing strike: {md}");
        assert!(md.contains("`inline()`"), "missing inline code: {md}");
        assert!(
            md.contains("[link](https://example.com/docs)"),
            "missing link: {md}"
        );
        assert!(
            md.contains("![Diagram](https://example.com/pic.png)"),
            "missing img: {md}"
        );
        assert!(md.contains("> Quoted wisdom"), "missing blockquote: {md}");
        assert!(md.contains("- Top bullet"), "missing dash bullet: {md}");
        assert!(md.contains("  - Nested bullet"), "missing nested ul: {md}");
        assert!(md.contains("1. First step"), "missing ol: {md}");
        assert!(
            md.contains("```rust\nfn main() {\n    println!(\"hello\");\n}\n```"),
            "missing fenced code block: {md}"
        );
        assert!(md.contains("| Col A | Col B |"), "missing GFM table: {md}");
        assert!(md.contains("| 1     | 2     |"), "missing table row: {md}");
        assert!(
            md.contains("ภาษาไทย ทดสอบ UTF-8 🎉"),
            "missing Thai/UTF-8: {md}"
        );
        assert!(!md.contains("console.log"), "script leaked: {md}");
        assert!(!md.contains("color: red"), "style leaked: {md}");
        assert!(!md.contains("Ignored Title"), "title leaked: {md}");
        assert!(!md.contains("\n\n\n"), "3+ newlines not collapsed: {md}");
        assert!(!md.starts_with('\n') && !md.ends_with('\n'));
    }

    #[test]
    fn headerless_html_table_falls_back_to_plain_text_rows() {
        let html =
            "<table><tr><td>Alpha</td><td>Beta</td></tr><tr><td>1</td><td>2</td></tr></table>";
        let md = html_to_markdown(html).expect("table converts");
        assert!(md.contains("Alpha"));
        assert!(md.contains("Beta"));
        assert!(md.contains("1"));
        assert!(md.contains("2"));
    }

    #[test]
    fn bare_pre_converts_to_fenced_code_block() {
        let html = "<pre>let x = 1;\nlet y = 2;</pre>";
        let md = html_to_markdown(html).expect("pre converts");
        assert_eq!(md, "```\nlet x = 1;\nlet y = 2;\n```");
    }

    #[test]
    fn strike_tags_convert_and_preserve_outer_whitespace() {
        let html = "<p>keep<s> old </s>text and <strike>gone</strike></p>";
        let md = html_to_markdown(html).expect("strike converts");
        assert_eq!(md, "keep ~~old~~ text and ~~gone~~");
    }

    #[test]
    fn drops_javascript_and_data_urls_and_script_style_meta() {
        let html = r#"
            <meta charset="utf-8">
            <script>alert('xss')</script>
            <style>.x { display: none; }</style>
            <p>Click <a href="javascript:alert(1)">here</a> or <a href="  JaVa&#9;ScRiPt:void(0)">there</a>.</p>
            <p>Data link <a href="data:text/html,<h1>hi</h1>">open</a>.</p>
            <p>Img <img src="data:image/png;base64,iVBORw0KGgo=" alt="secret"> and <img src="javascript:evil()" alt="bad">.</p>
        "#;
        let md = html_to_markdown(html).expect("sanitized converts");
        assert!(!md.contains("javascript:"));
        assert!(!md.contains("data:"));
        assert!(!md.contains("alert"));
        assert!(!md.contains("display: none"));
        assert!(!md.contains("secret"));
        assert!(md.contains("Click here or there."));
        assert!(md.contains("Data link open."));
    }

    #[test]
    fn post_process_normalises_crlf_and_blank_lines() {
        let out = post_process("\r\n  \r\n# Title\r\n\r\n\r\n\r\nBody\r\n\t\r\n");
        assert_eq!(out.as_deref(), Some("# Title\n\nBody"));
        assert_eq!(post_process("   \r\n\t  "), None);
    }

    #[test]
    fn should_use_html_rejects_vscode_span_soup() {
        let vscode_html = r#"<div style="color: #d4d4d4; background-color: #1e1e1e; font-family: Menlo, monospace; font-size: 13px; line-height: 18px; white-space: pre;"><div><span style="color: #569cd6;">fn</span><span style="color: #d4d4d4;"> </span><span style="color: #dcdcaa;">main</span><span style="color: #d4d4d4;">() {}</span></div></div>"#;
        assert!(!should_use_html(vscode_html, "fn main() {}"));
    }

    #[test]
    fn should_use_html_rejects_plain_paragraph_matching_plain_text() {
        assert!(!should_use_html("<p>Hello world</p>", "Hello world"));
        assert!(!should_use_html(
            "<p>Line one</p><p>Line two</p>",
            "Line one\nLine two"
        ));
    }

    #[test]
    fn should_use_html_accepts_formatted_html() {
        assert!(should_use_html(
            "<p>Hello <strong>world</strong></p>",
            "Hello world"
        ));
        assert!(should_use_html("<h1>Title</h1><p>Body</p>", "Title\nBody"));
        assert!(should_use_html(
            "<ul><li>one</li><li>two</li></ul>",
            "one\ntwo"
        ));
        assert!(should_use_html(
            "<a href=\"https://example.com\">Docs</a>",
            "Docs"
        ));
        assert!(should_use_html(
            "<img src=\"https://example.com/a.png\" alt=\"pic\">",
            ""
        ));
    }

    #[test]
    fn should_use_html_ignores_structural_tags_inside_script_or_unsafe_links() {
        assert!(!should_use_html(
            "<script><p><b>fake</b></p></script><div>plain</div>",
            "plain"
        ));
        assert!(!should_use_html(
            "<a href=\"javascript:alert(1)\">click</a>",
            "click"
        ));
        assert!(!should_use_html(
            "<img src=\"data:image/png;base64,AAA\" alt=\"x\">",
            ""
        ));
    }

    #[test]
    fn caps_oversized_html_at_one_megabyte() {
        let over = format!("<p><b>{}</b></p>", "a".repeat(MAX_HTML_BYTES));
        assert!(over.len() > MAX_HTML_BYTES);
        assert_eq!(html_to_markdown(&over), None);
        assert!(!should_use_html(&over, "aaa"));
    }

    #[test]
    fn never_panics_on_malformed_truncated_or_garbage_html() {
        let deep_open = "<div>".repeat(500);
        let samples = [
            "",
            "   \n\t ",
            "<<<>>><<>>",
            "<h1>Unclosed <strong>bold <em>italic <a href=\"https://x.y",
            "<table<tr<td<p<ul><li>broken",
            "<script>unterminated",
            "<!-- unclosed comment <p><b>",
            "\u{0000}\u{FFFD}<p>\u{0007}weird</p>",
            "just plain text without tags",
            deep_open.as_str(),
        ];
        for sample in samples {
            let _ = html_to_markdown(sample);
            let _ = should_use_html(sample, "plain");
        }
    }
}
