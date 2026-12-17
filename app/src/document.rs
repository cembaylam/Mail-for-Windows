//! Builds the page a message is shown in and serves pictures from stored messages.

use crate::commands::App;
use mail_core::html::{percent_decode, sanitize, text_to_html, PART_ORIGIN};
use mail_core::mime::{self, Body};
use mail_core::model::Attachment;
use serde::Serialize;
use tauri::http::{Response, StatusCode};
use tauri::{AppHandle, Manager};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub id: i64,
    pub html: String,
    pub attachments: Vec<Attachment>,
    /// Pictures are waiting on the internet and were not loaded.
    pub blocked: bool,
}

const BASE: &str = r#"
@font-face { font-family: Inter; src: url(http://tauri.localhost/fonts/InterVariable.woff2) format("woff2"); font-weight: 100 900; }
html { overflow: hidden; }
body { margin: 0; padding: 2px 0 6px; font: 14px/1.5 Inter, "Segoe UI Variable Text", "Segoe UI", sans-serif; letter-spacing: -0.006em;
  color: #1d1d1f; overflow-wrap: break-word; -webkit-font-smoothing: antialiased; }
a { color: #0a6cff; }
img { max-width: 100%; }
img:not([height]), img[style*="max-width"] { height: auto; }
pre, .plain-text { white-space: pre-wrap; font-family: inherit; }
blockquote[type=cite] { margin: 6px 0 6px 0; padding: 0 0 0 12px; border-left: 2px solid #5b6cf0; color: #5b6cf0; }
blockquote[type=cite] blockquote[type=cite] { border-color: #2f9e62; color: #2f9e62; }
blockquote[type=cite] blockquote[type=cite] blockquote[type=cite] { border-color: #c2513f; color: #c2513f; }
table { max-width: 100%; }
"#;

/// Messages without colours of their own follow the app into dark mode.
const DARK: &str = r#"
@media (prefers-color-scheme: dark) {
  body { color: #e8e8ea; } a { color: #58a6ff; }
  blockquote[type=cite] { border-color: #8f9bff; color: #a3adff; }
  blockquote[type=cite] blockquote[type=cite] { border-color: #5fce93; color: #7bdba8; }
}
"#;

/// Coloured messages were designed for white paper, so that is what they get.
const PAPER: &str = r#"
:root { color-scheme: light; }
@media (prefers-color-scheme: dark) { html { background: #fff; border-radius: 10px; } body { padding: 14px 16px; } }
"#;

pub fn build(id: i64, raw: &[u8], allow_remote: bool) -> Opened {
    let Some(m) = mime::parse(raw) else {
        let html = page("<p>This message cannot be displayed.</p>", false, false);
        return Opened { id, html, attachments: vec![], blocked: false };
    };
    let (html, has_remote, styled) = match mime::body(&m) {
        Body::Html(h) => {
            let c = sanitize(&h, &format!("{PART_ORIGIN}/msg/{id}/cid/"));
            (c.html, c.has_remote, c.styled)
        }
        Body::Text(t) => (text_to_html(t.trim_end()), false, false),
    };
    Opened {
        id,
        html: page(&html, styled, allow_remote),
        attachments: mime::attachments_of(&m),
        blocked: has_remote && !allow_remote,
    }
}

fn page(body: &str, styled: bool, allow_remote: bool) -> String {
    let remote = if allow_remote { " https: http:" } else { "" };
    let extra = if styled { PAPER } else { DARK };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
         img-src {PART_ORIGIN} data:{remote}; style-src 'unsafe-inline'; font-src http://tauri.localhost\">\
         <meta name=\"referrer\" content=\"no-referrer\"><style>{BASE}{extra}</style></head><body>{body}</body></html>"
    )
}

/// `/msg/<id>/cid/<content id>`, `/msg/<id>/part/<index>` and `/file/<draft file id>`.
pub fn serve(app: &AppHandle, path: &str) -> Response<Vec<u8>> {
    let found = app.try_state::<App>().and_then(|s| {
        let store = &s.engine.store;
        let mut seg = path.trim_start_matches('/').splitn(4, '/');
        match (seg.next()?, seg.next()?.parse::<i64>().ok()?, seg.next(), seg.next()) {
            ("msg", id, Some("cid"), Some(cid)) => {
                mime::part_by_cid(&store.body(id).ok()??, &percent_decode(cid)).map(|p| (p.mime, p.data))
            }
            ("msg", id, Some("part"), Some(n)) => {
                mime::part_by_index(&store.body(id).ok()??, n.parse().ok()?).map(|p| (p.mime, p.data))
            }
            ("file", id, None, None) => store.draft_file(id).ok()?.map(|f| (f.mime, f.data)),
            _ => None,
        }
    });
    // Only pictures: nothing a sender attached may ever run as a page of its own.
    let (status, mime, data) = match found {
        Some((m, d)) if m.starts_with("image/") => (StatusCode::OK, m, d),
        _ => (StatusCode::NOT_FOUND, "text/plain".into(), vec![]),
    };
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "default-src 'none'; style-src 'unsafe-inline'; sandbox")
        .header("Cache-Control", "private, max-age=3600")
        .body(data)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html_mail(body: &str) -> Vec<u8> {
        format!("Subject: x\r\nContent-Type: text/html\r\n\r\n{body}").into_bytes()
    }

    #[test]
    fn remote_pictures_need_permission() {
        let raw = html_mail("<img src=\"https://t.example/x.gif\">");
        let o = build(1, &raw, false);
        assert!(o.blocked);
        let csp = |h: &str| h.split("content=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
        assert!(!csp(&o.html).contains("https:"), "{}", csp(&o.html));
        let o = build(1, &raw, true);
        assert!(!o.blocked && csp(&o.html).contains("https:"));
    }

    #[test]
    fn no_script_ever() {
        let o = build(1, &html_mail("<script>x</script><p onclick=x>a</p>"), true);
        assert!(!o.html.contains("<script") && !o.html.contains("onclick"));
        assert!(o.html.contains("default-src 'none'") && !o.html.contains("script-src"));
    }

    #[test]
    fn paper_for_coloured_messages() {
        assert!(build(1, &html_mail("<p style=\"color:#123456\">x</p>"), false).html.contains("color-scheme: light"));
        assert!(!build(1, &html_mail("<p>x</p>"), false).html.contains("color-scheme: light"));
    }

    #[test]
    fn inline_pictures_point_to_the_store() {
        let o = build(7, &html_mail("<img src=\"cid:a@b\">"), false);
        assert!(o.html.contains("http://mail.localhost/msg/7/cid/a%40b"));
        assert!(!o.blocked);
    }

    #[test]
    fn survives_rubbish() {
        build(1, b"", false);
        build(1, b"\xff\x00", false);
    }
}
