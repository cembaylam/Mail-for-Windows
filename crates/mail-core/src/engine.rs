//! Runs the accounts in the background.
//!
//! Each account has four independent tasks, so nothing the user does ever waits for a sync:
//! * **sync** reconciles mailboxes and downloads messages,
//! * **watch** keeps an IDLE connection on the inbox for instant delivery,
//! * **act** plays the user's changes and fetches messages that are being opened,
//! * **send** works off the outbox.

use crate::compose::{self, Draft};
use crate::imap::Imap;
use crate::model::*;
use crate::secrets::{account_key, SecretStore};
use crate::settings::{General, Settings};
use crate::store::Store;
use crate::sync::{self, Gate, Progress};
use crate::{smtp, MailError, Result};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, Notify};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Status {
    Connecting,
    /// Checking for or downloading mail. `total` is 0 when there is nothing to count.
    Syncing { folder: String, done: usize, total: usize },
    Idle,
    Offline { message: String },
    /// The user has to enter the password again.
    Auth { message: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    /// Messages or mailboxes look different now.
    Changed,
    NewMail { account_id: i64, ids: Vec<i64> },
    Status { account_id: i64, status: Status },
    Outbox,
    Sent { subject: String },
    SendFailed { subject: String, message: String },
    Problem { message: String },
    Settings,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub struct Engine {
    pub store: Arc<Store>,
    secrets: Arc<dyn SecretStore>,
    general: Arc<RwLock<General>>,
    workers: Mutex<HashMap<i64, Worker>>,
    sink: Sink,
    rt: Handle,
}

struct Worker {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Safe at any point: everything that matters is in the database.
        self.tasks.iter().for_each(|t| t.abort());
    }
}

struct Shared {
    account: Account,
    store: Arc<Store>,
    secrets: Arc<dyn SecretStore>,
    general: Arc<RwLock<General>>,
    sink: Sink,
    gate: Gate,
    /// Mailboxes to look at.
    dirty: Mutex<BTreeSet<i64>>,
    /// The first round after connecting compares the flags of all messages.
    full: AtomicBool,
    sync_wake: Notify,
    watch_wake: Notify,
    act_wake: Notify,
    send_wake: Notify,
    wanted: Mutex<Vec<(i64, oneshot::Sender<Result<()>>)>>,
    status: Mutex<Status>,
}

impl Engine {
    pub fn new(store: Arc<Store>, secrets: Arc<dyn SecretStore>, sink: Sink, rt: Handle) -> Result<Arc<Engine>> {
        store.recover_outbox()?;
        let e = Arc::new(Engine {
            store,
            secrets,
            general: Arc::default(),
            workers: Mutex::default(),
            sink,
            rt: rt.clone(),
        });
        let weak = Arc::downgrade(&e);
        rt.spawn(async move {
            // After sleep every connection is dead, but Windows may take minutes to say so.
            let mut last = SystemTime::now();
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let Some(e) = weak.upgrade() else { return };
                if last.elapsed().is_ok_and(|d| d > Duration::from_secs(40)) {
                    e.restart_all();
                }
                last = SystemTime::now();
            }
        });
        Ok(e)
    }

    /// Applies settings: starts, restarts and stops accounts as needed.
    pub fn apply(&self, s: &Settings) -> Result<Vec<Account>> {
        *self.general.write().unwrap() = s.general.clone();
        let accounts = self.store.sync_accounts(&s.accounts)?;
        {
            let mut w = self.workers.lock().unwrap();
            w.retain(|id, _| accounts.iter().any(|a| a.id == *id));
            for a in &accounts {
                // A new signature or label is no reason to reconnect.
                let same = w.get(&a.id).is_some_and(|w| {
                    let o = &w.shared.account;
                    (&o.imap, &o.smtp, &o.username, &o.email) == (&a.imap, &a.smtp, &a.username, &a.email)
                });
                if !same {
                    w.insert(a.id, self.start(a.clone()));
                }
            }
        }
        (self.sink)(Event::Changed);
        Ok(accounts)
    }

    fn start(&self, account: Account) -> Worker {
        let shared = Arc::new(Shared {
            account,
            store: self.store.clone(),
            secrets: self.secrets.clone(),
            general: self.general.clone(),
            sink: self.sink.clone(),
            gate: Gate::default(),
            dirty: Mutex::default(),
            full: AtomicBool::new(true),
            sync_wake: Notify::new(),
            watch_wake: Notify::new(),
            act_wake: Notify::new(),
            send_wake: Notify::new(),
            wanted: Mutex::default(),
            status: Mutex::new(Status::Connecting),
        });
        let tasks = vec![
            self.rt.spawn(sync_task(shared.clone())),
            self.rt.spawn(watch_task(shared.clone())),
            self.rt.spawn(act_task(shared.clone())),
            self.rt.spawn(send_task(shared.clone())),
        ];
        Worker { shared, tasks }
    }

    pub fn stop(&self) {
        self.workers.lock().unwrap().clear();
    }

    /// New password, or the network came back.
    pub fn restart(&self, account_id: i64) {
        let mut w = self.workers.lock().unwrap();
        if let Some(account) = w.get(&account_id).map(|w| w.shared.account.clone()) {
            w.insert(account_id, self.start(account));
        }
    }

    pub fn restart_all(&self) {
        let ids: Vec<i64> = self.workers.lock().unwrap().keys().copied().collect();
        ids.into_iter().for_each(|id| self.restart(id));
    }

    pub fn sync_now(&self) {
        for w in self.workers.lock().unwrap().values() {
            w.shared.mark_all();
            w.shared.sync_wake.notify_one();
            w.shared.watch_wake.notify_one();
            w.shared.act_wake.notify_one();
        }
    }

    pub fn statuses(&self) -> HashMap<i64, Status> {
        self.workers.lock().unwrap().iter().map(|(id, w)| (*id, w.shared.status.lock().unwrap().clone())).collect()
    }

    fn shared(&self, account_id: i64) -> Option<Arc<Shared>> {
        self.workers.lock().unwrap().get(&account_id).map(|w| w.shared.clone())
    }

    // ---- what the user does -------------------------------------------------------------

    fn acted(&self) {
        for w in self.workers.lock().unwrap().values() {
            w.shared.act_wake.notify_one();
        }
        (self.sink)(Event::Changed);
    }

    pub fn set_flag(&self, ids: &[i64], flag: Flag, value: bool) -> Result<Vec<i64>> {
        let changed = self.store.set_flag(ids, flag, value)?;
        if !changed.is_empty() {
            self.acted();
        }
        Ok(changed)
    }

    pub fn move_to_role(&self, ids: &[i64], role: Role) -> Result<Vec<(i64, i64)>> {
        let moved = self.store.move_to_role(ids, role)?;
        self.acted();
        Ok(moved)
    }

    pub fn move_to_folder(&self, ids: &[i64], dest: i64) -> Result<Vec<(i64, i64)>> {
        let moved = self.store.move_to_folder(ids, dest)?;
        self.acted();
        Ok(moved)
    }

    /// Into the Trash first, for good from there. Returns what can be undone.
    pub fn delete(&self, ids: &[i64]) -> Result<Vec<(i64, i64)>> {
        let (mut to_trash, mut forever) = (Vec::new(), Vec::new());
        for &id in ids {
            let Some(m) = self.store.message(id)? else { continue };
            match self.store.folder(m.folder_id)?.map(|f| f.role) {
                Some(Role::Trash) => forever.push(id),
                _ => to_trash.push(id),
            }
        }
        self.store.delete_forever(&forever)?;
        let moved = self.store.move_to_role(&to_trash, Role::Trash)?;
        self.acted();
        Ok(moved)
    }

    pub fn empty_folder(&self, folder_id: i64) -> Result<()> {
        let ids = self.store.all_ids(&View { folder: Some(folder_id), ..View::default() })?;
        self.store.delete_forever(&ids)?;
        self.acted();
        Ok(())
    }

    pub fn undo_move(&self, moved: &[(i64, i64)]) -> Result<()> {
        let mut by_folder: HashMap<i64, Vec<i64>> = HashMap::new();
        for (id, from) in moved {
            by_folder.entry(*from).or_default().push(*id);
        }
        for (folder, ids) in by_folder {
            self.store.move_to_folder(&ids, folder)?;
        }
        self.acted();
        Ok(())
    }

    /// Puts a message in the outbox and returns its id there.
    pub fn send(&self, account: &Account, d: &Draft) -> Result<i64> {
        let files = self.store.draft_files(d)?;
        let built = compose::build(account, d, &files, now(), true)?;
        let delay = self.general.read().unwrap().undo_send_seconds;
        // Keep the draft itself until the message has really been accepted.
        self.store.save_draft(d, now())?;
        let id = self.store.enqueue_send(d, &built, now() + delay)?;
        if let Some(source) = d.source {
            self.store.delete_forever(&[source])?;
            self.acted();
        }
        if let Some(s) = self.shared(account.id) {
            s.send_wake.notify_one();
        }
        (self.sink)(Event::Outbox);
        Ok(id)
    }

    pub fn retry_send(&self, id: i64) -> Result<()> {
        self.store.retry_send(id, now())?;
        for w in self.workers.lock().unwrap().values() {
            w.shared.send_wake.notify_one();
        }
        (self.sink)(Event::Outbox);
        Ok(())
    }

    pub fn cancel_send(&self, id: i64) -> Result<Draft> {
        let d = self.store.cancel_send(id)?;
        (self.sink)(Event::Outbox);
        let mut d = d.ok_or_else(|| MailError::invalid("It is too late: this message has already been sent."))?;
        // The stored draft it came from was removed when sending began.
        d.source = None;
        Ok(d)
    }

    /// Puts a draft in the Drafts mailbox, replacing the version it was opened from.
    pub fn keep_draft(&self, account: &Account, d: &Draft) -> Result<i64> {
        let files = self.store.draft_files(d)?;
        let built = compose::build(account, d, &files, now(), false)?;
        let folder = self.store.ensure_role(account.id, Role::Drafts)?;
        let flags = Flags { seen: true, draft: true, ..Flags::default() };
        let id = self.store.add_local(folder, &built.private_copy(), flags)?;
        if let Some(old) = d.source {
            self.store.delete_forever(&[old])?;
        }
        self.store.drop_draft(&d.id)?;
        self.acted();
        Ok(id)
    }

    /// Drafts left over from a crash go to the Drafts mailbox instead of getting lost.
    pub fn rescue_drafts(&self, accounts: &[Account]) -> Result<usize> {
        let queued: Vec<String> = self.store.outbox()?.into_iter().map(|o| o.draft.id).collect();
        let mut n = 0;
        for d in self.store.drafts()?.iter().filter(|d| !queued.contains(&d.id)) {
            if let Some(a) = accounts.iter().find(|a| a.id == d.account_id) {
                self.keep_draft(a, d)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Makes sure the complete message is stored, fetching it if necessary.
    pub async fn ensure_body(&self, id: i64) -> Result<()> {
        if self.store.body(id)?.is_some() {
            return Ok(());
        }
        let m = self.store.message(id)?.ok_or_else(|| MailError::invalid("This message no longer exists."))?;
        let s = self.shared(m.account_id).ok_or_else(|| MailError::invalid("This account is not set up any more."))?;
        let (tx, rx) = oneshot::channel();
        s.wanted.lock().unwrap().push((id, tx));
        s.act_wake.notify_one();
        rx.await.map_err(|_| MailError::Network("The connection was restarted. Please try again.".into()))?
    }

    /// Sends what is waiting and plays open changes, for at most `max`. Used when quitting.
    pub async fn flush(&self, max: Duration) {
        let deadline = tokio::time::Instant::now() + max;
        let accounts: Vec<Arc<Shared>> = self.workers.lock().unwrap().values().map(|w| w.shared.clone()).collect();
        for o in self.store.outbox().unwrap_or_default() {
            if o.state == OutboxState::Queued && o.attempts == 0 {
                let _ = self.store.retry_send(o.id, now());
            }
        }
        for s in &accounts {
            s.send_wake.notify_one();
            s.act_wake.notify_one();
        }
        loop {
            let online: Vec<i64> = accounts
                .iter()
                .filter(|s| !matches!(*s.status.lock().unwrap(), Status::Offline { .. } | Status::Auth { .. }))
                .map(|s| s.account.id)
                .collect();
            let sending = self.store.outbox().unwrap_or_default().iter().any(|o| match o.state {
                OutboxState::Sending => true,
                OutboxState::Queued => o.attempts == 0 && online.contains(&o.account_id),
                OutboxState::Failed => false,
            });
            let acting = online.iter().any(|&id| self.store.ops(id, 1).is_ok_and(|o| !o.is_empty()));
            if (!sending && !acting) || tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Tries both servers with these settings before an account is saved.
pub async fn check_account(a: &Account, password: &str) -> Result<()> {
    Imap::connect(a, password).await?.logout().await;
    smtp::check(a, password).await.map_err(|e| match e {
        MailError::Auth(m) => MailError::Auth(format!("(outgoing mail) {m}")),
        MailError::Network(m) => MailError::Network(format!("(outgoing mail) {m}")),
        e => e,
    })
}

// ---- background tasks -----------------------------------------------------------------------

struct Backoff(usize);

impl Backoff {
    fn next(&mut self) -> Duration {
        let s = [2, 5, 10, 30, 60, 120, 300][self.0.min(6)];
        self.0 += 1;
        // Spread the accounts out a little.
        Duration::from_millis(s * 1000 + rand::random::<u64>() % 500)
    }
}

impl Shared {
    fn emit(&self, e: Event) {
        (self.sink)(e);
    }

    fn set_status(&self, s: Status) {
        let changed = {
            let mut cur = self.status.lock().unwrap();
            let changed = *cur != s;
            *cur = s.clone();
            changed
        };
        if changed {
            self.emit(Event::Status { account_id: self.account.id, status: s });
        }
    }

    fn unreachable(&self) -> bool {
        matches!(*self.status.lock().unwrap(), Status::Auth { .. } | Status::Offline { .. })
    }

    fn mark_all(&self) {
        if let Ok(f) = self.store.account_folders(self.account.id) {
            self.dirty.lock().unwrap().extend(f.iter().filter(|f| f.selectable && !f.pending_create).map(|f| f.id));
        }
    }

    fn mark_inbox(&self) {
        if let Some(f) = self.inbox() {
            self.dirty.lock().unwrap().insert(f.id);
            self.sync_wake.notify_one();
        }
    }

    fn inbox(&self) -> Option<Folder> {
        self.store.account_folders(self.account.id).ok()?.into_iter().find(|f| f.role == Role::Inbox)
    }

    /// The most important mailbox that needs a look.
    fn take_dirty(&self) -> Result<Option<Folder>> {
        let folders = self.store.account_folders(self.account.id)?;
        let mut dirty = self.dirty.lock().unwrap();
        let next = folders
            .into_iter()
            .filter(|f| dirty.contains(&f.id) && f.selectable && !f.pending_create)
            .min_by_key(priority);
        match &next {
            Some(f) => {
                dirty.remove(&f.id);
            }
            // Only leftovers of mailboxes that no longer exist.
            None => dirty.clear(),
        }
        Ok(next)
    }

    async fn connect(&self) -> Result<Imap> {
        let pw = self.password()?;
        Imap::connect(&self.account, &pw).await
    }

    fn password(&self) -> Result<String> {
        self.secrets
            .get(&account_key(&self.account.email))?
            .ok_or_else(|| MailError::Auth("Enter the password for this account.".into()))
    }
}

fn priority(f: &Folder) -> u8 {
    match f.role {
        Role::Inbox => 0,
        Role::Drafts => 1,
        Role::Sent => 2,
        Role::Other => 3,
        Role::Archive => 4,
        Role::Trash => 5,
        Role::Junk => 6,
    }
}

async fn sync_task(s: Arc<Shared>) {
    let mut backoff = Backoff(0);
    loop {
        s.set_status(Status::Connecting);
        let result = match s.connect().await {
            Ok(mut imap) => sync_session(&s, &mut imap, &mut backoff).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => {}
            Err(MailError::Auth(message)) => {
                // Never hammer a server with a wrong password. Only the user can fix this.
                s.set_status(Status::Auth { message });
                s.sync_wake.notified().await;
            }
            Err(e) => {
                log::info!("{}: {e}", s.account.label);
                s.set_status(Status::Offline { message: e.to_string() });
                let _ = tokio::time::timeout(backoff.next(), s.sync_wake.notified()).await;
            }
        }
    }
}

async fn sync_session(s: &Shared, imap: &mut Imap, backoff: &mut Backoff) -> Result<()> {
    loop {
        // The regular round: everything.
        let list = imap.folders().await?;
        if s.store.replace_folders(s.account.id, &list)? {
            s.emit(Event::Changed);
        }
        s.watch_wake.notify_one();
        s.mark_all();
        work_off(s, imap, s.full.load(SeqCst)).await?;
        s.full.store(false, SeqCst);
        backoff.0 = 0;

        // Until the next one, look only at what someone points out.
        let minutes = s.general.read().unwrap().check_every_minutes.max(1) as u64;
        let next_round = tokio::time::Instant::now() + Duration::from_secs(minutes * 60);
        while tokio::time::timeout_at(next_round, s.sync_wake.notified()).await.is_ok() {
            work_off(s, imap, false).await?;
        }
    }
}

/// Syncs all marked mailboxes, then downloads contents, always letting newly marked ones go first.
async fn work_off(s: &Shared, imap: &mut Imap, full: bool) -> Result<()> {
    loop {
        if let Some(f) = s.take_dirty()? {
            sync_one(s, imap, &f, full).await?;
        } else if !download_bodies(s, imap).await? {
            s.set_status(Status::Idle);
            return Ok(());
        }
    }
}

async fn sync_one(s: &Shared, imap: &mut Imap, f: &Folder, full: bool) -> Result<()> {
    let status = |done, total| s.set_status(Status::Syncing { folder: f.name.clone(), done, total });
    status(0, 0);
    let report = |done: usize, total: usize| {
        if total > sync::HEADER_BATCH {
            status(done, total);
        }
        s.emit(Event::Changed);
    };
    let interrupted = || {
        f.role != Role::Inbox && {
            let inbox = s.inbox().map(|i| i.id);
            inbox.is_some_and(|i| s.dirty.lock().unwrap().contains(&i))
        }
    };
    let progress = Progress { report: &report, interrupted: &interrupted };
    let pass = match sync::sync_folder(&s.store, &s.gate, imap, f, full, &progress).await {
        Ok(p) => p,
        Err(MailError::Refused(m)) => {
            // One broken mailbox must not stop the others.
            log::warn!("{}: {}: {m}", s.account.label, f.display_path);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if pass.again {
        s.dirty.lock().unwrap().insert(f.id);
    }
    if f.role == Role::Inbox && !pass.new_ids.is_empty() {
        announce(s, imap, f, &pass.new_ids).await?;
    }
    if pass.changed {
        s.emit(Event::Changed);
    }
    Ok(())
}

/// Has the text of new messages ready before telling anyone about them.
async fn announce(s: &Shared, imap: &mut Imap, inbox: &Folder, new_ids: &[i64]) -> Result<()> {
    let (mut fetch, mut unseen) = (Vec::new(), Vec::new());
    for &id in new_ids.iter().take(20) {
        let Some(m) = s.store.message(id)? else { continue };
        if let (Some(uid), true) = (m.uid, m.size < 2 << 20) {
            fetch.push((id, uid));
        }
        // Old mail that was moved back into the inbox is not news.
        if !m.seen && m.date > now() - 3 * 86_400 {
            unseen.push(id);
        }
    }
    if !fetch.is_empty() {
        sync::fetch_bodies(&s.store, imap, inbox, &fetch).await?;
    }
    if !unseen.is_empty() {
        s.emit(Event::NewMail { account_id: s.account.id, ids: unseen });
    }
    Ok(())
}

/// Downloads one portion of message contents. `false` when there is nothing left to do.
async fn download_bodies(s: &Shared, imap: &mut Imap) -> Result<bool> {
    const PORTION: i64 = 4 << 20;
    const LARGEST: i64 = 20 << 20;
    let days = s.general.read().unwrap().offline_days;
    let wanted = s.store.bodies_wanted(s.account.id, now() - days * 86_400, LARGEST, 60)?;
    let Some(&(_, folder, _, _)) = wanted.first() else { return Ok(false) };
    let Some(f) = s.store.folder(folder)? else { return Ok(false) };
    let mut size = 0;
    let mut part = Vec::new();
    for &(id, _, uid, bytes) in wanted.iter().filter(|w| w.1 == folder) {
        if !part.is_empty() && size + bytes > PORTION {
            break;
        }
        size += bytes;
        part.push((id, uid));
    }
    let n = sync::fetch_bodies(&s.store, imap, &f, &part).await?;
    s.emit(Event::Changed);
    // If the server returns nothing for messages it listed, leave it for the next round.
    Ok(n > 0)
}

async fn watch_task(s: Arc<Shared>) {
    let mut backoff = Backoff(0);
    loop {
        // Wait for the first folder list, and stay quiet while there is no usable connection.
        while s.inbox().is_none() || s.unreachable() {
            let _ = tokio::time::timeout(Duration::from_secs(30), s.watch_wake.notified()).await;
        }
        if let Err(e) = watch_inbox(&s, &mut backoff).await {
            log::debug!("{}: watching the inbox: {e}", s.account.label);
        }
        tokio::time::sleep(backoff.next()).await;
    }
}

async fn watch_inbox(s: &Arc<Shared>, backoff: &mut Backoff) -> Result<()> {
    let Some(inbox) = s.inbox() else { return Ok(()) };
    let mut imap = s.connect().await?;
    if !imap.caps.idle {
        imap.logout().await;
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            s.mark_inbox();
        }
    }
    imap.select(&inbox.path).await?;
    // Whatever happened while nobody was watching.
    s.mark_inbox();
    loop {
        backoff.0 = 0;
        // Routers forget silent connections long before the official 29 minutes.
        let (back, changed) = imap.idle(Duration::from_secs(9 * 60)).await?;
        imap = back;
        if changed {
            s.mark_inbox();
            // Catches what arrives in the moment between two IDLE commands.
            let later = s.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                later.mark_inbox();
            });
        }
    }
}

async fn act_task(s: Arc<Shared>) {
    let mut conn: Option<Imap> = None;
    let mut backoff = Backoff(0);
    loop {
        // Someone is looking at an empty window: opening a message comes first.
        let wanted = std::mem::take(&mut *s.wanted.lock().unwrap());
        for (id, reply) in wanted {
            let mut r = fetch_one(&s, &mut conn, id).await;
            if matches!(r, Err(MailError::Network(_))) {
                // The connection may just have been idle for too long.
                r = fetch_one(&s, &mut conn, id).await;
            }
            let _ = reply.send(r);
        }
        let mut retry = None;
        if s.store.ops(s.account.id, 1).is_ok_and(|o| !o.is_empty()) {
            match play(&s, &mut conn).await {
                Ok(()) => backoff.0 = 0,
                Err(e) => {
                    log::info!("{}: changes are waiting: {e}", s.account.label);
                    conn = None;
                    retry = Some(backoff.next());
                }
            }
        }
        let wait = retry.unwrap_or(Duration::from_secs(4 * 60));
        if tokio::time::timeout(wait, s.act_wake.notified()).await.is_err() {
            if let Some(c) = conn.take() {
                c.logout().await;
            }
        }
    }
}

async fn fetch_one(s: &Shared, conn: &mut Option<Imap>, id: i64) -> Result<()> {
    let gone = || MailError::invalid("This message is no longer on the server.");
    let m = s.store.message(id)?.ok_or_else(gone)?;
    let folder = s.store.folder(m.srv_folder_id.unwrap_or(m.folder_id))?.ok_or_else(gone)?;
    if conn.is_none() {
        *conn = Some(s.connect().await?);
    }
    let Some(imap) = conn.as_mut() else { return Err(gone()) };
    let r = async {
        imap.select_if_needed(&folder.path).await?;
        let uid = match m.uid {
            Some(u) => u,
            None => imap.find(&m.message_id).await?.ok_or_else(gone)?,
        };
        sync::fetch_bodies(&s.store, imap, &folder, &[(id, uid)]).await
    }
    .await;
    match r {
        Ok(0) => Err(gone()),
        Ok(_) => Ok(()),
        Err(e) => {
            if !matches!(e, MailError::Invalid(_)) {
                *conn = None;
            }
            Err(e)
        }
    }
}

async fn play(s: &Shared, conn: &mut Option<Imap>) -> Result<()> {
    if conn.is_none() {
        *conn = Some(s.connect().await?);
    }
    let Some(imap) = conn.as_mut() else { return Ok(()) };
    let played = sync::play_ops(&s.store, &s.gate, imap, s.account.id).await?;
    for reason in &played.rejected {
        let message = format!("{}: the server did not accept a change. {reason}", s.account.label);
        s.emit(Event::Problem { message });
    }
    if !played.rejected.is_empty() {
        s.emit(Event::Changed);
    }
    if !played.dirty.is_empty() {
        s.dirty.lock().unwrap().extend(played.dirty);
        s.sync_wake.notify_one();
    }
    Ok(())
}

async fn send_task(s: Arc<Shared>) {
    loop {
        match s.store.claim_send(s.account.id, now()) {
            Ok(Some((item, raw))) => {
                s.emit(Event::Outbox);
                // Detached on purpose: restarting the account must not cut off a transmission.
                let _ = tokio::spawn(transmit(s.clone(), item, raw)).await;
                continue;
            }
            Ok(None) => {}
            Err(e) => log::error!("outbox: {e}"),
        }
        let wait = match s.store.next_send_at(s.account.id) {
            Ok(Some(at)) => Duration::from_secs((at - now()).clamp(0, 3600) as u64).max(Duration::from_millis(200)),
            _ => Duration::from_secs(3600),
        };
        let _ = tokio::time::timeout(wait, s.send_wake.notified()).await;
    }
}

async fn transmit(s: Arc<Shared>, item: OutboxItem, raw: Vec<u8>) {
    let result = match s.password() {
        Ok(pw) => smtp::send(&s.account, &pw, &item.recipients, &raw).await,
        Err(e) => Err(e),
    };
    let subject = item.subject.clone();
    match result {
        Ok(()) => {
            // Gmail files sent mail by itself; a second copy would show up twice.
            let host = s.account.smtp.host.to_lowercase();
            let keep_copy = !(host.ends_with("gmail.com") || host.ends_with("googlemail.com"));
            if let Err(e) = s.store.sent(&item, keep_copy) {
                log::error!("filing sent message: {e}");
                let _ = s.store.send_failed(item.id, &format!("The message was sent, but could not be filed. {e}"));
            }
            s.act_wake.notify_one();
            if !keep_copy {
                s.mark_all();
                s.sync_wake.notify_one();
            }
            s.emit(Event::Sent { subject });
            s.emit(Event::Changed);
        }
        Err(e @ MailError::Network(_)) => {
            let wait = [5, 15, 60, 300, 900][item.attempts.clamp(0, 4) as usize];
            let _ = s.store.send_later(item.id, now() + wait, e.to_string().trim());
            if item.attempts == 0 {
                s.emit(Event::SendFailed { subject, message: "Mail will try again automatically.".into() });
            }
        }
        Err(e) => {
            let _ = s.store.send_failed(item.id, e.to_string().trim());
            s.emit(Event::SendFailed { subject, message: e.to_string() });
        }
    }
    s.emit(Event::Outbox);
}
