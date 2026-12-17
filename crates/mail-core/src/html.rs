//! Making message HTML safe and presentable.
//!
//! Three independent layers protect the user: this sanitizer, a sandboxed frame without
//! scripts, and a Content-Security-Policy that decides whether anything may be loaded remotely.

use ammonia::{Builder, UrlRelative};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

/// Where the app serves parts of stored messages from.
pub const PART_ORIGIN: &str = "http://mail.localhost";

#[derive(Debug, Clone, PartialEq)]
pub struct Clean {
    pub html: String,
    /// Remote images or styles are present (and blocked unless allowed).
    pub has_remote: bool,
    /// The sender chose colours, so the message needs its own light background in dark mode.
    pub styled: bool,
}

/// Sanitizes a message body. `cid_base` is prefixed to content ids, e.g. `…/msg/12/cid/`.
pub fn sanitize(html: &str, cid_base: &str) -> Clean {
    let remote = Arc::new(AtomicBool::new(false));
    let styled = Arc::new(AtomicBool::new(false));
    let filter =
        AttrFilter { remote: remote.clone(), styled: styled.clone(), cid_base: cid_base.to_string() };
    let out = Builder::default()
        .rm_clean_content_tags(["style"])
        .add_clean_content_tags(["title", "noscript", "template", "object", "svg", "math"])
        .rm_tags(["map", "area"])
        .add_tags(["style", "font", "big", "section", "main"])
        .add_generic_attributes([
            "style", "class", "id", "dir", "align", "valign", "bgcolor", "background", "width", "height", "border",
            "color", "hspace", "vspace",
        ])
        .add_tag_attributes("font", ["face", "size", "color"])
        .add_tag_attributes("table", ["cellpadding", "cellspacing", "role"])
        .add_tag_attributes("td", ["nowrap", "colspan", "rowspan"])
        .add_tag_attributes("ol", ["start", "type"])
        .add_tag_attributes("ul", ["type"])
        .add_tag_attributes("blockquote", ["type"])
        .add_url_schemes(["cid", "data", "tel"])
        .url_relative(UrlRelative::Deny)
        .attribute_filter(move |element, attribute, value| filter.filter(element, attribute, value))
        .clean(html)
        .to_string();
    let css = style_blocks(&out);
    if css_is_remote(&css) {
        remote.store(true, Relaxed);
    }
    if css_is_styled(&css) {
        styled.store(true, Relaxed);
    }
    Clean { html: out, has_remote: remote.load(Relaxed), styled: styled.load(Relaxed) }
}

struct AttrFilter {
    remote: Arc<AtomicBool>,
    styled: Arc<AtomicBool>,
    cid_base: String,
}

fn has_prefix(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

impl AttrFilter {
    fn filter<'a>(&self, element: &str, attribute: &str, value: &'a str) -> Option<Cow<'a, str>> {
        let v = value.trim();
        match attribute {
            "src" | "background" => {
                if has_prefix(v, "cid:") {
                    let id = v[4..].trim_matches(['<', '>']);
                    return Some(format!("{}{}", self.cid_base, percent_encode(id)).into());
                }
                if has_prefix(v, "http:") || has_prefix(v, "https:") {
                    self.remote.store(true, Relaxed);
                    return Some(value.into());
                }
                has_prefix(v, "data:image/").then(|| value.into())
            }
            "href" => ["http:", "https:", "mailto:", "tel:"].iter().any(|s| has_prefix(v, s)).then(|| value.into()),
            "style" => {
                if css_is_remote(v) {
                    self.remote.store(true, Relaxed);
                }
                if css_is_styled(v) {
                    self.styled.store(true, Relaxed);
                }
                Some(value.into())
            }
            "bgcolor" => {
                self.styled.store(true, Relaxed);
                Some(value.into())
            }
            "color" if element == "font" => {
                self.styled.store(true, Relaxed);
                Some(value.into())
            }
            _ => Some(value.into()),
        }
    }
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn style_blocks(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(i) = rest.find("<style") {
        rest = &rest[i..];
        let end = rest.find("</style").unwrap_or(rest.len());
        out.push_str(&rest[..end]);
        rest = rest.get(end + 7..).unwrap_or("");
    }
    out
}

fn css_is_remote(css: &str) -> bool {
    let c = css.to_ascii_lowercase();
    (c.contains("url(") || c.contains("@import")) && c.contains("//")
}

fn css_is_styled(css: &str) -> bool {
    const DEFAULTS: &[&str] = &["inherit", "initial", "black", "#000", "rgb(0, 0, 0)", "rgb(0,0,0)", "windowtext"];
    let c = css.to_ascii_lowercase();
    c.contains("background")
        || c.match_indices("color").any(|(i, _)| {
            // "color:" but not "border-color:", and not a plain black that means "default".
            let is_property = !c[..i].ends_with('-');
            let Some(value) = c[i + 5..].trim_start().strip_prefix(':') else { return false };
            let value = value.trim_start();
            is_property && !DEFAULTS.iter().any(|d| value.starts_with(d))
        })
}

/// Plain text to HTML: escapes, makes links clickable and turns `>` levels into quotes.
pub fn text_to_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut depth = 0usize;
    let mut finder = linkify::LinkFinder::new();
    finder.kinds(&[linkify::LinkKind::Url, linkify::LinkKind::Email]);
    for line in text.lines() {
        let mut rest = line;
        let mut d = 0;
        while let Some(r) = rest.strip_prefix('>') {
            d += 1;
            rest = r.strip_prefix(' ').unwrap_or(r);
        }
        while depth < d {
            out.push_str("<blockquote type=\"cite\">");
            depth += 1;
        }
        while depth > d {
            out.push_str("</blockquote>");
            depth -= 1;
        }
        for span in finder.spans(rest) {
            let t = html_escape::encode_quoted_attribute(span.as_str());
            match span.kind() {
                Some(linkify::LinkKind::Url) => out.push_str(&format!("<a href=\"{t}\">{t}</a>")),
                Some(linkify::LinkKind::Email) => out.push_str(&format!("<a href=\"mailto:{t}\">{t}</a>")),
                _ => out.push_str(&t),
            }
        }
        out.push_str("<br>");
    }
    for _ in 0..depth {
        out.push_str("</blockquote>");
    }
    format!("<div class=\"plain-text\">{out}</div>")
}

/// A single pass over the markup; good enough for previews, search and text alternatives.
pub fn html_to_text(html: &str) -> String {
    let len = html.len();
    let mut out = String::with_capacity(len / 2);
    let mut i = 0;
    while i < len {
        if html.as_bytes()[i] != b'<' {
            let end = html[i..].find('<').map_or(len, |e| i + e);
            for c in html_escape::decode_html_entities(&html[i..end]).chars() {
                if !c.is_whitespace() {
                    out.push(c);
                } else if !out.is_empty() && !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }
            }
            i = end;
            continue;
        }
        if html[i..].starts_with("<!--") {
            i = html[i..].find("-->").map_or(len, |e| i + e + 3);
            continue;
        }
        let end = html[i..].find('>').map_or(len, |e| i + e + 1);
        let tag = html[i + 1..end].trim_end_matches('>');
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        i = end;
        match name.as_str() {
            "style" | "script" | "head" | "title" | "template" if !closing => {
                let close = format!("</{name}");
                i = find_ci(&html[i..], &close).map_or(len, |e| i + e);
            }
            "br" => {
                out.truncate(out.trim_end_matches(' ').len());
                out.push('\n');
            }
            "p" | "div" | "tr" | "table" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "blockquote"
            | "pre" | "hr" => end_line(&mut out),
            "li" if !closing => {
                end_line(&mut out);
                out.push_str("• ");
            }
            "td" | "th" if closing && !out.ends_with([' ', '\n']) => out.push(' '),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn end_line(out: &mut String) {
    out.truncate(out.trim_end_matches(' ').len());
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let n = needle.as_bytes();
    hay.as_bytes().windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(h: &str) -> Clean {
        sanitize(h, "http://mail.localhost/msg/1/cid/")
    }

    #[test]
    fn removes_everything_active() {
        let c = clean(
            r#"<script>alert(1)</script><p onclick="x()">Hi</p><iframe src="https://x"></iframe>
               <form action="https://x"><input name=a></form><a href="javascript:alert(1)">l</a>
               <img src=x onerror=alert(1)><object data=x></object><svg onload=alert(1)></svg>
               <meta http-equiv=refresh content="0;url=https://x"><base href="https://x"><link rel=stylesheet href="https://x">"#,
        );
        for bad in ["script", "onclick", "iframe", "form", "input", "onerror", "object", "svg", "meta", "base", "<link"] {
            assert!(!c.html.contains(bad), "{bad} survived: {}", c.html);
        }
        assert!(c.html.contains("<p>Hi</p>"));
    }

    #[test]
    fn keeps_presentation() {
        let c = clean(
            r##"<style>.a{color:red}</style><table bgcolor="#eee" cellpadding="4"><tr><td class="a" style="padding:3px">x</td></tr></table>"##,
        );
        assert!(c.html.contains("<style>.a{color:red}</style>"));
        assert!(c.html.contains("bgcolor=\"#eee\"") && c.html.contains("padding:3px"));
        assert!(c.styled && !c.has_remote);
    }

    #[test]
    fn style_blocks_cannot_smuggle_markup() {
        assert!(!clean("<style></style><img src=x onerror=alert(1)></style>").html.contains("onerror"));
        assert!(!clean("<style><!--</style><script>alert(1)</script>--></style>").html.contains("<script"));
    }

    #[test]
    fn detects_remote_content() {
        assert!(clean(r#"<img src="https://t.example/p.gif">"#).has_remote);
        assert!(clean(r#"<div style="background:url(https://t.example/b.png)">x</div>"#).has_remote);
        assert!(clean("<style>@import '//evil.example/x.css';</style><p>x</p>").has_remote);
        assert!(!clean(r#"<a href="https://example.com">just a link</a>"#).has_remote);
        assert!(!clean(r#"<img src="data:image/png;base64,AAAA">"#).has_remote);
    }

    #[test]
    fn rewrites_inline_images() {
        let c = clean(r#"<img src="cid:logo@x y">"#);
        assert!(c.html.contains("http://mail.localhost/msg/1/cid/logo%40x%20y"), "{}", c.html);
        assert!(!c.has_remote);
        assert_eq!(percent_decode("logo%40x%20y%zz%4"), "logo@x y%zz%4");
    }

    #[test]
    fn data_urls_only_for_images() {
        assert!(!clean(r#"<a href="data:text/html,<script>">x</a>"#).html.contains("data:"));
        assert!(!clean(r#"<img src="data:text/html,x">"#).html.contains("data:"));
    }

    #[test]
    fn default_text_colours_do_not_count_as_styling() {
        assert!(!clean(r#"<p style="color:#000000">x</p>"#).styled);
        assert!(!clean(r#"<p style="border-color:red">x</p>"#).styled);
        assert!(clean(r#"<p style="color: #1f497d">x</p>"#).styled);
    }

    #[test]
    fn plain_text_is_linked_and_quoted() {
        let h = text_to_html("See https://a.example/?x=1&y=2 <b>\n> old\n>> older\nbye me@x.com");
        assert!(h.contains(r#"<a href="https://a.example/?x=1&amp;y=2">"#), "{h}");
        assert!(h.contains("&lt;b&gt;"));
        assert!(
            h.contains(r#"<blockquote type="cite">old<br><blockquote type="cite">older<br></blockquote></blockquote>bye"#),
            "{h}"
        );
        assert!(h.contains("mailto:me@x.com"));
        assert_eq!(text_to_html("> a").matches("</blockquote>").count(), 1);
    }

    #[test]
    fn html_becomes_readable_text() {
        let t = html_to_text("<head><title>T</title><style>p{}</style></head><p>Hello&nbsp;<b>W&ouml;rld</b></p><!-- no --><div>a<br>b</div><ul><li>one<li>two</ul><table><tr><td>x</td><td>y</td></tr></table>");
        assert_eq!(t, "Hello Wörld\na\nb\n• one\n• two\nx y");
        assert_eq!(html_to_text("<STYLE>x</STYLE>a"), "a");
        assert_eq!(html_to_text("<p"), "");
        assert_eq!(html_to_text("çok <i>güzel</i>"), "çok güzel");
    }
}
