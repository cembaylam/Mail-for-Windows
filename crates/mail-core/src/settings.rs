//! All settings live in one small, commented text file that is pleasant to edit by hand.
//!
//! The app edits the file in place and keeps the user's comments, order and formatting.

use crate::model::{Account, Security, Server};
use crate::{MailError, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use toml_edit::{value, ArrayOfTables, DocumentMut, Item, Table};

const TEMPLATE: &str = r#"# ─────────────────────────────────────────────────────────────────────────────
#  Mail settings
#
#  Edit and save: changes apply immediately, no restart needed.
#  Passwords are NOT stored here. They are in the Windows Credential Manager.
# ─────────────────────────────────────────────────────────────────────────────

[general]
theme = "system"              # "system", "light" or "dark"
conversations = true          # group messages by conversation
preview_lines = 2             # lines of preview in the message list: 0 to 3
load_remote_images = false    # true shows remote pictures, but senders can see that you opened the mail
notifications = true          # Windows notification for new mail in an inbox
undo_send_seconds = 10        # how long "Undo Send" is offered: 0 to 60
offline_days = 365            # keep complete messages of this many days on this PC (older ones load on demand)
check_every_minutes = 5       # how often mailboxes are checked; inboxes are updated instantly anyway


# One [[account]] block per mail account. Servers are written as "host:port security",
# where security is tls, starttls or none.
#
# [[account]]
# email = "me@example.com"
# name = "My Name"                        # sender name on outgoing mail
# label = "Personal"                      # name in the sidebar
# user = "me@example.com"                 # only needed if it differs from the email address
# imap = "imap.example.com:993 tls"
# smtp = "smtp.example.com:465 tls"
# signature = """
# Best regards,
# My Name"""
"#;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct General {
    pub theme: String,
    pub conversations: bool,
    pub preview_lines: i64,
    pub load_remote_images: bool,
    pub notifications: bool,
    pub undo_send_seconds: i64,
    pub offline_days: i64,
    pub check_every_minutes: i64,
}

impl Default for General {
    fn default() -> Self {
        General {
            theme: "system".into(),
            conversations: true,
            preview_lines: 2,
            load_remote_images: false,
            notifications: true,
            undo_send_seconds: 10,
            offline_days: 365,
            check_every_minutes: 5,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub general: General,
    /// Account ids are 0 here; the store assigns them.
    pub accounts: Vec<Account>,
}

pub fn parse_server(s: &str, default: (u16, Security)) -> Result<Server> {
    let bad = || MailError::invalid(format!("“{s}” is not a server. Write it as \"host:port tls\"."));
    let mut words = s.split_whitespace();
    let address = words.next().ok_or_else(bad)?;
    let (host, port) = match address.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| bad())?),
        None => (address, default.0),
    };
    let security = match words.next().map(str::to_ascii_lowercase).as_deref() {
        None => default.1,
        Some("tls" | "ssl") => Security::Tls,
        Some("starttls") => Security::StartTls,
        Some("none") => Security::None,
        Some(_) => return Err(bad()),
    };
    if host.is_empty() || words.next().is_some() {
        return Err(bad());
    }
    Ok(Server::new(host, port, security))
}

pub fn format_server(s: &Server) -> String {
    let sec = match s.security {
        Security::Tls => "tls",
        Security::StartTls => "starttls",
        Security::None => "none",
    };
    format!("{}:{} {sec}", s.host, s.port)
}

pub fn parse(text: &str) -> Result<Settings> {
    let doc: DocumentMut = text.parse().map_err(|e| MailError::invalid(format!("settings.toml: {e}")))?;
    let mut s = Settings::default();
    if let Some(g) = doc.get("general").and_then(Item::as_table_like) {
        let wrong = |k: &str, want: &str| MailError::invalid(format!("settings.toml: {k} must be {want}."));
        let flag = |k: &str, into: &mut bool| -> Result<()> {
            if let Some(v) = g.get(k) {
                *into = v.as_bool().ok_or_else(|| wrong(k, "true or false"))?;
            }
            Ok(())
        };
        let number = |k: &str, into: &mut i64, min: i64, max: i64| -> Result<()> {
            if let Some(v) = g.get(k) {
                *into = v.as_integer().ok_or_else(|| wrong(k, "a whole number"))?.clamp(min, max);
            }
            Ok(())
        };
        flag("conversations", &mut s.general.conversations)?;
        flag("load_remote_images", &mut s.general.load_remote_images)?;
        flag("notifications", &mut s.general.notifications)?;
        number("preview_lines", &mut s.general.preview_lines, 0, 3)?;
        number("undo_send_seconds", &mut s.general.undo_send_seconds, 0, 60)?;
        number("offline_days", &mut s.general.offline_days, 0, 36500)?;
        number("check_every_minutes", &mut s.general.check_every_minutes, 1, 1440)?;
        if let Some(t) = g.get("theme") {
            match t.as_str() {
                Some(v @ ("system" | "light" | "dark")) => s.general.theme = v.into(),
                _ => return Err(wrong("theme", "\"system\", \"light\" or \"dark\"")),
            }
        }
    }
    if let Some(list) = doc.get("account") {
        let list = list
            .as_array_of_tables()
            .ok_or_else(|| MailError::invalid("settings.toml: accounts are written as [[account]], with two brackets."))?;
        for t in list {
            let get = |k: &str| t.get(k).and_then(Item::as_str).map(str::trim).unwrap_or("").to_string();
            let email = get("email");
            if !crate::compose::is_valid_email(&email) {
                return Err(MailError::invalid(format!("settings.toml: “{email}” is not a valid account email.")));
            }
            if s.accounts.iter().any(|a| a.email.eq_ignore_ascii_case(&email)) {
                return Err(MailError::invalid(format!("settings.toml: {email} is listed twice.")));
            }
            let or = |v: String, d: &str| if v.is_empty() { d.to_string() } else { v };
            s.accounts.push(Account {
                id: 0,
                label: or(get("label"), &email),
                full_name: get("name"),
                username: or(get("user"), &email),
                imap: parse_server(&get("imap"), (993, Security::Tls))?,
                smtp: parse_server(&get("smtp"), (465, Security::Tls))?,
                signature: get("signature"),
                email,
            });
        }
    }
    Ok(s)
}

/// The settings file on disk.
pub struct SettingsFile {
    path: PathBuf,
    state: Mutex<State>,
}

struct State {
    current: Settings,
    /// Compared as a whole: the file is tiny, and time stamps miss quick successive edits.
    text: String,
}

fn io(e: std::io::Error) -> MailError {
    MailError::invalid(format!("settings.toml: {e}"))
}

impl SettingsFile {
    /// Creates the file on first use. A broken file is reported together with default settings,
    /// and is never overwritten.
    pub fn open(path: impl Into<PathBuf>) -> Result<(SettingsFile, Option<MailError>)> {
        let path = path.into();
        if !path.exists() {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(io)?;
            }
            std::fs::write(&path, TEMPLATE).map_err(io)?;
        }
        let text = std::fs::read_to_string(&path).map_err(io)?;
        let (current, problem) = match parse(&text) {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(e)),
        };
        Ok((SettingsFile { path, state: Mutex::new(State { current, text }) }, problem))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self) -> Settings {
        self.state.lock().unwrap().current.clone()
    }

    /// Picks up edits made outside the app. `Ok(None)` when nothing changed.
    pub fn reload_if_changed(&self) -> Result<Option<Settings>> {
        let mut st = self.state.lock().unwrap();
        // An editor may be replacing the file at this very moment; the next look will find it.
        let Ok(text) = std::fs::read_to_string(&self.path) else { return Ok(None) };
        if text == st.text || text.is_empty() {
            return Ok(None);
        }
        st.text = text;
        // Reported even if nothing changed in effect: it may be the repair of a broken file.
        let new = parse(&st.text)?;
        st.current = new.clone();
        Ok(Some(new))
    }

    fn edit(&self, change: impl FnOnce(&mut DocumentMut)) -> Result<Settings> {
        let mut st = self.state.lock().unwrap();
        let text = std::fs::read_to_string(&self.path).map_err(io)?;
        let mut doc: DocumentMut = text.parse().map_err(|e| MailError::invalid(format!("settings.toml: {e}")))?;
        change(&mut doc);
        let new_text = doc.to_string();
        let new = parse(&new_text)?;
        // Replace the file in one step so a crash can never leave half of it behind.
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, &new_text).map_err(io)?;
        std::fs::rename(&tmp, &self.path).map_err(io)?;
        st.text = new_text;
        st.current = new.clone();
        Ok(new)
    }

    pub fn set_general(&self, g: &General) -> Result<Settings> {
        self.edit(|doc| {
            let t = doc.entry("general").or_insert(Item::Table(Table::new()));
            put(t, "theme", g.theme.as_str().into());
            put(t, "conversations", g.conversations.into());
            put(t, "preview_lines", g.preview_lines.into());
            put(t, "load_remote_images", g.load_remote_images.into());
            put(t, "notifications", g.notifications.into());
            put(t, "undo_send_seconds", g.undo_send_seconds.into());
            put(t, "offline_days", g.offline_days.into());
            put(t, "check_every_minutes", g.check_every_minutes.into());
        })
    }

    /// Adds the account or updates the one with the same email address.
    pub fn save_account(&self, a: &Account) -> Result<Settings> {
        self.edit(|doc| {
            let list = doc.entry("account").or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
            let Some(list) = list.as_array_of_tables_mut() else { return };
            let pos = list.iter().position(|t| email_of(t).eq_ignore_ascii_case(&a.email));
            if pos.is_none() {
                list.push(Table::new());
            }
            let i = pos.unwrap_or(list.len() - 1);
            let Some(t) = list.get_mut(i) else { return };
            let mut set = |k: &str, v: &str| match t.get_mut(k) {
                Some(old) if old.as_str() == Some(v) => {}
                Some(old) => replace(old, v.into()),
                None => {
                    t.insert(k, value(v));
                }
            };
            set("email", &a.email);
            set("name", &a.full_name);
            set("label", &a.label);
            set("user", &a.username);
            set("imap", &format_server(&a.imap));
            set("smtp", &format_server(&a.smtp));
            set("signature", &a.signature);
        })
    }

    pub fn remove_account(&self, email: &str) -> Result<Settings> {
        self.edit(|doc| {
            if let Some(list) = doc.get_mut("account").and_then(Item::as_array_of_tables_mut) {
                list.retain(|t| !email_of(t).eq_ignore_ascii_case(email));
            }
        })
    }
}

fn email_of(t: &Table) -> &str {
    t.get("email").and_then(Item::as_str).unwrap_or("").trim()
}

/// Changes a value but keeps the comment behind it.
fn replace(old: &mut Item, new: toml_edit::Value) {
    let decor = old.as_value().map(|v| v.decor().clone());
    let mut new = new;
    if let Some(d) = decor {
        *new.decor_mut() = d;
    }
    *old = Item::Value(new);
}

fn put(table: &mut Item, key: &str, new: toml_edit::Value) {
    match table.get_mut(key) {
        Some(old) => replace(old, new),
        None => table[key] = Item::Value(new),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(email: &str) -> Account {
        Account {
            id: 0,
            label: "Work".into(),
            email: email.into(),
            full_name: "Ünal \"X\"".into(),
            username: email.into(),
            imap: Server::new("imap.x.com", 993, Security::Tls),
            smtp: Server::new("smtp.x.com", 587, Security::StartTls),
            signature: "Line 1\nLine 2".into(),
        }
    }

    #[test]
    fn repairing_a_broken_file_is_noticed() {
        let d = tempfile::tempdir().unwrap();
        let (f, _) = SettingsFile::open(d.path().join("settings.toml")).unwrap();
        let good = std::fs::read_to_string(f.path()).unwrap();
        std::fs::write(f.path(), format!("{good}\n[broken")).unwrap();
        assert!(f.reload_if_changed().is_err());
        assert!(f.reload_if_changed().unwrap().is_none(), "reported once");
        std::fs::write(f.path(), &good).unwrap();
        assert!(f.reload_if_changed().unwrap().is_some());
    }

    #[test]
    fn template_is_valid_and_matches_the_defaults() {
        assert_eq!(parse(TEMPLATE).unwrap(), Settings::default());
    }

    #[test]
    fn creates_then_reads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/settings.toml");
        let (f, problem) = SettingsFile::open(&p).unwrap();
        assert!(problem.is_none());
        assert_eq!(f.get(), Settings::default());
        assert!(p.exists());
        assert!(f.reload_if_changed().unwrap().is_none());
    }

    #[test]
    fn saving_keeps_comments() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.toml");
        let (f, _) = SettingsFile::open(&p).unwrap();
        let g = General { theme: "dark".into(), undo_send_seconds: 30, ..General::default() };
        f.set_general(&g).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("theme = \"dark\"              # \"system\", \"light\" or \"dark\""), "{text}");
        assert!(text.contains("# [[account]]"));
        assert_eq!(parse(&text).unwrap().general, g);
    }

    #[test]
    fn accounts_are_added_updated_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (f, _) = SettingsFile::open(dir.path().join("s.toml")).unwrap();
        f.save_account(&account("a@x.com")).unwrap();
        f.save_account(&account("b@x.com")).unwrap();
        assert_eq!(f.get().accounts, vec![account("a@x.com"), account("b@x.com")]);
        let mut a = account("A@x.com");
        a.label = "Home".into();
        let s = f.save_account(&a).unwrap();
        assert_eq!(s.accounts.len(), 2);
        assert_eq!(s.accounts[0].label, "Home");
        let s = f.remove_account("a@x.com").unwrap();
        assert_eq!(s.accounts, vec![account("b@x.com")]);
        let (again, problem) = SettingsFile::open(f.path()).unwrap();
        assert!(problem.is_none());
        assert_eq!(again.get(), s);
    }

    #[test]
    fn outside_edits_are_noticed_and_mistakes_do_no_harm() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.toml");
        let (f, _) = SettingsFile::open(&p).unwrap();
        std::fs::write(&p, "[general]\nconversations = false\n").unwrap();
        assert!(!f.reload_if_changed().unwrap().unwrap().general.conversations);
        std::fs::write(&p, "[general]\nconversations = maybe\n").unwrap();
        assert!(f.reload_if_changed().is_err());
        assert!(!f.get().general.conversations, "last good settings stay active");
        assert!(f.set_general(&General::default()).is_err(), "a broken file is not overwritten");
        assert!(std::fs::read_to_string(&p).unwrap().contains("maybe"));
    }

    #[test]
    fn helpful_errors() {
        for (text, needle) in [
            ("[general]\ntheme = \"blue\"", "theme"),
            ("[general]\nconversations = 3", "true or false"),
            ("[account]\nemail = \"a@x.com\"", "two brackets"),
            ("[[account]]\nemail = \"nope\"", "nope"),
            ("[[account]]\nemail = \"a@x.com\"\nimap = \"h:abc\"", "h:abc"),
            ("[[account]]\nemail=\"a@x.com\"\nimap=\"h\"\nsmtp=\"h\"\n[[account]]\nemail=\"A@x.com\"\nimap=\"h\"\nsmtp=\"h\"", "twice"),
        ] {
            let e = parse(text).unwrap_err().to_string();
            assert!(e.contains(needle), "{e}");
        }
    }

    #[test]
    fn servers() {
        let d = (993, Security::Tls);
        assert_eq!(parse_server("h", d).unwrap(), Server::new("h", 993, Security::Tls));
        assert_eq!(parse_server("h:143 STARTTLS", d).unwrap(), Server::new("h", 143, Security::StartTls));
        assert_eq!(parse_server("h:1 none", d).unwrap(), Server::new("h", 1, Security::None));
        for bad in ["", ":1", "h:99999", "h tls x", "h:1 foo"] {
            assert!(parse_server(bad, d).is_err(), "{bad}");
        }
        assert_eq!(format_server(&Server::new("h", 1, Security::StartTls)), "h:1 starttls");
    }

    #[test]
    fn numbers_are_clamped() {
        let s = parse("[general]\nundo_send_seconds = 9999\npreview_lines = -3").unwrap();
        assert_eq!((s.general.undo_send_seconds, s.general.preview_lines), (60, 0));
    }
}
