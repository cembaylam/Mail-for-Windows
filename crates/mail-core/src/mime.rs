//! Reading messages.

use crate::model::{Addr, Attachment, Envelope};
use crate::text::collapse_whitespace;
use mail_parser::{Address, HeaderValue, Message, MessageParser, MimeHeaders, PartType};

pub const PREVIEW_CHARS: usize = 220;

pub fn parse(raw: &[u8]) -> Option<Message<'_>> {
    MessageParser::default().parse(raw)
}

fn addrs(a: Option<&Address>) -> Vec<Addr> {
    a.map(|a| {
        a.iter()
            .filter_map(|x| {
                let email = x.address.as_deref()?.trim();
                let name = x.name.as_deref().unwrap_or("").trim().trim_matches(['"', '\'']);
                (!email.is_empty()).then(|| Addr::new(name, email))
            })
            .collect()
    })
    .unwrap_or_default()
}

fn ids(v: &HeaderValue) -> Vec<String> {
    let clean = |s: &str| s.trim().trim_matches(['<', '>']).to_string();
    match v {
        HeaderValue::Text(t) => vec![clean(t)],
        HeaderValue::TextList(l) => l.iter().map(|t| clean(t)).collect(),
        _ => vec![],
    }
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect()
}

/// Works on a complete message as well as on just its header block.
pub fn envelope(raw: &[u8]) -> Envelope {
    let Some(m) = parse(raw) else { return Envelope::default() };
    envelope_of(&m)
}

pub fn envelope_of(m: &Message) -> Envelope {
    let from = addrs(m.from()).into_iter().next().or_else(|| addrs(m.sender()).into_iter().next());
    let has_attachments = if m.parts.len() > 1 {
        !attachments_of(m).is_empty()
    } else {
        // Header only: multipart/mixed is the best available hint until the body arrives.
        m.content_type().is_some_and(|c| {
            c.ctype().eq_ignore_ascii_case("multipart")
                && c.subtype().is_some_and(|s| s.eq_ignore_ascii_case("mixed"))
        })
    };
    Envelope {
        message_id: m.message_id().unwrap_or("").trim().to_string(),
        in_reply_to: ids(m.in_reply_to()).into_iter().next().unwrap_or_default(),
        references: ids(m.references()),
        subject: collapse_whitespace(m.subject().unwrap_or(""), 1000),
        from: from.unwrap_or_default(),
        reply_to: addrs(m.reply_to()),
        to: addrs(m.to()),
        cc: addrs(m.cc()),
        bcc: addrs(m.bcc()),
        date: m.date().map(|d| d.to_timestamp()).unwrap_or(0),
        has_attachments,
    }
}

/// The displayable body. HTML when the message has any, otherwise plain text.
pub enum Body {
    Html(String),
    Text(String),
}

pub fn body(m: &Message) -> Body {
    let part = |i: u32| m.parts.get(i as usize).map(|p| &p.body);
    if m.html_body.iter().any(|&i| matches!(part(i), Some(PartType::Html(_)))) {
        let mut out = String::new();
        for &i in &m.html_body {
            match part(i) {
                Some(PartType::Html(h)) => out.push_str(h),
                Some(PartType::Text(t)) => out.push_str(&crate::html::text_to_html(t)),
                _ => {}
            }
        }
        return Body::Html(out);
    }
    Body::Text(plain(m))
}

fn plain(m: &Message) -> String {
    let mut out = String::new();
    for &i in &m.text_body {
        if let Some(PartType::Text(t)) = m.parts.get(i as usize).map(|p| &p.body) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(t);
        }
    }
    out
}

/// Plain text for search and previews.
pub fn searchable_text(m: &Message) -> String {
    match body(m) {
        Body::Text(t) => t,
        Body::Html(h) => {
            let text = crate::html::html_to_text(&h);
            if text.trim().is_empty() {
                plain(m)
            } else {
                text
            }
        }
    }
}

pub fn preview(text: &str) -> String {
    // Quoted lines say nothing about what is new in this message.
    let fresh = text.lines().filter(|l| !l.trim_start().starts_with('>')).collect::<Vec<_>>().join("\n");
    let p = collapse_whitespace(&fresh, PREVIEW_CHARS);
    if p.is_empty() {
        collapse_whitespace(text, PREVIEW_CHARS)
    } else {
        p
    }
}

fn part_bytes<'a>(p: &'a mail_parser::MessagePart<'a>) -> &'a [u8] {
    match &p.body {
        PartType::Message(m) => &m.raw_message,
        _ => p.contents(),
    }
}

/// Files the user should see. Images that the HTML shows inline are left out.
pub fn attachments_of(m: &Message) -> Vec<Attachment> {
    let html: String = m
        .html_body
        .iter()
        .filter_map(|&i| match m.parts.get(i as usize).map(|p| &p.body) {
            Some(PartType::Html(h)) => Some(h.as_ref()),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for &i in &m.attachments {
        let Some(p) = m.parts.get(i as usize) else { continue };
        if matches!(p.body, PartType::Multipart(_)) {
            continue;
        }
        if let Some(cid) = p.content_id() {
            if html.contains(&format!("cid:{}", cid.trim_matches(['<', '>']))) {
                continue;
            }
        }
        out.push(Attachment { index: i, name: part_name(p, i), mime: part_mime(p), size: part_bytes(p).len() });
    }
    out
}

pub fn part_mime(p: &mail_parser::MessagePart) -> String {
    match (p.content_type(), &p.body) {
        (Some(c), _) => format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")).to_lowercase(),
        (None, PartType::Message(_)) => "message/rfc822".into(),
        (None, PartType::Text(_)) => "text/plain".into(),
        _ => "application/octet-stream".into(),
    }
}

fn part_name(p: &mail_parser::MessagePart, i: u32) -> String {
    if let Some(n) = p.attachment_name() {
        return safe_file_name(n);
    }
    if let PartType::Message(m) = &p.body {
        return safe_file_name(&format!("{}.eml", m.subject().unwrap_or("Message")));
    }
    let mime = part_mime(p);
    let ext = match mime.as_str() {
        "image/jpeg" => "jpg",
        "text/plain" => "txt",
        "text/calendar" => "ics",
        "image/svg+xml" => "svg",
        m => m.rsplit('/').next().filter(|s| s.len() <= 4).unwrap_or("bin"),
    };
    format!("Attachment {i}.{ext}")
}

/// Makes a sender-chosen name safe to create on Windows.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        // Right-to-left overrides can disguise an .exe as a .pdf.
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'))
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.chars().count() > 150 {
        let (stem, ext) = match s.rfind('.') {
            Some(i) if s.len() - i <= 12 => (s[..i].to_string(), s[i..].to_string()),
            _ => (s.clone(), String::new()),
        };
        s = stem.chars().take(140).collect::<String>() + &ext;
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if s.is_empty() {
        "Attachment".into()
    } else if reserved {
        format!("_{s}")
    } else {
        s
    }
}

pub struct Part {
    pub name: String,
    pub mime: String,
    pub cid: String,
    pub data: Vec<u8>,
}

fn to_part(p: &mail_parser::MessagePart, i: u32) -> Part {
    Part {
        name: part_name(p, i),
        mime: part_mime(p),
        cid: p.content_id().unwrap_or("").trim_matches(['<', '>']).to_string(),
        data: part_bytes(p).to_vec(),
    }
}

pub fn part_by_index(raw: &[u8], index: u32) -> Option<Part> {
    let m = parse(raw)?;
    let p = m.parts.get(index as usize)?;
    (!matches!(p.body, PartType::Multipart(_))).then(|| to_part(p, index))
}

pub fn part_by_cid(raw: &[u8], cid: &str) -> Option<Part> {
    let m = parse(raw)?;
    let i = m.parts.iter().position(|p| p.content_id().is_some_and(|c| c.trim_matches(['<', '>']) == cid))?;
    Some(to_part(&m.parts[i], i as u32))
}

/// Parts with a content id that the HTML body refers to.
pub fn inline_parts(m: &Message, html: &str) -> Vec<Part> {
    m.parts
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.content_id().is_some_and(|c| html.contains(&format!("cid:{}", c.trim_matches(['<', '>']))))
        })
        .map(|(i, p)| to_part(p, i as u32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTI: &str = "From: \"Doe, Jane\" <jane@example.com>\r\nTo: Bob <bob@example.com>, carol@example.com\r\nCc: =?utf-8?B?xLBwZWsgxZ5haGlu?= <ipek@example.com>\r\nSubject: =?utf-8?Q?Caf=C3=A9_plans?=\r\nMessage-ID: <m1@example.com>\r\nIn-Reply-To: <m0@example.com>\r\nReferences: <a@x> <m0@example.com>\r\nDate: Tue, 01 Dec 2026 10:00:00 +0300\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: multipart/related; boundary=\"b2\"\r\n\r\n--b2\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hello <b>there</b></p><img src=\"cid:logo@x\">\r\n--b2\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--b2--\r\n--b1\r\nContent-Type: application/pdf; name=\"report.pdf\"\r\nContent-Disposition: attachment; filename=\"report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0=\r\n--b1--\r\n";

    #[test]
    fn reads_envelope() {
        let e = envelope(MULTI.as_bytes());
        assert_eq!(e.from, Addr::new("Doe, Jane", "jane@example.com"));
        assert_eq!(e.to.len(), 2);
        assert_eq!(e.to[1], Addr::new("", "carol@example.com"));
        assert_eq!(e.cc[0].name, "İpek Şahin");
        assert_eq!(e.subject, "Café plans");
        assert_eq!(e.message_id, "m1@example.com");
        assert_eq!(e.in_reply_to, "m0@example.com");
        assert_eq!(e.references, vec!["a@x", "m0@example.com"]);
        assert_eq!(e.date, 1796108400);
        assert!(e.has_attachments);
    }

    #[test]
    fn header_only_envelope() {
        let head = &MULTI[..MULTI.find("\r\n\r\n").unwrap() + 4];
        let e = envelope(head.as_bytes());
        assert_eq!(e.subject, "Café plans");
        assert!(e.has_attachments, "multipart/mixed hints at attachments");
        assert!(!envelope(b"Subject: x\r\nContent-Type: text/plain\r\n\r\n").has_attachments);
    }

    #[test]
    fn inline_images_are_not_attachments() {
        let m = parse(MULTI.as_bytes()).unwrap();
        let a = attachments_of(&m);
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].name.as_str(), a[0].mime.as_str(), a[0].size), ("report.pdf", "application/pdf", 5));
        assert_eq!(part_by_index(MULTI.as_bytes(), a[0].index).unwrap().data, b"%PDF-");
        assert_eq!(part_by_cid(MULTI.as_bytes(), "logo@x").unwrap().mime, "image/png");
        assert!(part_by_cid(MULTI.as_bytes(), "nope").is_none());
        assert!(part_by_index(MULTI.as_bytes(), 99).is_none());
        assert!(part_by_index(MULTI.as_bytes(), 0).is_none(), "containers are not files");
        let inline = inline_parts(&m, "<img src=\"cid:logo@x\">");
        assert_eq!((inline.len(), inline[0].cid.as_str()), (1, "logo@x"));
    }

    #[test]
    fn attached_messages_keep_their_content() {
        let raw = b"Subject: fwd\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nsee below\r\n--b\r\nContent-Type: message/rfc822\r\n\r\nSubject: Inner\r\n\r\ninner body\r\n--b--\r\n";
        let m = parse(raw).unwrap();
        let a = attachments_of(&m);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "Inner.eml");
        let data = part_by_index(raw, a[0].index).unwrap().data;
        assert!(String::from_utf8(data).unwrap().contains("inner body"));
    }

    #[test]
    fn html_wins_over_text_and_previews_are_clean() {
        let m = parse(MULTI.as_bytes()).unwrap();
        assert!(matches!(body(&m), Body::Html(_)));
        assert_eq!(preview(&searchable_text(&m)), "Hello there");
        assert_eq!(preview("> quoted\nNew text"), "New text");
        assert_eq!(preview("> only quoted"), "> only quoted");
    }

    #[test]
    fn legacy_charsets() {
        let raw = b"Subject: =?iso-8859-9?Q?=DDstanbul?=\r\nContent-Type: text/plain; charset=windows-1254\r\n\r\n\xdeeker\r\n";
        let m = parse(raw).unwrap();
        assert_eq!(m.subject(), Some("İstanbul"));
        assert_eq!(searchable_text(&m).trim(), "Şeker");
    }

    #[test]
    fn garbage_does_not_panic() {
        for raw in [&b""[..], b"\0\xff\xfe", b"no headers at all", b"From: <<>>\r\nDate: nonsense\r\n\r\n"] {
            let e = envelope(raw);
            assert!(e.message_id.is_empty());
            if let Some(m) = parse(raw) {
                searchable_text(&m);
                attachments_of(&m);
            }
        }
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_file_name("..\\..\\evil?.exe"), "evil_.exe");
        assert_eq!(safe_file_name("/etc/passwd"), "passwd");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("name. . "), "name");
        assert_eq!(safe_file_name(""), "Attachment");
        let long = safe_file_name(&format!("{}.pdf", "ş".repeat(400)));
        assert!(long.ends_with(".pdf") && long.chars().count() < 150);
    }
}
