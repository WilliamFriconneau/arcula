// SPDX-License-Identifier: AGPL-3.0-only
//! Markdown display for the web pages: a note body becomes safe HTML for
//! reading, or plain text for one-line previews.
//!
//! Safety rules, applied on the parser events before any HTML is written:
//! - raw HTML (blocks and inline tags) is shown as text, never interpreted;
//! - a link or image keeps its target only for `http`, `https`, `mailto`,
//!   `tel` or a relative address; any other scheme (`javascript:`, `data:`,
//!   `vbscript:`…) drops the link and keeps its text;
//! - an image becomes a link to its address with the alternative text, so a
//!   note never loads anything from elsewhere;
//! - heading attributes are not enabled, so no attribute can be injected.
//!
//! A single line break stays a line break: most notes are written as plain
//! text, one item per line, and must read the same as before.

use pulldown_cmark::{html, Event, Options, Parser, Tag, TagEnd};

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// True when a link target can be followed from the page.
fn safe_target(target: &str) -> bool {
    // Browsers ignore control characters and spaces inside a scheme, so they are
    // removed before the check ("java\tscript:" is still a script address).
    let cleaned: String = target
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let scheme_end = cleaned.find(':');
    let path_start = cleaned.find(['/', '?', '#']);
    match (scheme_end, path_start) {
        // No colon, or the colon comes after the path starts: a relative address.
        (None, _) => true,
        (Some(colon), Some(path)) if path < colon => true,
        (Some(colon), _) => matches!(&cleaned[..colon], "http" | "https" | "mailto" | "tel"),
    }
}

/// Safe HTML for a note body.
pub fn to_html(body: &str) -> String {
    let mut dropped_link = false;
    let events = Parser::new_ext(body, options()).filter_map(move |event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
        Event::SoftBreak => Some(Event::HardBreak),
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            if safe_target(&dest_url) {
                dropped_link = false;
                Some(Event::Start(Tag::Link { link_type, dest_url, title, id }))
            } else {
                dropped_link = true;
                None
            }
        }
        Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
            if safe_target(&dest_url) {
                dropped_link = false;
                Some(Event::Start(Tag::Link { link_type, dest_url, title, id }))
            } else {
                dropped_link = true;
                None
            }
        }
        Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
            if dropped_link {
                dropped_link = false;
                None
            } else {
                Some(Event::End(TagEnd::Link))
            }
        }
        other => Some(other),
    });
    let mut out = String::with_capacity(body.len() * 3 / 2);
    html::push_html(&mut out, events);
    out
}

/// The text of a note body without its Markdown syntax, on one line.
pub fn to_plain(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut push_space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    };
    for event in Parser::new_ext(body, options()) {
        match event {
            Event::Text(text) | Event::Code(text) => out.push_str(&text),
            Event::Html(raw) | Event::InlineHtml(raw) => out.push_str(&raw),
            Event::SoftBreak | Event::HardBreak | Event::Rule => push_space(&mut out),
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::TableCell
                | TagEnd::BlockQuote(_),
            ) => push_space(&mut out),
            _ => {}
        }
    }
    let flat: Vec<&str> = out.split_whitespace().collect();
    flat.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_lists_bold_and_links_are_rendered() {
        let html = to_html("## Titre\n\n- un\n- **deux**\n\n[site](https://exemple.org/page)");
        assert!(html.contains("<h2>Titre</h2>"), "{html}");
        assert!(html.contains("<ul>") && html.contains("<li>un</li>"), "{html}");
        assert!(html.contains("<strong>deux</strong>"), "{html}");
        assert!(html.contains("<a href=\"https://exemple.org/page\">site</a>"), "{html}");
    }

    #[test]
    fn single_line_breaks_stay_line_breaks() {
        let html = to_html("acheter du pain\nappeler le plombier");
        assert!(html.contains("acheter du pain<br />"), "{html}");
    }

    #[test]
    fn raw_html_is_escaped_not_interpreted() {
        for input in [
            "<script>alert(1)</script>",
            "texte <img src=x onerror=alert(1)> suite",
            "<div onclick=\"alert(1)\">bloc</div>",
            "<iframe src=\"https://exemple.org\"></iframe>",
            "<svg onload=alert(1)>",
            "`<b>` et <b>gras</b>",
        ] {
            let html = to_html(input);
            assert!(!html.contains("<script"), "{input} -> {html}");
            assert!(!html.contains("<img"), "{input} -> {html}");
            assert!(!html.contains("<div"), "{input} -> {html}");
            assert!(!html.contains("<iframe"), "{input} -> {html}");
            assert!(!html.contains("<svg"), "{input} -> {html}");
            assert!(!html.contains("<b>"), "{input} -> {html}");
            assert!(html.contains("&lt;"), "{input} -> {html}");
        }
    }

    #[test]
    fn dangerous_link_targets_are_dropped() {
        for input in [
            "[clic](javascript:alert(1))",
            "[clic](JavaScript:alert(1))",
            "[clic](<java\tscript:alert(1)>)",
            "[clic](data:text/html;base64,PHNjcmlwdD4=)",
            "[clic](vbscript:msgbox(1))",
            "![image](javascript:alert(1))",
            "<javascript:alert(1)>",
            "[clic][ref]\n\n[ref]: javascript:alert(1)",
        ] {
            let html = to_html(input);
            assert!(!html.contains("<a"), "{input} -> {html}");
            assert!(!html.to_ascii_lowercase().contains("href"), "{input} -> {html}");
        }
        // The text of a dropped link stays.
        assert!(to_html("[clic](javascript:alert(1))").contains("clic"));
    }

    #[test]
    fn attribute_breakouts_are_escaped() {
        let html = to_html("[x](https://exemple.org/\"onmouseover=\"alert(1) \"t\\\"itre\")");
        assert!(!html.contains("\"onmouseover"), "{html}");
        let html = to_html("[x](/page \"a\\\" onmouseover=\\\"alert(1)\")");
        assert!(!html.contains("\" onmouseover"), "{html}");
    }

    #[test]
    fn images_become_links_and_load_nothing() {
        let html = to_html("![une photo](https://exemple.org/photo.png)");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("<a href=\"https://exemple.org/photo.png\">une photo</a>"), "{html}");
    }

    #[test]
    fn safe_targets() {
        for ok in ["https://a.b", "http://a.b", "mailto:contact", "tel:+3300", "/app", "page", "#ancre", "?q=a:b", "a/b:c"] {
            assert!(safe_target(ok), "{ok}");
        }
        for bad in ["javascript:x", " javascript:x", "jav\nascript:x", "data:x", "file:///etc", "vbscript:x"] {
            assert!(!safe_target(bad), "{bad}");
        }
    }

    #[test]
    fn plain_text_drops_the_syntax() {
        let plain = to_plain("# Todo du projet\n\n- [ ] premier point\n- **second** point\n\n> citation\n\n1. un\n2. [lien](https://exemple.org)");
        assert_eq!(plain, "Todo du projet premier point second point citation un lien");
        assert!(!plain.contains('#') && !plain.contains("**") && !plain.contains("- "));
        assert_eq!(to_plain("ligne une\nligne deux"), "ligne une ligne deux");
        assert_eq!(to_plain("## Titre\n---\nsuite"), "Titre suite");
    }
}
