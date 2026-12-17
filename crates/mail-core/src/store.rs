//! The local database: the single source of truth for everything the user sees.
//!
//! A message row knows two places: `folder_id` is where the user sees it, while
//! `srv_folder_id` + `uid` is where the server last had it. User actions change the first at once
//! and queue an operation; the engine makes the second catch up. Everything else (undo, offline
//! use, retries) follows from that split.

use crate::compose::{Draft, DraftFile, FileData};
use crate::model::*;
use crate::text::fold;
use crate::{MailError, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row as SqlRow, Transaction};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

pub struct Store {
    /// All writes, plus reads that must see them.
    write: Mutex<Connection>,
    /// The UI reads here and, thanks to WAL, never waits for a running sync.
    read: Mutex<Connection>,
}

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = r#"
CREATE TABLE accounts(
  id INTEGER PRIMARY KEY, email TEXT NOT NULL UNIQUE COLLATE NOCASE,
  position INTEGER NOT NULL DEFAULT 0, active INTEGER NOT NULL DEFAULT 1);
CREATE TABLE folders(
  id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  path TEXT NOT NULL, display_path TEXT NOT NULL, name TEXT NOT NULL, role TEXT NOT NULL,
  selectable INTEGER NOT NULL DEFAULT 1, holds_all INTEGER NOT NULL DEFAULT 0,
  pending_create INTEGER NOT NULL DEFAULT 0, uidvalidity INTEGER, synced INTEGER NOT NULL DEFAULT 0,
  UNIQUE(account_id, path));
CREATE TABLE messages(
  id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
  srv_folder_id INTEGER, uid INTEGER, message_id TEXT NOT NULL, thread_id INTEGER NOT NULL,
  in_reply_to TEXT NOT NULL DEFAULT '', refs TEXT NOT NULL DEFAULT '', subject TEXT NOT NULL,
  from_name TEXT NOT NULL, from_email TEXT NOT NULL, addresses TEXT NOT NULL,
  date INTEGER NOT NULL, size INTEGER NOT NULL DEFAULT 0,
  seen INTEGER NOT NULL DEFAULT 0, flagged INTEGER NOT NULL DEFAULT 0, answered INTEGER NOT NULL DEFAULT 0,
  draft INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0,
  has_attachments INTEGER NOT NULL DEFAULT 0, has_body INTEGER NOT NULL DEFAULT 0,
  preview TEXT NOT NULL DEFAULT '');
CREATE UNIQUE INDEX messages_uid ON messages(srv_folder_id, uid) WHERE uid IS NOT NULL;
-- Covers the conversation list completely, so listing a mailbox never touches the table itself.
CREATE INDEX messages_list ON messages(folder_id, deleted, thread_id, date, seen, flagged, has_attachments);
CREATE INDEX messages_date ON messages(folder_id, deleted, date);
CREATE INDEX messages_thread ON messages(thread_id);
CREATE INDEX messages_mid ON messages(account_id, message_id);
CREATE INDEX messages_flagged ON messages(flagged) WHERE flagged = 1;
CREATE TABLE bodies(msg_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, raw BLOB NOT NULL);
CREATE TABLE thread_refs(
  account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE, ref TEXT NOT NULL,
  thread_id INTEGER NOT NULL, PRIMARY KEY(account_id, ref)) WITHOUT ROWID;
CREATE INDEX thread_refs_thread ON thread_refs(thread_id);
CREATE TABLE counters(name TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
INSERT INTO counters VALUES('thread', 0);
CREATE TABLE ops(
  id INTEGER PRIMARY KEY AUTOINCREMENT, account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  msg_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0);
CREATE INDEX ops_msg ON ops(msg_id);
CREATE TABLE outbox(
  id INTEGER PRIMARY KEY AUTOINCREMENT, account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  state TEXT NOT NULL, send_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT NOT NULL DEFAULT '', draft TEXT NOT NULL, recipients TEXT NOT NULL, raw BLOB NOT NULL,
  private_copy BLOB NOT NULL);
CREATE TABLE drafts(id TEXT PRIMARY KEY, updated INTEGER NOT NULL, json TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE draft_files(
  id INTEGER PRIMARY KEY AUTOINCREMENT, draft_id TEXT NOT NULL, name TEXT NOT NULL, mime TEXT NOT NULL,
  cid TEXT NOT NULL, data BLOB NOT NULL);
CREATE INDEX draft_files_draft ON draft_files(draft_id);
CREATE TABLE contacts(
  email TEXT PRIMARY KEY COLLATE NOCASE, name TEXT NOT NULL, search TEXT NOT NULL,
  score INTEGER NOT NULL DEFAULT 0, last INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
CREATE VIRTUAL TABLE fts USING fts5(subject, sender, recipients, body, content='', contentless_delete=1,
  tokenize='unicode61 remove_diacritics 2', prefix='2 3');
"#;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Addresses {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    r: Vec<Addr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    t: Vec<Addr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    c: Vec<Addr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    b: Vec<Addr>,
}

const META: &str = "m.id, m.account_id, m.folder_id, m.thread_id, m.message_id, m.in_reply_to, m.refs, m.subject, \
  m.from_name, m.from_email, m.addresses, m.date, m.size, m.seen, m.flagged, m.answered, m.draft, \
  m.has_attachments, m.has_body, m.preview, m.srv_folder_id, m.uid";

fn meta(r: &SqlRow) -> rusqlite::Result<MessageMeta> {
    let a: Addresses = serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default();
    let refs: String = r.get(6)?;
    Ok(MessageMeta {
        id: r.get(0)?,
        account_id: r.get(1)?,
        folder_id: r.get(2)?,
        thread_id: r.get(3)?,
        message_id: r.get(4)?,
        in_reply_to: r.get(5)?,
        references: refs.split_whitespace().map(String::from).collect(),
        subject: r.get(7)?,
        from: Addr { name: r.get(8)?, email: r.get(9)? },
        reply_to: a.r,
        to: a.t,
        cc: a.c,
        bcc: a.b,
        date: r.get(11)?,
        size: r.get(12)?,
        seen: r.get(13)?,
        flagged: r.get(14)?,
        answered: r.get(15)?,
        draft: r.get(16)?,
        has_attachments: r.get(17)?,
        has_body: r.get(18)?,
        preview: r.get(19)?,
        srv_folder_id: r.get(20)?,
        uid: r.get(21)?,
    })
}

/// Copies of message `?1` in a mailbox that holds everything (Gmail's All Mail).
const COPIES: &str = "SELECT o.id FROM messages m JOIN messages o ON o.account_id = m.account_id AND o.message_id = m.message_id \
  JOIN folders f ON f.id = o.srv_folder_id WHERE m.id = ?1 AND o.id <> m.id AND m.message_id <> '' AND f.holds_all = 1";

/// True for messages in a catch-all mailbox that are also somewhere else.
const IS_COPY: &str = "(EXISTS(SELECT 1 FROM folders hf WHERE hf.id = m.folder_id AND hf.holds_all = 1) AND m.message_id <> '' AND \
  EXISTS(SELECT 1 FROM messages o JOIN folders of ON of.id = o.folder_id WHERE o.account_id = m.account_id \
  AND o.message_id = m.message_id AND o.id <> m.id AND o.deleted = 0 AND of.holds_all = 0))";

/// `?,?,?`
fn marks(n: usize) -> String {
    let mut s = "?,".repeat(n);
    s.pop();
    s
}

/// Result of merging a batch of server messages.
#[derive(Debug, Default, PartialEq)]
pub struct Inserted {
    pub new_ids: Vec<i64>,
    /// Local messages that turned out to be these server messages.
    pub adopted: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerFolder {
    pub path: String,
    pub display_path: String,
    pub role: Role,
    pub selectable: bool,
    pub holds_all: bool,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| MailError::invalid(e.to_string()))?;
        }
        let mut write = Self::connect(path)?;
        let version: i64 = write.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(MailError::invalid("The mail database was created by a newer version of Mail."));
        }
        if version == 0 {
            let tx = write.transaction()?;
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        }
        let read = Self::connect(path)?;
        read.pragma_update(None, "query_only", true)?;
        Ok(Store { write: Mutex::new(write), read: Mutex::new(read) })
    }

    fn connect(path: &Path) -> Result<Connection> {
        let c = Connection::open(path)?;
        c.busy_timeout(Duration::from_secs(10))?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        c.pragma_update(None, "synchronous", "NORMAL")?;
        c.pragma_update(None, "foreign_keys", true)?;
        c.pragma_update(None, "temp_store", "MEMORY")?;
        c.pragma_update(None, "cache_size", -65536)?;
        c.pragma_update(None, "mmap_size", 1i64 << 30)?;
        c.set_prepared_statement_cache_capacity(128);
        Ok(c)
    }

    fn w(&self) -> MutexGuard<'_, Connection> {
        self.write.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn r(&self) -> MutexGuard<'_, Connection> {
        self.read.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- accounts ------------------------------------------------------------------------

    /// Matches the accounts in the settings file to rows here and returns them with ids.
    /// Mail of accounts that are no longer listed is hidden, not deleted.
    pub fn sync_accounts(&self, accounts: &[Account]) -> Result<Vec<Account>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        tx.execute("UPDATE accounts SET active = 0", [])?;
        let mut out = Vec::new();
        for (i, a) in accounts.iter().enumerate() {
            let id = tx.query_row(
                "INSERT INTO accounts(email, position, active) VALUES(?1, ?2, 1)
                 ON CONFLICT(email) DO UPDATE SET position = ?2, active = 1 RETURNING id",
                params![a.email, i as i64],
                |r| r.get(0),
            )?;
            out.push(Account { id, ..a.clone() });
        }
        tx.commit()?;
        Ok(out)
    }

    pub fn delete_account(&self, email: &str) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        tx.execute(
            "DELETE FROM fts WHERE rowid IN (SELECT m.id FROM messages m JOIN accounts a ON a.id = m.account_id WHERE a.email = ?1)",
            [email],
        )?;
        tx.execute("DELETE FROM accounts WHERE email = ?1", [email])?;
        tx.commit()?;
        Ok(())
    }

    // ---- folders -------------------------------------------------------------------------

    pub fn folders(&self) -> Result<Vec<Folder>> {
        Self::folders_on(&self.r(), None)
    }

    pub fn account_folders(&self, account_id: i64) -> Result<Vec<Folder>> {
        Self::folders_on(&self.w(), Some(account_id))
    }

    fn folders_on(c: &Connection, account: Option<i64>) -> Result<Vec<Folder>> {
        let mut st = c.prepare_cached(
            "SELECT f.id, f.account_id, f.path, f.display_path, f.name, f.role, f.selectable, f.holds_all,
                    f.pending_create, f.uidvalidity, f.synced,
                    (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id AND m.deleted = 0),
                    (SELECT COUNT(*) FROM messages m WHERE m.folder_id = f.id AND m.deleted = 0 AND m.seen = 0)
             FROM folders f JOIN accounts a ON a.id = f.account_id
             WHERE a.active = 1 AND (?1 IS NULL OR f.account_id = ?1)
             ORDER BY a.position, f.display_path COLLATE NOCASE",
        )?;
        let rows = st.query_map([account], |r| {
            Ok(Folder {
                id: r.get(0)?,
                account_id: r.get(1)?,
                path: r.get(2)?,
                display_path: r.get(3)?,
                name: r.get(4)?,
                role: Role::parse(&r.get::<_, String>(5)?),
                selectable: r.get(6)?,
                holds_all: r.get(7)?,
                pending_create: r.get(8)?,
                uidvalidity: r.get(9)?,
                synced: r.get(10)?,
                total: r.get(11)?,
                unread: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn folder(&self, id: i64) -> Result<Option<Folder>> {
        let c = self.w();
        let account: Option<i64> =
            c.query_row("SELECT account_id FROM folders WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let Some(account) = account else { return Ok(None) };
        Ok(Self::folders_on(&c, Some(account))?.into_iter().find(|f| f.id == id))
    }

    /// Makes the folder list match the server. Returns whether anything changed.
    pub fn replace_folders(&self, account_id: i64, server: &[ServerFolder]) -> Result<bool> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut changed = false;
        for f in server {
            let name = f.display_path.rsplit('/').next().unwrap_or(&f.display_path);
            changed |= tx.execute(
                "INSERT INTO folders(account_id, path, display_path, name, role, selectable, holds_all)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(account_id, path) DO UPDATE SET
                   display_path = ?3, name = ?4, role = ?5, selectable = ?6, holds_all = ?7, pending_create = 0
                 WHERE display_path <> ?3 OR role <> ?5 OR selectable <> ?6 OR holds_all <> ?7 OR pending_create <> 0",
                params![account_id, f.path, f.display_path, name, f.role.as_str(), f.selectable, f.holds_all],
            )? > 0;
        }
        let known: HashSet<&str> = server.iter().map(|f| f.path.as_str()).collect();
        let gone: Vec<i64> = {
            let mut st =
                tx.prepare("SELECT id, path FROM folders WHERE account_id = ?1 AND pending_create = 0")?;
            let rows = st.query_map([account_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .filter(|(_, p)| !known.contains(p.as_str()))
                .map(|(id, _)| id)
                .collect()
        };
        for id in gone {
            tx.execute("DELETE FROM fts WHERE rowid IN (SELECT id FROM messages WHERE folder_id = ?1)", [id])?;
            tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
            changed = true;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The folder for a role. Missing ones are created here now and on the server when needed.
    pub fn ensure_role(&self, account_id: i64, role: Role) -> Result<i64> {
        let folders = self.account_folders(account_id)?;
        if let Some(f) = folders.iter().find(|f| f.role == role && f.selectable) {
            return Ok(f.id);
        }
        // Servers that keep everything below INBOX refuse folders next to it.
        let below = |sep: char| {
            let p = format!("INBOX{sep}");
            let mut rest = folders.iter().filter(|f| f.role != Role::Inbox).peekable();
            rest.peek().is_some() && rest.all(|f| f.path.to_uppercase().starts_with(&p))
        };
        let name = role.default_name();
        let path = if below('.') {
            format!("INBOX.{name}")
        } else if below('/') {
            format!("INBOX/{name}")
        } else {
            name.to_string()
        };
        let c = self.w();
        Ok(c.query_row(
            "INSERT INTO folders(account_id, path, display_path, name, role, pending_create) VALUES(?1, ?2, ?3, ?3, ?4, 1)
             ON CONFLICT(account_id, path) DO UPDATE SET role = ?4 RETURNING id",
            params![account_id, path, name, role.as_str()],
            |r| r.get(0),
        )?)
    }

    pub fn folder_created(&self, id: i64) -> Result<()> {
        self.w().execute("UPDATE folders SET pending_create = 0 WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn set_synced(&self, id: i64) -> Result<()> {
        self.w().execute("UPDATE folders SET synced = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Called after SELECT. If the server renumbered the mailbox, what we know of it is void.
    pub fn check_uidvalidity(&self, folder_id: i64, value: u32) -> Result<bool> {
        let mut c = self.w();
        let old: Option<u32> = c.query_row("SELECT uidvalidity FROM folders WHERE id = ?1", [folder_id], |r| r.get(0))?;
        if old == Some(value) {
            return Ok(false);
        }
        let tx = c.transaction()?;
        if old.is_some() {
            tx.execute(
                "DELETE FROM fts WHERE rowid IN (SELECT id FROM messages WHERE srv_folder_id = ?1 AND uid IS NOT NULL)",
                [folder_id],
            )?;
            tx.execute("DELETE FROM messages WHERE srv_folder_id = ?1 AND uid IS NOT NULL", [folder_id])?;
        }
        tx.execute("UPDATE folders SET uidvalidity = ?2, synced = 0 WHERE id = ?1", params![folder_id, value])?;
        tx.commit()?;
        Ok(old.is_some())
    }

    // ---- merging server state --------------------------------------------------------------

    pub fn uids(&self, folder_id: i64) -> Result<HashSet<u32>> {
        let c = self.w();
        let mut st = c.prepare_cached("SELECT uid FROM messages WHERE srv_folder_id = ?1 AND uid IS NOT NULL")?;
        let rows = st.query_map([folder_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn insert_incoming(&self, folder_id: i64, batch: &[Incoming]) -> Result<Inserted> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let (account_id, role): (i64, String) =
            tx.query_row("SELECT account_id, role FROM folders WHERE id = ?1", [folder_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Inserted::default();
        for m in batch {
            let e = &m.envelope;
            if !e.message_id.is_empty() {
                // A message we moved or uploaded ourselves: attach the uid instead of duplicating it.
                let ours: Option<i64> = tx
                    .prepare_cached(
                        "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 AND srv_folder_id = ?3 AND uid IS NULL
                         ORDER BY id LIMIT 1",
                    )?
                    .query_row(params![account_id, e.message_id, folder_id], |r| r.get(0))
                    .optional()?;
                if let Some(id) = ours {
                    let taken: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM messages WHERE srv_folder_id = ?1 AND uid = ?2)",
                        params![folder_id, m.uid],
                        |r| r.get(0),
                    )?;
                    if !taken {
                        tx.execute("UPDATE messages SET uid = ?2 WHERE id = ?1", params![id, m.uid])?;
                        out.adopted += 1;
                        continue;
                    }
                }
            }
            if let Some(id) = insert_message(&tx, account_id, folder_id, Some(m.uid), m.size, m.flags, e)? {
                out.new_ids.push(id);
            }
            learn_contacts(&tx, e, role == "sent")?;
        }
        tx.commit()?;
        Ok(out)
    }

    /// Removes messages the server no longer has. Returns how many.
    pub fn remove_uids(&self, folder_id: i64, gone: &[u32]) -> Result<usize> {
        if gone.is_empty() {
            return Ok(0);
        }
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut n = 0;
        {
            let mut find = tx.prepare("SELECT id FROM messages WHERE srv_folder_id = ?1 AND uid = ?2")?;
            for uid in gone {
                let Some(id) = find.query_row(params![folder_id, uid], |r| r.get::<_, i64>(0)).optional()? else { continue };
                n += 1;
                // With changes still queued it may well be our own move whose confirmation got lost.
                // Keep the message; playing the queue finds out where it is.
                let kept = tx.execute(
                    "UPDATE messages SET uid = NULL WHERE id = ?1 AND EXISTS(SELECT 1 FROM ops WHERE msg_id = ?1)",
                    [id],
                )?;
                if kept == 0 {
                    delete_row(&tx, id)?;
                }
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// After a complete pass over a mailbox, local copies still without a uid were replaced by
    /// what the pass found.
    pub fn drop_unmatched(&self, folder_id: i64) -> Result<usize> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let ids: Vec<i64> = {
            let mut st = tx.prepare(
                "SELECT id FROM messages m WHERE srv_folder_id = ?1 AND uid IS NULL
                 AND NOT EXISTS(SELECT 1 FROM ops WHERE msg_id = m.id)",
            )?;
            let rows = st.query_map([folder_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for &id in &ids {
            // The server may have matched it to a copy that was already there: hand over the content.
            let heir: Option<i64> = tx
                .query_row(
                    "SELECT o.id FROM messages m JOIN messages o ON o.account_id = m.account_id AND o.message_id = m.message_id
                     AND o.srv_folder_id = m.srv_folder_id WHERE m.id = ?1 AND m.message_id <> '' AND o.uid IS NOT NULL AND o.has_body = 0",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(heir) = heir {
                if tx.execute("UPDATE bodies SET msg_id = ?2 WHERE msg_id = ?1", [id, heir])? > 0 {
                    tx.execute(
                        "UPDATE messages SET has_body = 1, preview = (SELECT preview FROM messages WHERE id = ?1) WHERE id = ?2",
                        [id, heir],
                    )?;
                }
            }
            delete_row(&tx, id)?;
        }
        tx.commit()?;
        Ok(ids.len())
    }

    /// Applies server flags, except where the user's own change is still on its way.
    pub fn update_flags(&self, folder_id: i64, flags: &[(u32, Flags)]) -> Result<usize> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut n = 0;
        {
            let mut st = tx.prepare_cached(
                "UPDATE messages SET seen = ?3, flagged = ?4, answered = ?5
                 WHERE srv_folder_id = ?1 AND uid = ?2 AND (seen <> ?3 OR flagged <> ?4 OR answered <> ?5)
                 AND NOT EXISTS(SELECT 1 FROM ops WHERE msg_id = messages.id)",
            )?;
            for (uid, f) in flags {
                n += st.execute(params![folder_id, uid, f.seen, f.flagged, f.answered])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    // ---- bodies ---------------------------------------------------------------------------

    pub fn save_body(&self, id: i64, raw: &[u8]) -> Result<()> {
        // Parse before taking the lock; large messages take a while.
        let parsed = crate::mime::parse(raw);
        let (text, attachments) = parsed
            .as_ref()
            .map(|m| (crate::mime::searchable_text(m), !crate::mime::attachments_of(m).is_empty()))
            .unwrap_or_default();
        let preview = crate::mime::preview(&text);
        let mut c = self.w();
        let tx = c.transaction()?;
        let n = tx.execute(
            "UPDATE messages SET has_body = 1, preview = ?2, has_attachments = ?3 WHERE id = ?1",
            params![id, preview, attachments],
        )?;
        if n > 0 {
            tx.execute("INSERT OR REPLACE INTO bodies(msg_id, raw) VALUES(?1, ?2)", params![id, raw])?;
            index(&tx, id, &text)?;
            let copies: Vec<i64> = {
                let mut st = tx.prepare_cached(COPIES)?;
                let rows = st.query_map([id], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for copy in copies {
                tx.execute(
                    "UPDATE messages SET preview = ?2, has_attachments = ?3 WHERE id = ?1",
                    params![copy, preview, attachments],
                )?;
                index(&tx, copy, &text)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The complete message, also found through another copy of it (Gmail keeps several).
    pub fn body(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .r()
            .prepare_cached(
                "SELECT raw FROM bodies WHERE msg_id = ?1
                 UNION ALL
                 SELECT b.raw FROM messages m JOIN messages o ON o.account_id = m.account_id AND o.message_id = m.message_id
                   JOIN bodies b ON b.msg_id = o.id WHERE m.id = ?1 AND m.message_id <> '' LIMIT 1",
            )?
            .query_row([id], |r| r.get(0))
            .optional()?)
    }

    /// Messages whose content should be downloaded ahead of time: newest first.
    pub fn bodies_wanted(&self, account_id: i64, since: i64, max_size: i64, limit: i64) -> Result<Vec<(i64, i64, u32, i64)>> {
        let c = self.w();
        let mut st = c.prepare_cached(&format!(
            "SELECT m.id, m.srv_folder_id, m.uid, m.size FROM messages m JOIN folders f ON f.id = m.srv_folder_id
             WHERE m.account_id = ?1 AND m.has_body = 0 AND m.uid IS NOT NULL AND m.deleted = 0 AND m.date >= ?2
               AND m.size <= ?3 AND NOT {IS_COPY}
             ORDER BY (f.role IN ('junk', 'trash')), m.date DESC LIMIT ?4"
        ))?;
        let rows =
            st.query_map(params![account_id, since, max_size, limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- reading for the UI -----------------------------------------------------------------

    pub fn message(&self, id: i64) -> Result<Option<MessageMeta>> {
        let c = self.w();
        let mut st = c.prepare_cached(&format!("SELECT {META} FROM messages m WHERE m.id = ?1"))?;
        Ok(st.query_row([id], meta).optional()?)
    }

    /// The messages of a conversation, oldest first. `from_folder` decides whether deleted or
    /// junk mail belongs to it: only when the user is looking at that mailbox.
    pub fn thread(&self, thread_id: i64, from_folder: Option<i64>) -> Result<Vec<MessageMeta>> {
        let c = self.r();
        let mut st = c.prepare_cached(&format!(
            "SELECT {META} FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.thread_id = ?1 AND m.deleted = 0 AND (f.role NOT IN ('trash', 'junk') OR f.id = ?2)
             ORDER BY m.date, f.holds_all, m.id"
        ))?;
        let all = st.query_map(params![thread_id, from_folder], meta)?.collect::<rusqlite::Result<Vec<_>>>()?;
        // The same message can be in several mailboxes. Prefer the copy being looked at.
        let mut out: Vec<MessageMeta> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        for m in all {
            match seen.get(&m.message_id) {
                Some(&i) if !m.message_id.is_empty() => {
                    if Some(m.folder_id) == from_folder && Some(out[i].folder_id) != from_folder {
                        out[i] = m;
                    }
                }
                _ => {
                    seen.insert(m.message_id.clone(), out.len());
                    out.push(m);
                }
            }
        }
        Ok(out)
    }

    pub fn by_message_id(&self, account_id: i64, message_id: &str) -> Result<Vec<i64>> {
        let c = self.w();
        let mut st = c.prepare_cached("SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 AND deleted = 0")?;
        let rows = st.query_map(params![account_id, message_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn list(&self, view: &View, offset: i64, limit: i64) -> Result<Page> {
        let guard = self.r();
        // One snapshot for all the queries below, however busy the sync is.
        let c = guard.unchecked_transaction()?;
        let Some(f) = Filter::build(&c, view)? else {
            return Ok(Page { total: 0, unread: 0, rows: vec![] });
        };
        let w = &f.sql;
        let counts = if view.threaded {
            format!("SELECT COUNT(*), COALESCE(SUM(u), 0) FROM (SELECT SUM(m.seen = 0) u FROM messages m WHERE {w} GROUP BY m.thread_id)")
        } else {
            format!("SELECT COUNT(*), COALESCE(SUM(m.seen = 0), 0) FROM messages m WHERE {w}")
        };
        let (total, unread): (i64, i64) =
            c.prepare_cached(&counts)?.query_row(params_from_iter(&f.params), |r| Ok((r.get(0)?, r.get(1)?)))?;

        // With a single MAX(), SQLite takes the other columns from the row that has the maximum.
        let sql = if view.threaded {
            format!(
                "SELECT m.thread_id, m.id, MAX(m.date) d, SUM(m.seen = 0) > 0, SUM(m.flagged) > 0, SUM(m.has_attachments) > 0
                 FROM messages m WHERE {w} GROUP BY m.thread_id ORDER BY d DESC, m.thread_id DESC LIMIT {limit} OFFSET {offset}"
            )
        } else {
            format!(
                "SELECT m.id, m.id, m.date, m.seen = 0, m.flagged, m.has_attachments
                 FROM messages m WHERE {w} ORDER BY m.date DESC, m.id DESC LIMIT {limit} OFFSET {offset}"
            )
        };
        type Head = (i64, i64, bool, bool, bool);
        let heads: Vec<Head> = {
            let mut st = c.prepare_cached(&sql)?;
            let rows = st.query_map(params_from_iter(&f.params), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut rows = Vec::with_capacity(heads.len());
        let mut newest = c.prepare_cached(&format!("SELECT {META} FROM messages m WHERE m.id = ?1"))?;
        // One query for the whole page; left alone, the planner would scan the mailbox for each row.
        let mut members: HashMap<i64, Vec<(i64, Addr)>> = HashMap::new();
        if view.threaded && !heads.is_empty() {
            let mut p = f.params.clone();
            p.extend(heads.iter().map(|h| h.0.into()));
            let mut st = c.prepare(&format!(
                "SELECT m.thread_id, m.id, m.from_name, m.from_email FROM messages m INDEXED BY messages_thread
                 WHERE {w} AND m.thread_id IN ({}) ORDER BY m.date DESC, m.id DESC",
                marks(heads.len())
            ))?;
            let found = st.query_map(params_from_iter(&p), |r| {
                Ok((r.get::<_, i64>(0)?, (r.get::<_, i64>(1)?, Addr { name: r.get(2)?, email: r.get(3)? })))
            })?;
            for row in found {
                let (thread, member) = row?;
                members.entry(thread).or_default().push(member);
            }
        }
        let mut size = c.prepare_cached(
            "SELECT COUNT(DISTINCT CASE WHEN m.message_id = '' THEN m.id ELSE m.message_id END)
             FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.thread_id = ?1 AND m.deleted = 0 AND (f.role NOT IN ('trash', 'junk') OR f.id = ?2)",
        )?;
        let mut folder_role = c.prepare_cached("SELECT role FROM folders WHERE id = ?1")?;
        for (key, id, unread, flagged, has_attachments) in heads {
            let m = newest.query_row([id], meta)?;
            let mut ids = vec![id];
            let mut names: Vec<String> = vec![m.from.display().to_string()];
            let mut count = 1;
            if view.threaded {
                let list = members.remove(&key).unwrap_or_default();
                ids = list.iter().map(|x| x.0).collect();
                for (_, a) in &list {
                    let n = a.display();
                    if names.len() < 4 && !names.iter().any(|x| x == n) {
                        names.push(n.to_string());
                    }
                }
                count = size.query_row([key, m.folder_id], |r| r.get(0))?;
            }
            let role: String = folder_role.query_row([m.folder_id], |r| r.get(0))?;
            let senders = if matches!(role.as_str(), "sent" | "drafts") {
                // In these mailboxes the interesting people are the recipients.
                let to: Vec<&str> = m.to.iter().chain(&m.cc).chain(&m.bcc).map(Addr::display).collect();
                to.join(", ")
            } else {
                names.join(", ")
            };
            rows.push(Row {
                key,
                ids,
                folder_id: m.folder_id,
                account_id: m.account_id,
                senders,
                subject: m.subject,
                preview: m.preview,
                date: m.date,
                unread,
                flagged,
                answered: m.answered,
                has_attachments,
                count,
            });
        }
        Ok(Page { total, unread, rows })
    }

    /// Every message id in a view, for "select all".
    pub fn all_ids(&self, view: &View) -> Result<Vec<i64>> {
        let c = self.r();
        let Some(f) = Filter::build(&c, view)? else { return Ok(vec![]) };
        let mut st = c.prepare(&format!("SELECT m.id FROM messages m WHERE {} ORDER BY m.date DESC, m.id DESC", f.sql))?;
        let rows = st.query_map(params_from_iter(&f.params), |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn flagged_count(&self) -> Result<i64> {
        Ok(self.r().query_row(
            &format!(
                "SELECT COUNT(*) FROM messages m JOIN folders f ON f.id = m.folder_id JOIN accounts a ON a.id = m.account_id
                 WHERE m.flagged = 1 AND m.deleted = 0 AND a.active = 1 AND f.role NOT IN ('trash', 'junk') AND NOT {IS_COPY}"
            ),
            [],
            |r| r.get(0),
        )?)
    }

    pub fn suggest_contacts(&self, typed: &str, limit: i64) -> Result<Vec<Addr>> {
        let q = fold(typed.trim());
        if q.is_empty() {
            return Ok(vec![]);
        }
        let esc = q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        let c = self.r();
        let mut st = c.prepare_cached(
            "SELECT name, email FROM contacts WHERE search LIKE ?1 ESCAPE '\\' OR search LIKE ?2 ESCAPE '\\'
             ORDER BY score DESC, last DESC LIMIT ?3",
        )?;
        let rows = st.query_map(params![format!("{esc}%"), format!("% {esc}%"), limit], |r| {
            Ok(Addr { name: r.get(0)?, email: r.get(1)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- user actions -----------------------------------------------------------------------

    /// Returns the messages that really changed.
    pub fn set_flag(&self, ids: &[i64], flag: Flag, value: bool) -> Result<Vec<i64>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let mut changed = Vec::new();
        let col = flag.column();
        for &id in ids {
            let n = tx
                .prepare_cached(&format!("UPDATE messages SET {col} = ?2 WHERE id = ?1 AND {col} <> ?2"))?
                .execute(params![id, value])?;
            if n == 0 {
                continue;
            }
            changed.push(id);
            // Gmail keeps the flags of its All Mail copy in step by itself; show that right away.
            tx.prepare_cached(&format!(
                "UPDATE messages SET {col} = ?2 WHERE id IN ({COPIES})"
            ))?
            .execute(params![id, value])?;
            let opposite = serde_json::to_string(&OpKind::Flag { flag, value: !value }).unwrap_or_default();
            let undone = tx
                .prepare_cached("DELETE FROM ops WHERE msg_id = ?1 AND kind = ?2 AND attempts = 0")?
                .execute(params![id, opposite])?;
            if undone == 0 {
                queue(&tx, id, &OpKind::Flag { flag, value })?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Moves within the account of each message. Returns `(id, previous folder)` for undo.
    pub fn move_to_folder(&self, ids: &[i64], dest: i64) -> Result<Vec<(i64, i64)>> {
        let mut c = self.w();
        let tx = c.transaction()?;
        let (account, role): (i64, String) = tx.query_row(
            "SELECT account_id, role FROM folders WHERE id = ?1 AND selectable = 1",
            [dest],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let discards = matches!(role.as_str(), "trash" | "junk");
        let mut moved = Vec::new();
        for &id in ids {
            let row: Option<(i64, i64)> = tx
                .prepare_cached("SELECT account_id, folder_id FROM messages WHERE id = ?1 AND deleted = 0")?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            match row {
                Some((a, from)) if a == account && from != dest => {
                    tx.execute("UPDATE messages SET folder_id = ?2 WHERE id = ?1", [id, dest])?;
                    queue(&tx, id, &OpKind::Move { dest })?;
                    moved.push((id, from));
                    if discards {
                        let copies: Vec<i64> = {
                            let mut st = tx.prepare_cached(COPIES)?;
                            let rows = st.query_map([id], |r| r.get(0))?;
                            rows.collect::<rusqlite::Result<_>>()?
                        };
                        for c in copies {
                            delete_row(&tx, c)?;
                        }
                    }
                }
                Some((a, _)) if a != account => {
                    return Err(MailError::invalid("Messages can only be moved within their account."));
                }
                _ => {}
            }
        }
        tx.commit()?;
        Ok(moved)
    }

    /// Moves each message to the folder with this role in its own account.
    pub fn move_to_role(&self, ids: &[i64], role: Role) -> Result<Vec<(i64, i64)>> {
        let mut by_account: HashMap<i64, Vec<i64>> = HashMap::new();
        for &id in ids {
            if let Some(m) = self.message(id)? {
                by_account.entry(m.account_id).or_default().push(id);
            }
        }
        let mut out = Vec::new();
        for (account, ids) in by_account {
            let dest = self.ensure_role(account, role)?;
            out.extend(self.move_to_folder(&ids, dest)?);
        }
        Ok(out)
    }

    /// Deletes for good.
    pub fn delete_forever(&self, ids: &[i64]) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        for &id in ids {
            let uploaded: Option<bool> = tx
                .query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM ops WHERE msg_id = m.id AND kind LIKE '%\"append\"%' AND attempts = 0)
                     FROM messages m WHERE id = ?1 AND deleted = 0",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            match uploaded {
                None => {}
                // Never left this computer: nothing to tell the server.
                Some(false) => delete_row(&tx, id)?,
                Some(true) => {
                    tx.execute("UPDATE messages SET deleted = 1 WHERE id = ?1", [id])?;
                    queue(&tx, id, &OpKind::Delete)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores a message created here and queues its upload.
    pub fn add_local(&self, folder_id: i64, raw: &[u8], flags: Flags) -> Result<i64> {
        let e = crate::mime::envelope(raw);
        let id = {
            let mut c = self.w();
            let tx = c.transaction()?;
            let account: i64 = tx.query_row("SELECT account_id FROM folders WHERE id = ?1", [folder_id], |r| r.get(0))?;
            let id = insert_message(&tx, account, folder_id, None, raw.len() as i64, flags, &e)?
                .ok_or_else(|| MailError::invalid("The message could not be stored."))?;
            if !flags.draft {
                learn_contacts(&tx, &e, true)?;
            }
            queue(&tx, id, &OpKind::Append { folder: folder_id })?;
            tx.commit()?;
            id
        };
        self.save_body(id, raw)?;
        Ok(id)
    }

    // ---- the operation queue ------------------------------------------------------------------

    pub fn ops(&self, account_id: i64, limit: i64) -> Result<Vec<Op>> {
        let c = self.w();
        let mut st = c.prepare_cached(
            "SELECT id, account_id, msg_id, kind, attempts FROM ops WHERE account_id = ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = st.query_map([account_id, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get(4)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, account_id, msg_id, kind, attempts) = row?;
            let kind = serde_json::from_str(&kind).map_err(|e| MailError::invalid(e.to_string()))?;
            out.push(Op { id, account_id, msg_id, kind, attempts });
        }
        Ok(out)
    }

    pub fn ops_failed(&self, op_ids: &[i64]) -> Result<()> {
        let c = self.w();
        c.execute(
            &format!("UPDATE ops SET attempts = attempts + 1 WHERE id IN ({})", marks(op_ids.len())),
            params_from_iter(op_ids),
        )?;
        Ok(())
    }

    /// Records the server's side of a finished operation and removes it from the queue.
    pub fn op_done(&self, op: &Op) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        match op.kind {
            OpKind::Flag { .. } => {}
            OpKind::Move { dest } => {
                tx.execute(
                    "UPDATE messages SET srv_folder_id = ?2, uid = NULL WHERE id = ?1 AND srv_folder_id IS NOT NULL AND srv_folder_id <> ?2",
                    [op.msg_id, dest],
                )?;
            }
            OpKind::Append { folder } => {
                tx.execute("UPDATE messages SET srv_folder_id = ?2, uid = NULL WHERE id = ?1", [op.msg_id, folder])?;
            }
            OpKind::Delete => delete_row(&tx, op.msg_id)?,
        }
        tx.execute("DELETE FROM ops WHERE id = ?1", [op.id])?;
        tx.commit()?;
        Ok(())
    }

    /// Gives up on an operation and shows the message where the server has it.
    pub fn op_abandoned(&self, op: &Op) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM ops WHERE id = ?1", [op.id])?;
        match op.kind {
            OpKind::Move { .. } => {
                tx.execute(
                    "UPDATE messages SET folder_id = srv_folder_id WHERE id = ?1 AND srv_folder_id IS NOT NULL",
                    [op.msg_id],
                )?;
            }
            OpKind::Delete => {
                tx.execute("UPDATE messages SET deleted = 0 WHERE id = ?1", [op.msg_id])?;
            }
            // The flag comes back with the next sync; an upload stays available locally.
            OpKind::Flag { .. } | OpKind::Append { .. } => {}
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_uid(&self, id: i64, uid: u32) -> Result<()> {
        self.w().execute(
            "UPDATE messages SET uid = ?2 WHERE id = ?1 AND NOT EXISTS
             (SELECT 1 FROM messages o WHERE o.srv_folder_id = messages.srv_folder_id AND o.uid = ?2)",
            params![id, uid],
        )?;
        Ok(())
    }

    // ---- drafts -----------------------------------------------------------------------------

    pub fn save_draft(&self, d: &Draft, now: i64) -> Result<()> {
        let json = serde_json::to_string(d).map_err(|e| MailError::invalid(e.to_string()))?;
        self.w().execute("INSERT OR REPLACE INTO drafts(id, updated, json) VALUES(?1, ?2, ?3)", params![d.id, now, json])?;
        Ok(())
    }

    pub fn drafts(&self) -> Result<Vec<Draft>> {
        let c = self.w();
        let mut st = c.prepare("SELECT json FROM drafts ORDER BY updated")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.iter().filter_map(|j| serde_json::from_str(j).ok()).collect())
    }

    pub fn draft(&self, id: &str) -> Result<Option<Draft>> {
        Ok(self.drafts()?.into_iter().find(|d| d.id == id))
    }

    /// Forgets the autosaved copy together with its files.
    pub fn drop_draft(&self, id: &str) -> Result<()> {
        let mut c = self.w();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM drafts WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM draft_files WHERE draft_id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn add_draft_file(&self, draft_id: &str, name: &str, mime: &str, cid: &str, data: &[u8]) -> Result<DraftFile> {
        let c = self.w();
        c.execute(
            "INSERT INTO draft_files(draft_id, name, mime, cid, data) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![draft_id, name, mime, cid, data],
        )?;
        Ok(DraftFile {
            id: c.last_insert_rowid(),
            name: name.into(),
            mime: mime.into(),
            size: data.len(),
            inline: !cid.is_empty(),
        })
    }

    /// Removes files of drafts that were opened but never saved. Only safe while no composer is open.
    pub fn clean_files(&self) -> Result<usize> {
        let mut keep: Vec<String> = self.drafts()?.into_iter().map(|d| d.id).collect();
        keep.extend(self.outbox()?.into_iter().map(|o| o.draft.id));
        let c = self.w();
        Ok(c.execute(
            &format!("DELETE FROM draft_files WHERE draft_id NOT IN ({})", marks(keep.len())),
            params_from_iter(keep),
        )?)
    }

    pub fn draft_file(&self, id: i64) -> Result<Option<FileData>> {
        Ok(self
            .w()
            .query_row("SELECT id, name, mime, cid, data FROM draft_files WHERE id = ?1", [id], file_row)
            .optional()?)
    }

    /// Files of a draft: the attachments it still lists, and every inline image.
    pub fn draft_files(&self, d: &Draft) -> Result<Vec<FileData>> {
        let c = self.w();
        let mut st = c.prepare("SELECT id, name, mime, cid, data FROM draft_files WHERE draft_id = ?1 ORDER BY id")?;
        let all = st.query_map([&d.id], file_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(all.into_iter().filter(|f| !f.cid.is_empty() || d.files.iter().any(|x| x.id == f.id)).collect())
    }

    // ---- outbox -----------------------------------------------------------------------------

    pub fn enqueue_send(&self, d: &Draft, built: &crate::compose::Built, send_at: i64) -> Result<i64> {
        let json = serde_json::to_string(d).map_err(|e| MailError::invalid(e.to_string()))?;
        let rec = serde_json::to_string(&built.recipients).map_err(|e| MailError::invalid(e.to_string()))?;
        let c = self.w();
        // From here on the user considers it sent, so it must survive even a power failure.
        c.pragma_update(None, "synchronous", "FULL")?;
        let res = c.execute(
            "INSERT INTO outbox(account_id, state, send_at, draft, recipients, raw, private_copy) VALUES(?1, 'queued', ?2, ?3, ?4, ?5, ?6)",
            params![d.account_id, send_at, json, rec, built.raw, built.private_copy()],
        );
        let id = c.last_insert_rowid();
        c.pragma_update(None, "synchronous", "NORMAL")?;
        res?;
        Ok(id)
    }

    pub fn outbox(&self) -> Result<Vec<OutboxItem>> {
        let c = self.w();
        let mut st = c.prepare_cached(
            "SELECT o.id, o.account_id, o.state, o.recipients, o.send_at, o.attempts, o.error, o.draft
             FROM outbox o JOIN accounts a ON a.id = o.account_id WHERE a.active = 1 ORDER BY o.id",
        )?;
        let rows = st.query_map([], |r| {
            let draft: Draft = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default();
            Ok(OutboxItem {
                id: r.get(0)?,
                account_id: r.get(1)?,
                state: match r.get::<_, String>(2)?.as_str() {
                    "queued" => OutboxState::Queued,
                    "sending" => OutboxState::Sending,
                    _ => OutboxState::Failed,
                },
                subject: draft.subject.clone(),
                recipients: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                send_at: r.get(4)?,
                attempts: r.get(5)?,
                error: r.get(6)?,
                draft,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Claims the next due message so that nothing can cancel or send it a second time.
    pub fn claim_send(&self, account_id: i64, now: i64) -> Result<Option<(OutboxItem, Vec<u8>)>> {
        let id: Option<i64> = self
            .w()
            .query_row(
                "UPDATE outbox SET state = 'sending' WHERE id =
                   (SELECT id FROM outbox WHERE account_id = ?1 AND state = 'queued' AND send_at <= ?2 ORDER BY id LIMIT 1)
                 RETURNING id",
                [account_id, now],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        let raw = self.w().query_row("SELECT raw FROM outbox WHERE id = ?1", [id], |r| r.get(0))?;
        Ok(self.outbox()?.into_iter().find(|o| o.id == id).map(|o| (o, raw)))
    }

    /// When the next queued message is due.
    pub fn next_send_at(&self, account_id: i64) -> Result<Option<i64>> {
        Ok(self.w().query_row(
            "SELECT MIN(send_at) FROM outbox WHERE account_id = ?1 AND state = 'queued'",
            [account_id],
            |r| r.get(0),
        )?)
    }

    pub fn send_later(&self, id: i64, at: i64, error: &str) -> Result<()> {
        self.w().execute(
            "UPDATE outbox SET state = 'queued', send_at = ?2, error = ?3, attempts = attempts + 1 WHERE id = ?1",
            params![id, at, error],
        )?;
        Ok(())
    }

    pub fn send_failed(&self, id: i64, error: &str) -> Result<()> {
        self.w().execute("UPDATE outbox SET state = 'failed', error = ?2 WHERE id = ?1", params![id, error])?;
        Ok(())
    }

    pub fn retry_send(&self, id: i64, now: i64) -> Result<()> {
        self.w().execute(
            "UPDATE outbox SET state = 'queued', send_at = ?2, error = '' WHERE id = ?1 AND state <> 'sending'",
            [id, now],
        )?;
        Ok(())
    }

    /// Takes a message back out of the outbox. `None` if it is already on its way.
    pub fn cancel_send(&self, id: i64) -> Result<Option<Draft>> {
        let json: Option<String> = self
            .w()
            .query_row("DELETE FROM outbox WHERE id = ?1 AND state <> 'sending' RETURNING draft", [id], |r| r.get(0))
            .optional()?;
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// The message was accepted: file it under Sent (unless the server does that itself), mark the
    /// original as answered and clean up the draft.
    pub fn sent(&self, item: &OutboxItem, keep_copy: bool) -> Result<()> {
        if keep_copy {
            let copy: Vec<u8> = self.w().query_row("SELECT private_copy FROM outbox WHERE id = ?1", [item.id], |r| r.get(0))?;
            let folder = self.ensure_role(item.account_id, Role::Sent)?;
            self.add_local(folder, &copy, Flags { seen: true, ..Flags::default() })?;
        } else {
            let mut c = self.w();
            let tx = c.transaction()?;
            for a in item.draft.to.iter().chain(&item.draft.cc).chain(&item.draft.bcc) {
                learn_contact(&tx, a, 10, item.send_at)?;
            }
            tx.commit()?;
        }
        if !item.draft.in_reply_to.is_empty() {
            let ids = self.by_message_id(item.account_id, &item.draft.in_reply_to)?;
            self.set_flag(&ids, Flag::Answered, true)?;
        }
        self.w().execute("DELETE FROM outbox WHERE id = ?1", [item.id])?;
        self.drop_draft(&item.draft.id)?;
        Ok(())
    }

    /// Messages that were being transmitted when the app went away. Whether they arrived is
    /// unknown, so let the user decide instead of risking a duplicate.
    pub fn recover_outbox(&self) -> Result<usize> {
        Ok(self.w().execute(
            "UPDATE outbox SET state = 'failed', error = 'Mail was closed while this message was being sent. Check whether it arrived before sending it again.' WHERE state = 'sending'",
            [],
        )?)
    }

    /// Housekeeping at shutdown.
    pub fn optimize(&self) -> Result<()> {
        self.w().execute_batch("PRAGMA optimize; PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}

fn file_row(r: &SqlRow) -> rusqlite::Result<FileData> {
    Ok(FileData { id: r.get(0)?, name: r.get(1)?, mime: r.get(2)?, cid: r.get(3)?, data: r.get(4)? })
}

struct Filter {
    sql: String,
    params: Vec<rusqlite::types::Value>,
}

impl Filter {
    /// `None` when the view cannot contain anything.
    fn build(c: &Connection, v: &View) -> Result<Option<Filter>> {
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        // Resolving the mailboxes first lets SQLite walk the covering index.
        let folders: Vec<i64> = if let Some(f) = v.folder {
            vec![f]
        } else {
            let cond = match v.role {
                Some(r) => format!("f.role = '{}'", r.as_str()),
                None => "f.role NOT IN ('trash', 'junk')".into(),
            };
            let mut st = c.prepare_cached(&format!(
                "SELECT f.id FROM folders f JOIN accounts a ON a.id = f.account_id WHERE a.active = 1 AND {cond}"
            ))?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        if folders.is_empty() {
            return Ok(None);
        }
        let mut sql = format!("m.folder_id IN ({}) AND m.deleted = 0", marks(folders.len()));
        params.extend(folders.into_iter().map(Into::into));
        if v.folder.is_none() && v.role.is_none() {
            sql += &format!(" AND NOT {IS_COPY}");
        }
        let q = crate::search::parse(&v.query);
        if !q.fts.is_empty() {
            sql += " AND m.id IN (SELECT rowid FROM fts WHERE fts MATCH ?)";
            params.push(q.fts.into());
        } else if !v.query.trim().is_empty() && !(q.unread || q.flagged || q.attachments) {
            return Ok(None);
        }
        if v.only_unread || q.unread {
            sql += " AND m.seen = 0";
        }
        if v.flagged || v.only_flagged || q.flagged {
            sql += " AND m.flagged = 1";
        }
        if v.only_attachments || q.attachments {
            sql += " AND m.has_attachments = 1";
        }
        Ok(Some(Filter { sql, params }))
    }
}

fn queue(tx: &Transaction, msg_id: i64, kind: &OpKind) -> Result<()> {
    let json = serde_json::to_string(kind).map_err(|e| MailError::invalid(e.to_string()))?;
    tx.prepare_cached("INSERT INTO ops(account_id, msg_id, kind) SELECT account_id, id, ?2 FROM messages WHERE id = ?1")?
        .execute(params![msg_id, json])?;
    Ok(())
}

fn delete_row(tx: &Transaction, id: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM fts WHERE rowid = ?1")?.execute([id])?;
    tx.prepare_cached("DELETE FROM messages WHERE id = ?1")?.execute([id])?;
    Ok(())
}

fn insert_message(
    tx: &Transaction,
    account_id: i64,
    folder_id: i64,
    uid: Option<u32>,
    size: i64,
    flags: Flags,
    e: &Envelope,
) -> Result<Option<i64>> {
    let thread = assign_thread(tx, account_id, e)?;
    let addresses =
        Addresses { r: e.reply_to.clone(), t: e.to.clone(), c: e.cc.clone(), b: e.bcc.clone() };
    let n = tx
        .prepare_cached(
            "INSERT OR IGNORE INTO messages(account_id, folder_id, srv_folder_id, uid, message_id, thread_id, in_reply_to,
               refs, subject, from_name, from_email, addresses, date, size, seen, flagged, answered, draft, has_attachments)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        )?
        .execute(params![
            account_id,
            folder_id,
            uid.map(|_| folder_id),
            uid,
            e.message_id,
            thread,
            e.in_reply_to,
            e.references.join(" "),
            e.subject,
            e.from.name,
            e.from.email,
            serde_json::to_string(&addresses).unwrap_or_default(),
            e.date,
            size,
            flags.seen,
            flags.flagged,
            flags.answered,
            flags.draft,
            e.has_attachments,
        ])?;
    if n == 0 {
        return Ok(None);
    }
    let id = tx.last_insert_rowid();
    if !e.message_id.is_empty() {
        tx.prepare_cached(
            "UPDATE messages SET (preview, has_attachments) = (o.preview, o.has_attachments) FROM
               (SELECT preview, has_attachments FROM messages
                WHERE account_id = ?2 AND message_id = ?3 AND has_body = 1 AND id <> ?1 LIMIT 1) o WHERE id = ?1",
        )?
        .execute(params![id, account_id, e.message_id])?;
    }
    index(tx, id, "")?;
    Ok(Some(id))
}

fn index(tx: &Transaction, id: i64, body: &str) -> Result<()> {
    let m = tx.prepare_cached(&format!("SELECT {META} FROM messages m WHERE m.id = ?1"))?.query_row([id], meta)?;
    let recipients: String =
        m.to.iter().chain(&m.cc).chain(&m.bcc).map(|a| format!("{} {}\n", a.name, a.email)).collect();
    // A megabyte of text is plenty for searching.
    let mut end = body.len().min(1 << 20);
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    tx.prepare_cached("DELETE FROM fts WHERE rowid = ?1")?.execute([id])?;
    tx.prepare_cached("INSERT INTO fts(rowid, subject, sender, recipients, body) VALUES(?1, ?2, ?3, ?4, ?5)")?.execute(
        params![id, fold(&m.subject), fold(&format!("{} {}", m.from.name, m.from.email)), fold(&recipients), fold(&body[..end])],
    )?;
    Ok(())
}

/// Finds the conversation through any shared message id, whatever order messages arrive in, and
/// joins conversations that turn out to be one.
fn assign_thread(tx: &Transaction, account_id: i64, e: &Envelope) -> Result<i64> {
    let mut refs: Vec<&str> = Vec::new();
    for r in std::iter::once(&e.message_id).chain(std::iter::once(&e.in_reply_to)).chain(&e.references) {
        if !r.is_empty() && !refs.contains(&r.as_str()) {
            refs.push(r);
        }
    }
    let mut found: Vec<i64> = Vec::new();
    {
        let mut st = tx.prepare_cached("SELECT thread_id FROM thread_refs WHERE account_id = ?1 AND ref = ?2")?;
        for r in &refs {
            if let Some(t) = st.query_row(params![account_id, r], |r| r.get(0)).optional()? {
                if !found.contains(&t) {
                    found.push(t);
                }
            }
        }
    }
    found.sort_unstable();
    let thread = match found.first() {
        Some(&t) => t,
        None => tx
            .prepare_cached("UPDATE counters SET value = value + 1 WHERE name = 'thread' RETURNING value")?
            .query_row([], |r| r.get(0))?,
    };
    for &other in found.iter().skip(1) {
        tx.execute("UPDATE messages SET thread_id = ?1 WHERE thread_id = ?2", [thread, other])?;
        tx.execute("UPDATE thread_refs SET thread_id = ?1 WHERE thread_id = ?2", [thread, other])?;
    }
    let mut st = tx.prepare_cached("INSERT OR IGNORE INTO thread_refs(account_id, ref, thread_id) VALUES(?1, ?2, ?3)")?;
    for r in &refs {
        st.execute(params![account_id, r, thread])?;
    }
    Ok(thread)
}

/// People I write to matter far more than everyone who writes to me.
fn learn_contacts(tx: &Transaction, e: &Envelope, outgoing: bool) -> Result<()> {
    if outgoing {
        for a in e.to.iter().chain(&e.cc).chain(&e.bcc) {
            learn_contact(tx, a, 10, e.date)?;
        }
    } else {
        learn_contact(tx, &e.from, 1, e.date)?;
    }
    Ok(())
}

fn learn_contact(tx: &Transaction, a: &Addr, score: i64, date: i64) -> Result<()> {
    let lower = a.email.to_ascii_lowercase();
    if !lower.contains('@') || ["noreply", "no-reply", "donotreply", "do-not-reply", "bounce"].iter().any(|n| lower.contains(n)) {
        return Ok(());
    }
    let name = if a.name.eq_ignore_ascii_case(&a.email) { "" } else { &a.name };
    let search = fold(&format!("{} {}", name, a.email));
    tx.prepare_cached(
        "INSERT INTO contacts(email, name, search, score, last) VALUES(?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(email) DO UPDATE SET score = score + ?4,
           name = CASE WHEN ?2 <> '' AND (contacts.name = '' OR ?5 >= last) THEN ?2 ELSE contacts.name END,
           search = CASE WHEN ?2 <> '' AND (contacts.name = '' OR ?5 >= last) THEN ?3 ELSE contacts.search END,
           last = MAX(last, ?5)",
    )?
    .execute(params![a.email, name, search, score, date])?;
    Ok(())
}
