//! A thin, strict layer over `async-imap`: every call has a timeout and returns our own types.

use crate::mime;
use crate::model::*;
use crate::store::ServerFolder;
use crate::text::decode_utf7;
use crate::{MailError, Result};
use async_imap::types::{Capability, Flag as ImapFlag, NameAttribute};
use futures::TryStreamExt;
use std::collections::HashSet;
use std::fmt::Debug;
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send + Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Debug> Stream for T {}

type Session = async_imap::Session<Box<dyn Stream>>;

const CONNECT: Duration = Duration::from_secs(20);
const COMMAND: Duration = Duration::from_secs(60);
const TRANSFER: Duration = Duration::from_secs(180);

pub struct Imap {
    session: Session,
    pub caps: Caps,
    selected: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Caps {
    pub idle: bool,
    pub mv: bool,
    pub uidplus: bool,
    pub gmail: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Selected {
    pub uidvalidity: u32,
    pub exists: u32,
}

async fn timed<T, E: Into<MailError>>(d: Duration, f: impl Future<Output = std::result::Result<T, E>>) -> Result<T> {
    tokio::time::timeout(d, f).await?.map_err(Into::into)
}

async fn tls(host: &str, tcp: impl Stream + 'static) -> Result<Box<dyn Stream>> {
    let c = native_tls::TlsConnector::new().map_err(|e| MailError::Network(e.to_string()))?;
    let s = tokio_native_tls::TlsConnector::from(c)
        .connect(host, tcp)
        .await
        .map_err(|e| MailError::Network(format!("Secure connection to {host} failed: {e}")))?;
    Ok(Box::new(s))
}

impl Imap {
    pub async fn connect(a: &Account, password: &str) -> Result<Imap> {
        tokio::time::timeout(CONNECT, Self::connect_inner(a, password)).await?
    }

    async fn connect_inner(a: &Account, password: &str) -> Result<Imap> {
        let s = &a.imap;
        let tcp = TcpStream::connect((s.host.as_str(), s.port))
            .await
            .map_err(|e| MailError::Network(format!("{}:{}: {e}", s.host, s.port)))?;
        tcp.set_nodelay(true)?;
        let stream: Box<dyn Stream> = match s.security {
            Security::Tls => tls(&s.host, tcp).await?,
            _ => Box::new(tcp),
        };
        let mut client = async_imap::Client::new(stream);
        let greeting = client.read_response().await?;
        if greeting.is_none() {
            return Err(MailError::Network("The server closed the connection.".into()));
        }
        if s.security == Security::StartTls {
            client.run_command_and_check_ok("STARTTLS", None).await?;
            client = async_imap::Client::new(tls(&s.host, client.into_inner()).await?);
        }
        let mut session = client.login(&a.username, password).await.map_err(|(e, _)| match MailError::from(e) {
            MailError::Refused(m) => {
                // "[UNAVAILABLE] try again later" is not about the password.
                if m.to_uppercase().contains("UNAVAILABLE") { MailError::Network(m) } else { MailError::Auth(m) }
            }
            e => e,
        })?;
        let c = session.capabilities().await?;
        let has = |s: &str| c.has(&Capability::Atom(s.into()));
        let caps = Caps { idle: has("IDLE"), mv: has("MOVE"), uidplus: has("UIDPLUS"), gmail: has("X-GM-EXT-1") };
        Ok(Imap { session, caps, selected: None })
    }

    pub async fn folders(&mut self) -> Result<Vec<ServerFolder>> {
        let gmail = self.caps.gmail;
        let names: Vec<_> =
            timed(COMMAND, async { self.session.list(None, Some("*")).await?.try_collect::<Vec<_>>().await }).await?;
        let raw = names
            .iter()
            .map(|n| RawFolder {
                path: n.name().to_string(),
                delimiter: n.delimiter().and_then(|d| d.chars().next()),
                attrs: n.attributes().iter().map(attribute).collect(),
            })
            .collect::<Vec<_>>();
        // Every account has an inbox. An answer without one is a hidden failure, not an empty account.
        if !raw.iter().any(|f| f.path.eq_ignore_ascii_case("INBOX")) {
            return Err(MailError::Protocol("The server did not return the list of mailboxes.".into()));
        }
        Ok(classify_folders(&raw, gmail))
    }

    pub async fn create(&mut self, path: &str) -> Result<()> {
        match timed(COMMAND, self.session.create(path)).await {
            Err(MailError::Refused(m)) if m.to_uppercase().contains("EXISTS") => Ok(()),
            r => r,
        }?;
        // Other mail programs may only show subscribed mailboxes.
        let _ = timed(COMMAND, self.session.subscribe(path)).await;
        Ok(())
    }

    pub async fn select(&mut self, path: &str) -> Result<Selected> {
        self.selected = None;
        let m = timed(COMMAND, self.session.select(path)).await?;
        self.selected = Some(path.to_string());
        Ok(Selected { uidvalidity: m.uid_validity.unwrap_or(1), exists: m.exists })
    }

    pub async fn select_if_needed(&mut self, path: &str) -> Result<()> {
        if self.selected.as_deref() != Some(path) {
            self.select(path).await?;
        }
        Ok(())
    }

    pub async fn all_uids(&mut self) -> Result<HashSet<u32>> {
        timed(TRANSFER, self.session.uid_search("ALL")).await
    }

    /// The uid of a message known only by its Message-ID. The newest one if there are several.
    pub async fn find(&mut self, message_id: &str) -> Result<Option<u32>> {
        if message_id.is_empty() || message_id.chars().any(|c| c.is_control() || "\"\\".contains(c) || !c.is_ascii()) {
            return Ok(None);
        }
        let q = format!("HEADER Message-ID \"<{message_id}>\"");
        Ok(timed(COMMAND, self.session.uid_search(q)).await?.into_iter().max())
    }

    pub async fn headers(&mut self, uids: &[u32]) -> Result<Vec<Incoming>> {
        let set = uid_set(uids);
        let items = timed(TRANSFER, async {
            self.session
                .uid_fetch(set, "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER])")
                .await?
                .try_collect::<Vec<_>>()
                .await
        })
        .await?;
        let mut out = Vec::with_capacity(items.len());
        for f in items {
            // Servers may add unsolicited FETCH answers about other messages.
            let (Some(uid), Some(h)) = (f.uid, f.header()) else { continue };
            let mut envelope = mime::envelope(h);
            let arrived = f.internal_date().map(|d| d.timestamp()).unwrap_or(0);
            // A missing date or one in the future would pin the message to the wrong end of the list.
            if envelope.date <= 0 || (arrived > 0 && envelope.date > arrived + 86_400) {
                envelope.date = arrived;
            }
            out.push(Incoming { uid, flags: flags_of(f.flags()), size: f.size.unwrap_or(0) as i64, envelope });
        }
        Ok(out)
    }

    pub async fn flags(&mut self, set: &str) -> Result<Vec<(u32, Flags)>> {
        let items = timed(TRANSFER, async {
            self.session.uid_fetch(set, "(UID FLAGS)").await?.try_collect::<Vec<_>>().await
        })
        .await?;
        Ok(items.iter().filter_map(|f| Some((f.uid?, flags_of(f.flags())))).collect())
    }

    /// Complete messages. Ones that have disappeared are simply missing from the result.
    pub async fn bodies(&mut self, uids: &[u32]) -> Result<Vec<(u32, Vec<u8>)>> {
        let set = uid_set(uids);
        let items = timed(TRANSFER, async {
            self.session.uid_fetch(set, "(UID BODY.PEEK[])").await?.try_collect::<Vec<_>>().await
        })
        .await?;
        Ok(items.iter().filter_map(|f| Some((f.uid?, f.body()?.to_vec()))).collect())
    }

    pub async fn store_flag(&mut self, uids: &[u32], flag: Flag, value: bool) -> Result<()> {
        let q = format!("{}FLAGS.SILENT ({})", if value { "+" } else { "-" }, flag.imap());
        self.store_raw(uids, &q).await
    }

    /// The streaming calls of `async-imap` do not report a refusal, so changes go through here.
    async fn store_raw(&mut self, uids: &[u32], q: &str) -> Result<()> {
        let cmd = format!("UID STORE {} {q}", uid_set(uids));
        timed(COMMAND, self.session.run_command_and_check_ok(&cmd)).await
    }

    pub async fn move_to(&mut self, uids: &[u32], dest: &str) -> Result<()> {
        if self.caps.mv {
            return timed(TRANSFER, self.session.uid_mv(uid_set(uids), dest)).await;
        }
        timed(TRANSFER, self.session.uid_copy(uid_set(uids), dest)).await?;
        self.delete(uids).await
    }

    pub async fn delete(&mut self, uids: &[u32]) -> Result<()> {
        self.store_raw(uids, "+FLAGS.SILENT (\\Deleted)").await?;
        let cmd = if self.caps.uidplus { format!("UID EXPUNGE {}", uid_set(uids)) } else { "EXPUNGE".into() };
        timed(TRANSFER, self.session.run_command_and_check_ok(&cmd)).await
    }

    pub async fn append(&mut self, path: &str, flags: Flags, raw: &[u8]) -> Result<()> {
        let mut f = Vec::new();
        if flags.seen {
            f.push("\\Seen");
        }
        if flags.draft {
            f.push("\\Draft");
        }
        let f = format!("({})", f.join(" "));
        timed(TRANSFER, self.session.append(path, Some(&f), None, raw)).await
    }

    pub async fn noop(&mut self) -> Result<()> {
        timed(COMMAND, self.session.noop()).await
    }

    /// Waits until the selected mailbox changes or `max` has passed. Returns the connection, or
    /// an error if it broke.
    pub async fn idle(self, max: Duration) -> Result<(Imap, bool)> {
        use async_imap::extensions::idle::IdleResponse;
        let Imap { session, caps, selected } = self;
        let mut h = session.idle();
        timed(COMMAND, h.init()).await?;
        let (wait, _stop) = h.wait_with_timeout(max);
        let changed = match wait.await? {
            IdleResponse::NewData(_) => true,
            IdleResponse::Timeout => false,
            IdleResponse::ManualInterrupt => return Err(MailError::Network("The connection was closed.".into())),
        };
        drop(_stop);
        let session = timed(COMMAND, h.done()).await?;
        Ok((Imap { session, caps, selected }, changed))
    }

    pub async fn logout(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(3), self.session.logout()).await;
    }
}

fn flags_of<'a>(flags: impl Iterator<Item = ImapFlag<'a>>) -> Flags {
    let mut f = Flags::default();
    for x in flags {
        match x {
            ImapFlag::Seen => f.seen = true,
            ImapFlag::Flagged => f.flagged = true,
            ImapFlag::Answered => f.answered = true,
            ImapFlag::Draft => f.draft = true,
            _ => {}
        }
    }
    f
}

/// Compact form: `1:5,9,12:13`.
pub fn uid_set(uids: &[u32]) -> String {
    let mut v = uids.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < v.len() {
        let start = i;
        while i + 1 < v.len() && v[i + 1] == v[i] + 1 {
            i += 1;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&v[start].to_string());
        if i > start {
            out.push_str(&format!(":{}", v[i]));
        }
        i += 1;
    }
    out
}

struct RawFolder {
    path: String,
    delimiter: Option<char>,
    attrs: Vec<String>,
}

fn attribute(a: &NameAttribute) -> String {
    match a {
        NameAttribute::Extension(s) => s.trim_start_matches('\\').to_lowercase(),
        other => format!("{other:?}").to_lowercase(),
    }
}

fn role_by_attr(attrs: &[String]) -> Option<Role> {
    attrs.iter().find_map(|a| match a.as_str() {
        "drafts" => Some(Role::Drafts),
        "sent" => Some(Role::Sent),
        "archive" => Some(Role::Archive),
        "junk" | "spam" => Some(Role::Junk),
        "trash" => Some(Role::Trash),
        _ => None,
    })
}

fn role_by_name(name: &str) -> Option<Role> {
    let n = crate::text::fold(name);
    let is = |l: &[&str]| l.contains(&n.as_str());
    if is(&["sent", "sent items", "sent messages", "sent mail", "gönderilmiş öğeler", "gönderilmiş postalar", "gönderilenler", "gesendet", "gesendete elemente", "envoyés", "enviados"]) {
        Some(Role::Sent)
    } else if is(&["drafts", "draft", "taslaklar", "entwürfe", "brouillons", "borradores"]) {
        Some(Role::Drafts)
    } else if is(&["trash", "deleted items", "deleted messages", "bin", "deleted", "çöp kutusu", "çöp", "silinmiş öğeler", "papierkorb", "gelöschte elemente", "corbeille", "papelera"]) {
        Some(Role::Trash)
    } else if is(&["junk", "spam", "junk e-mail", "junk email", "bulk mail", "bulk", "gereksiz", "gereksiz e-posta", "istenmeyen", "istenmeyen e-posta"]) {
        Some(Role::Junk)
    } else if is(&["archive", "archives", "arşiv", "archiv"]) {
        Some(Role::Archive)
    } else {
        None
    }
}

/// Decides what each mailbox is for. What the server says wins over what a name suggests, and
/// every role is given out once.
fn classify_folders(raw: &[RawFolder], gmail: bool) -> Vec<ServerFolder> {
    let mut taken: HashSet<Role> = HashSet::new();
    let mut out: Vec<ServerFolder> = Vec::new();
    let has = |f: &RawFolder, a: &str| f.attrs.iter().any(|x| x == a);
    for f in raw {
        // Gmail's "Starred" and "Important" only repeat messages from elsewhere.
        if has(f, "nonexistent") || (gmail && (has(f, "flagged") || has(f, "important"))) {
            continue;
        }
        let inbox = f.path.eq_ignore_ascii_case("INBOX");
        let role = if inbox { Some(Role::Inbox) } else { role_by_attr(&f.attrs) };
        let role = role.filter(|r| taken.insert(*r)).unwrap_or(Role::Other);
        let display = match f.delimiter {
            Some(d) if d != '/' => decode_utf7(&f.path).replace('/', "∕").replace(d, "/"),
            _ => decode_utf7(&f.path),
        };
        out.push(ServerFolder {
            path: f.path.clone(),
            display_path: if inbox { "Inbox".into() } else { display },
            role,
            selectable: !has(f, "noselect"),
            holds_all: has(f, "all"),
        });
    }
    for f in out.iter_mut().filter(|f| f.role == Role::Other && f.selectable && !f.holds_all) {
        let depth = f.display_path.matches('/').count();
        let top = depth == 0 || (depth == 1 && f.path.to_uppercase().starts_with("INBOX"));
        let name = f.display_path.rsplit('/').next().unwrap_or("");
        if let Some(r) = role_by_name(name).filter(|_| top) {
            if taken.insert(r) {
                f.role = r;
            }
        }
    }
    if !taken.contains(&Role::Archive) {
        if let Some(f) = out.iter_mut().find(|f| f.holds_all && f.role == Role::Other) {
            f.role = Role::Archive;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, d: char, attrs: &[&str]) -> RawFolder {
        RawFolder { path: path.into(), delimiter: Some(d), attrs: attrs.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn uid_sets_are_compact() {
        assert_eq!(uid_set(&[5, 1, 2, 3, 9, 9, 10]), "1:3,5,9:10");
        assert_eq!(uid_set(&[7]), "7");
        assert_eq!(uid_set(&[]), "");
        assert_eq!(uid_set(&[u32::MAX - 1, u32::MAX]), "4294967294:4294967295");
    }

    #[test]
    fn gmail_folders() {
        let l = classify_folders(
            &[
                f("INBOX", '/', &[]),
                f("[Gmail]", '/', &["noselect"]),
                f("[Gmail]/All Mail", '/', &["all"]),
                f("[Gmail]/Sent Mail", '/', &["sent"]),
                f("[Gmail]/Starred", '/', &["flagged"]),
                f("[Gmail]/Important", '/', &["important"]),
                f("[Gmail]/&AMcA9g-p Kutusu", '/', &["trash"]),
                f("Work/Sent", '/', &[]),
            ],
            true,
        );
        let role = |p: &str| l.iter().find(|x| x.display_path == p).map(|x| x.role);
        assert_eq!(role("Inbox"), Some(Role::Inbox));
        assert_eq!(role("[Gmail]/All Mail"), Some(Role::Archive));
        assert_eq!(role("[Gmail]/Çöp Kutusu"), Some(Role::Trash));
        assert_eq!(role("[Gmail]/Starred"), None);
        assert_eq!(role("[Gmail]/Important"), None);
        assert_eq!(role("Work/Sent"), Some(Role::Other), "roles are unique");
        assert!(!l.iter().find(|x| x.display_path == "[Gmail]").unwrap().selectable);
    }

    #[test]
    fn names_are_a_fallback() {
        let l = classify_folders(
            &[
                f("inbox", '.', &[]),
                f("INBOX.Sent Items", '.', &[]),
                f("INBOX.Deleted Items", '.', &[]),
                f("INBOX.Projects.Archive", '.', &[]),
                f("INBOX.Spam", '.', &[]),
                f("INBOX.Junk", '.', &["junk"]),
            ],
            false,
        );
        let roles: Vec<Role> = l.iter().map(|x| x.role).collect();
        assert_eq!(roles, [Role::Inbox, Role::Sent, Role::Trash, Role::Other, Role::Other, Role::Junk]);
        assert_eq!(l[3].display_path, "INBOX/Projects/Archive");
    }

    #[test]
    fn a_slash_in_a_name_is_not_a_level() {
        let l = classify_folders(&[f("A/B.C", '.', &[])], false);
        assert_eq!(l[0].display_path, "A∕B/C");
    }
}
