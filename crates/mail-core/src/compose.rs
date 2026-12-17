//! Writing messages: new mail, replies, forwards, and turning a draft into MIME.

use crate::html::{html_to_text, sanitize, PART_ORIGIN};
use crate::mime;
use crate::model::{Account, Addr, MessageMeta};
use crate::text::base_subject;
use crate::{MailError, Result};
use mail_builder::headers::address::Address;
use mail_builder::headers::message_id::MessageId;
use mail_builder::mime::{BodyPart, MimePart};
use mail_builder::MessageBuilder;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Draft {
    /// Identifies the autosaved copy and its files.
    pub id: String,
    pub account_id: i64,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub bcc: Vec<Addr>,
    pub subject: String,
    pub html: String,
    pub in_reply_to: String,
    pub references: Vec<String>,
    pub files: Vec<DraftFile>,
    /// The message in the Drafts mailbox this draft was opened from, replaced on save or send.
    pub source: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DraftFile {
    pub id: i64,
    pub name: String,
    pub mime: String,
    pub size: usize,
    /// Set for images that live inside the text.
    #[serde(default)]
    pub inline: bool,
}

/// A file with its content, as stored with the draft.
#[derive(Debug, Clone, PartialEq)]
pub struct FileData {
    pub id: i64,
    pub name: String,
    pub mime: String,
    pub cid: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Reply,
    ReplyAll,
    Forward,
}

pub fn random_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

pub fn file_url(file_id: i64) -> String {
    format!("{PART_ORIGIN}/file/{file_id}")
}

fn signature_block(a: &Account) -> String {
    if a.signature.trim().is_empty() {
        return String::new();
    }
    let body = if a.signature.contains('<') {
        sanitize(&a.signature, "").html
    } else {
        html_escape::encode_text(a.signature.trim()).replace('\n', "<br>")
    };
    format!("<div class=\"signature\">{body}</div>")
}

pub fn new_draft(a: &Account) -> Draft {
    let sig = signature_block(a);
    Draft {
        id: random_id(),
        account_id: a.id,
        html: if sig.is_empty() { "<div><br></div>".into() } else { format!("<div><br></div><div><br></div>{sig}") },
        ..Default::default()
    }
}

/// `mailto:someone@example.com?subject=…&body=…`
pub fn from_mailto(a: &Account, url: &str) -> Draft {
    let mut d = new_draft(a);
    let rest = url.get(7..).filter(|_| url.to_ascii_lowercase().starts_with("mailto:")).unwrap_or(url);
    let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
    let dec = crate::html::percent_decode;
    d.to = parse_addresses(&dec(addr));
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = dec(v);
        match k.to_ascii_lowercase().as_str() {
            "to" => d.to.extend(parse_addresses(&v)),
            "cc" => d.cc.extend(parse_addresses(&v)),
            "bcc" => d.bcc.extend(parse_addresses(&v)),
            "subject" => d.subject = v.replace(['\r', '\n'], " "),
            "body" => {
                let body = html_escape::encode_text(&v).replace("\r\n", "\n").replace('\n', "<br>");
                d.html = format!("<div>{body}</div>{}", d.html);
            }
            _ => {}
        }
    }
    d
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// `body` is the original's sanitized HTML with inline images already pointing at draft files.
pub fn respond(a: &Account, m: &MessageMeta, body: &str, mode: Mode, date_text: &str) -> Draft {
    let mut d = new_draft(a);
    let esc = |s: &str| html_escape::encode_text(s).into_owned();
    let base = base_subject(&m.subject);
    if mode == Mode::Forward {
        d.subject = format!("Fwd: {base}");
        let list = |v: &[Addr]| esc(&v.iter().map(Addr::full).collect::<Vec<_>>().join(", "));
        let mut head = format!(
            "<b>From: </b>{}<br><b>Subject: </b>{}<br><b>Date: </b>{}<br><b>To: </b>{}<br>",
            esc(&m.from.full()),
            esc(&m.subject),
            esc(date_text),
            list(&m.to)
        );
        if !m.cc.is_empty() {
            head += &format!("<b>Cc: </b>{}<br>", list(&m.cc));
        }
        d.html += &format!(
            "<br><blockquote type=\"cite\"><div>Begin forwarded message:</div><br><div>{head}</div><br>{body}</blockquote>"
        );
        return d;
    }

    d.subject = format!("Re: {base}");
    d.in_reply_to = m.message_id.clone();
    d.references = m.references.clone();
    if d.references.is_empty() && !m.in_reply_to.is_empty() {
        d.references.push(m.in_reply_to.clone());
    }
    if !m.message_id.is_empty() && d.references.last() != Some(&m.message_id) {
        d.references.push(m.message_id.clone());
    }
    let mine = same(&m.from.email, &a.email);
    d.to = if mine {
        // Following up on my own message goes to the same people, not to me.
        m.to.clone()
    } else if !m.reply_to.is_empty() {
        m.reply_to.clone()
    } else {
        vec![m.from.clone()]
    };
    if mode == Mode::ReplyAll {
        let mut seen: Vec<String> = d.to.iter().map(|x| x.email.to_lowercase()).collect();
        seen.push(a.email.to_lowercase());
        for x in m.to.iter().chain(&m.cc) {
            let key = x.email.to_lowercase();
            if !seen.contains(&key) {
                seen.push(key);
                d.cc.push(x.clone());
            }
        }
    }
    if d.to.is_empty() {
        d.to = vec![m.from.clone()];
    }
    d.html += &format!(
        "<br><blockquote type=\"cite\"><div>On {}, {} wrote:</div><br>{body}</blockquote>",
        esc(date_text),
        esc(&m.from.full())
    );
    d
}

/// Understands `Name <a@b>, "Last, First" <c@d>; e@f` as typed or pasted.
pub fn parse_addresses(input: &str) -> Vec<Addr> {
    let mut parts = Vec::new();
    let (mut cur, mut quoted, mut angle) = (String::new(), false, false);
    for c in input.chars() {
        match c {
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' | ';' | '\n' if !quoted && !angle => {
                parts.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    parts.push(cur);
    parts
        .iter()
        .filter_map(|p| {
            let p = p.trim();
            if p.is_empty() {
                return None;
            }
            Some(match (p.rfind('<'), p.rfind('>')) {
                (Some(i), Some(j)) if i < j => {
                    Addr::new(p[..i].trim().trim_matches('"').trim(), p[i + 1..j].trim())
                }
                _ => Addr::new("", p.trim_matches('"')),
            })
        })
        .collect()
}

pub fn is_valid_email(s: &str) -> bool {
    let Some((local, domain)) = s.rsplit_once('@') else { return false };
    !local.is_empty()
        && s.len() <= 254
        && !s.chars().any(|c| c.is_whitespace() || c.is_control() || "<>,;:\"()[]\\".contains(c))
        && !local.contains('@')
        && !domain.starts_with(['.', '-'])
        && !domain.ends_with(['.', '-'])
        && !domain.contains("..")
        && !domain.is_empty()
}

#[derive(Debug)]
pub struct Built {
    /// Exactly what is transmitted: without a Bcc header.
    pub raw: Vec<u8>,
    pub message_id: String,
    pub recipients: Vec<String>,
    bcc: Vec<Addr>,
}

impl Built {
    /// The copy for the Sent or Drafts mailbox, which does remember the blind recipients.
    pub fn private_copy(&self) -> Vec<u8> {
        if self.bcc.is_empty() {
            return self.raw.clone();
        }
        let mut out = Vec::new();
        let _ = MessageBuilder::new().bcc(addresses(&self.bcc)).write_header_only(&mut out);
        out.extend_from_slice(&self.raw);
        out
    }
}

trait HeaderOnly {
    fn write_header_only(self, out: &mut Vec<u8>) -> std::io::Result<()>;
}

impl HeaderOnly for MessageBuilder<'_> {
    /// The builder always writes a full message, so pick the one header out of it.
    fn write_header_only(self, out: &mut Vec<u8>) -> std::io::Result<()> {
        let text = String::from_utf8_lossy(&self.text_body("").write_to_vec()?).into_owned();
        let mut on = false;
        for line in text.split_inclusive('\n') {
            if line.starts_with([' ', '\t']) {
                if on {
                    out.extend_from_slice(line.as_bytes());
                }
            } else {
                on = line.starts_with("Bcc:");
                if on {
                    out.extend_from_slice(line.as_bytes());
                }
            }
            if line.trim().is_empty() {
                break;
            }
        }
        Ok(())
    }
}

fn addresses(v: &[Addr]) -> Address<'_> {
    Address::new_list(
        v.iter().map(|a| Address::new_address((!a.name.is_empty()).then_some(a.name.as_str()), a.email.as_str())).collect(),
    )
}

/// Builds the message. `strict` demands valid recipients; saving a draft does not.
pub fn build(a: &Account, d: &Draft, files: &[FileData], now: i64, strict: bool) -> Result<Built> {
    let all: Vec<&Addr> = d.to.iter().chain(&d.cc).chain(&d.bcc).collect();
    if strict {
        if all.is_empty() {
            return Err(MailError::invalid("Add at least one recipient."));
        }
        if let Some(bad) = all.iter().find(|x| !is_valid_email(&x.email)) {
            return Err(MailError::invalid(format!("“{}” is not a valid email address.", bad.email)));
        }
    }
    let mut recipients: Vec<String> = Vec::new();
    for x in &all {
        if !recipients.iter().any(|r| same(r, &x.email)) {
            recipients.push(x.email.clone());
        }
    }

    let mut html = d.html.clone();
    let mut related = Vec::new();
    let mut attached = Vec::new();
    for f in files {
        let url = file_url(f.id);
        // Match the closing quote too, so file 1 is not mistaken for file 12.
        let needle = format!("{url}\"");
        if !f.cid.is_empty() {
            if html.contains(&needle) {
                html = html.replace(&needle, &format!("cid:{}\"", f.cid));
                related.push(
                    MimePart::new(f.mime.clone(), BodyPart::Binary(f.data.clone().into())).inline().cid(f.cid.clone()),
                );
            }
            continue;
        }
        attached.push(
            MimePart::new(f.mime.clone(), BodyPart::Binary(f.data.clone().into())).attachment(f.name.clone()),
        );
    }
    let text = html_to_text(&html);
    let doc = format!(
        "<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\"></head><body style=\"overflow-wrap: break-word;\">{html}</body></html>"
    );
    let mut body = MimePart::new(
        "multipart/alternative",
        BodyPart::Multipart(vec![
            MimePart::new("text/plain", BodyPart::Text(text.into())),
            MimePart::new("text/html", BodyPart::Text(doc.into())),
        ]),
    );
    if !related.is_empty() {
        related.insert(0, body);
        body = MimePart::new("multipart/related", BodyPart::Multipart(related));
    }
    if !attached.is_empty() {
        attached.insert(0, body);
        body = MimePart::new("multipart/mixed", BodyPart::Multipart(attached));
    }

    let domain = a.email.rsplit('@').next().filter(|s| !s.is_empty()).unwrap_or("localhost");
    let message_id = format!("{}@{}", random_id(), domain);
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    let from = Addr::new(&one_line(&a.full_name), &a.email);
    let mut b = MessageBuilder::new()
        .message_id(message_id.clone())
        .date(now)
        .from(addresses(std::slice::from_ref(&from)))
        .subject(one_line(&d.subject));
    if !d.to.is_empty() {
        b = b.to(addresses(&d.to));
    }
    if !d.cc.is_empty() {
        b = b.cc(addresses(&d.cc));
    }
    if !d.in_reply_to.is_empty() {
        b = b.in_reply_to(d.in_reply_to.clone());
    }
    if !d.references.is_empty() {
        b = b.references(MessageId::new_list(d.references.iter().cloned()));
    }
    let raw = b.body(body).write_to_vec().map_err(|e| MailError::invalid(e.to_string()))?;
    Ok(Built { raw, message_id, recipients, bcc: d.bcc.clone() })
}

/// Reopens a stored draft. Returns the draft without files and the files to attach to it.
pub fn reopen(account_id: i64, source: i64, raw: &[u8]) -> Result<(Draft, Vec<FileData>)> {
    let m = mime::parse(raw).ok_or_else(|| MailError::invalid("This draft cannot be read."))?;
    let e = mime::envelope_of(&m);
    let html = match mime::body(&m) {
        mime::Body::Html(h) => h,
        mime::Body::Text(t) => crate::html::text_to_html(&t),
    };
    let mut files: Vec<FileData> = mime::inline_parts(&m, &html)
        .into_iter()
        .map(|p| FileData { id: 0, name: p.name, mime: p.mime, cid: p.cid, data: p.data })
        .collect();
    for a in mime::attachments_of(&m) {
        if let Some(p) = mime::part_by_index(raw, a.index) {
            files.push(FileData { id: 0, name: p.name, mime: p.mime, cid: String::new(), data: p.data });
        }
    }
    let d = Draft {
        id: random_id(),
        account_id,
        to: e.to,
        cc: e.cc,
        bcc: e.bcc,
        subject: e.subject,
        // Content ids become file URLs once the files have ids, see `link_inline`.
        html,
        in_reply_to: e.in_reply_to,
        references: e.references,
        files: vec![],
        source: Some(source),
    };
    Ok((d, files))
}

/// Points `cid:` images at the stored draft files and sanitizes the result.
pub fn link_inline(html: &str, files: &[FileData]) -> String {
    const MARK: &str = "http://mail.localhost/cid/";
    let mut out = sanitize(html, MARK).html;
    for f in files.iter().filter(|f| !f.cid.is_empty()) {
        out = out.replace(&format!("{MARK}{}\"", crate::html::percent_encode(&f.cid)), &format!("{}\"", file_url(f.id)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Security, Server};

    fn account() -> Account {
        Account {
            id: 1,
            label: "Test".into(),
            email: "me@example.com".into(),
            full_name: "Mé Myself".into(),
            username: "me".into(),
            imap: Server::new("h", 1, Security::None),
            smtp: Server::new("h", 1, Security::None),
            signature: String::new(),
        }
    }

    fn original() -> MessageMeta {
        MessageMeta {
            id: 5,
            account_id: 1,
            folder_id: 1,
            thread_id: 1,
            message_id: "orig@x".into(),
            in_reply_to: String::new(),
            references: vec!["root@x".into()],
            subject: "Re: RE: Plan <b>".into(),
            from: Addr::new("Ann", "ann@x.com"),
            reply_to: vec![],
            to: vec![Addr::new("", "ME@example.com"), Addr::new("Bob", "bob@x.com")],
            cc: vec![Addr::new("", "ann@x.com"), Addr::new("", "cat@x.com")],
            bcc: vec![],
            date: 0,
            size: 0,
            seen: true,
            flagged: false,
            answered: false,
            draft: false,
            has_attachments: false,
            has_body: true,
            preview: String::new(),
            srv_folder_id: None,
            uid: None,
        }
    }

    #[test]
    fn reply_goes_to_the_sender_and_threads() {
        let d = respond(&account(), &original(), "<p>hi</p>", Mode::Reply, "1 Dec");
        assert_eq!(d.subject, "Re: Plan <b>");
        assert_eq!(d.to, vec![Addr::new("Ann", "ann@x.com")]);
        assert!(d.cc.is_empty());
        assert_eq!(d.in_reply_to, "orig@x");
        assert_eq!(d.references, vec!["root@x", "orig@x"]);
        assert!(d.html.contains("On 1 Dec, Ann &lt;ann@x.com&gt; wrote:") && d.html.contains("<p>hi</p>"));
    }

    #[test]
    fn reply_honours_reply_to_and_own_messages() {
        let mut m = original();
        m.reply_to = vec![Addr::new("", "list@x.com")];
        assert_eq!(respond(&account(), &m, "", Mode::Reply, "").to[0].email, "list@x.com");
        let mut m = original();
        m.from = Addr::new("", "me@EXAMPLE.com");
        m.to = vec![Addr::new("", "bob@x.com")];
        assert_eq!(respond(&account(), &m, "", Mode::Reply, "").to[0].email, "bob@x.com");
    }

    #[test]
    fn reply_all_leaves_me_and_duplicates_out() {
        let d = respond(&account(), &original(), "", Mode::ReplyAll, "");
        assert_eq!(d.cc.iter().map(|a| a.email.as_str()).collect::<Vec<_>>(), ["bob@x.com", "cat@x.com"]);
    }

    #[test]
    fn forward_starts_a_new_conversation() {
        let d = respond(&account(), &original(), "<p>x</p>", Mode::Forward, "1 Dec");
        assert_eq!(d.subject, "Fwd: Plan <b>");
        assert!(d.to.is_empty() && d.in_reply_to.is_empty() && d.references.is_empty());
        assert!(d.html.contains("Plan &lt;b&gt;"), "subject is escaped");
    }

    #[test]
    fn addresses_as_people_type_them() {
        let a = parse_addresses("Ann <ann@x.com>, \"Doe, Jane\" <j@x.com>; bob@x.com,, ");
        assert_eq!(a, vec![Addr::new("Ann", "ann@x.com"), Addr::new("Doe, Jane", "j@x.com"), Addr::new("", "bob@x.com")]);
        assert!(parse_addresses(" ").is_empty());
    }

    #[test]
    fn validates_addresses() {
        for ok in ["a@b.co", "first.last+tag@sub.example.com", "ü@münchen.de", "root@localhost"] {
            assert!(is_valid_email(ok), "{ok}");
        }
        for bad in ["", "a", "@b.co", "a@", "a b@c.d", "a@b..c", "a@.b", "a@b@c.d", "a@b.c\r\nBcc: x@y.z"] {
            assert!(!is_valid_email(bad), "{bad}");
        }
    }

    #[test]
    fn built_message_reads_back() {
        let files = vec![
            FileData { id: 1, name: "ö report.pdf".into(), mime: "application/pdf".into(), cid: String::new(), data: vec![0, 1, 255] },
            FileData { id: 2, name: "i.png".into(), mime: "image/png".into(), cid: "img1".into(), data: vec![9; 3] },
            FileData { id: 3, name: "unused.png".into(), mime: "image/png".into(), cid: "img2".into(), data: vec![1] },
        ];
        let d = Draft {
            account_id: 1,
            to: vec![Addr::new("Şule, Ann", "ann@x.com")],
            cc: vec![Addr::new("", "ANN@x.com")],
            bcc: vec![Addr::new("Secret", "boss@x.com")],
            subject: "Çok önemli\r\nBcc: evil@x.com".into(),
            html: format!("<p>Merhaba dünya</p><img src=\"{}\">", file_url(2)),
            in_reply_to: "p@x".into(),
            references: vec!["r@x".into(), "p@x".into()],
            ..Default::default()
        };
        let b = build(&account(), &d, &files, 1_700_000_000, true).unwrap();
        assert_eq!(b.recipients, ["ann@x.com", "boss@x.com"]);
        let raw = String::from_utf8_lossy(&b.raw);
        assert!(!raw.contains("boss@x.com"), "blind recipients must not leak");
        assert!(!raw.contains("\nBcc:"), "no header injection");

        let e = mime::envelope(&b.raw);
        assert_eq!(e.message_id, b.message_id);
        assert_eq!(e.from, Addr::new("Mé Myself", "me@example.com"));
        assert_eq!(e.to, vec![Addr::new("Şule, Ann", "ann@x.com")]);
        assert_eq!(e.references, ["r@x", "p@x"]);
        assert_eq!(e.in_reply_to, "p@x");
        assert_eq!(e.date, 1_700_000_000);
        assert!(e.subject.starts_with("Çok önemli"));

        let m = mime::parse(&b.raw).unwrap();
        let at = mime::attachments_of(&m);
        assert_eq!(at.len(), 1);
        assert_eq!(at[0].name, "ö report.pdf");
        assert_eq!(mime::part_by_index(&b.raw, at[0].index).unwrap().data, vec![0, 1, 255]);
        assert_eq!(mime::part_by_cid(&b.raw, "img1").unwrap().data, vec![9; 3]);
        assert!(mime::part_by_cid(&b.raw, "img2").is_none());
        assert!(mime::searchable_text(&m).contains("Merhaba dünya"));
        assert!(b.raw.split(|&c| c == b'\n').all(|l| l.len() <= 998), "RFC 5322 line limit");
    }

    #[test]
    fn private_copy_remembers_bcc() {
        let d = Draft { bcc: vec![Addr::new("Secret", "boss@x.com")], html: "x".into(), ..Default::default() };
        let b = build(&account(), &d, &[], 0, true).unwrap();
        let e = mime::envelope(&b.private_copy());
        assert_eq!(e.bcc, vec![Addr::new("Secret", "boss@x.com")]);
        assert_eq!(e.message_id, b.message_id);
    }

    #[test]
    fn refuses_bad_recipients_only_when_sending() {
        let mut d = Draft { html: "x".into(), ..Default::default() };
        assert!(build(&account(), &d, &[], 0, true).is_err());
        assert!(build(&account(), &d, &[], 0, false).is_ok());
        d.to = vec![Addr::new("", "not an address")];
        assert!(build(&account(), &d, &[], 0, true).is_err());
    }

    #[test]
    fn drafts_survive_a_round_trip() {
        let d = Draft {
            to: vec![Addr::new("", "a@x.com")],
            bcc: vec![Addr::new("", "b@x.com")],
            subject: "Hello".into(),
            html: format!("<p>Body</p><img src=\"{}\">", file_url(7)),
            in_reply_to: "p@x".into(),
            ..Default::default()
        };
        let f = [
            FileData { id: 7, name: "i.png".into(), mime: "image/png".into(), cid: "c1".into(), data: vec![1, 2] },
            FileData { id: 8, name: "a.txt".into(), mime: "text/plain".into(), cid: String::new(), data: b"hey".to_vec() },
        ];
        let b = build(&account(), &d, &f, 0, false).unwrap();
        let (back, mut files) = reopen(1, 42, &b.private_copy()).unwrap();
        assert_eq!((&back.to, &back.bcc, &back.subject), (&d.to, &d.bcc, &d.subject));
        assert_eq!(back.source, Some(42));
        assert_eq!(back.in_reply_to, "p@x");
        assert_eq!(files.len(), 2);
        files[0].id = 70;
        let html = link_inline(&back.html, &files);
        assert!(html.contains("<p>Body</p>") && html.contains(&format!("{}\"", file_url(70))), "{html}");
        assert_eq!(files[1].data, b"hey");
    }

    #[test]
    fn mailto_links() {
        let d = from_mailto(&account(), "mailto:a@x.com,b@x.com?subject=Hi%20there&body=Line1%0D%0A%3Cb%3E&cc=c@x.com");
        assert_eq!(d.to.len(), 2);
        assert_eq!(d.cc[0].email, "c@x.com");
        assert_eq!(d.subject, "Hi there");
        assert!(d.html.starts_with("<div>Line1<br>&lt;b&gt;</div>"), "{}", d.html);
    }

    #[test]
    fn signatures() {
        let mut a = account();
        a.signature = "Best,\nMe & Co".into();
        assert!(new_draft(&a).html.contains("Best,<br>Me &amp; Co"));
        a.signature = "<b>Me</b><script>x</script>".into();
        let h = new_draft(&a).html;
        assert!(h.contains("<b>Me</b>") && !h.contains("script"));
    }
}
