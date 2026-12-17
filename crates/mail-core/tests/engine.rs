//! Whole accounts against a real (if small) IMAP and SMTP server, including the bad days.

use mail_core::compose::{Draft, Mode};
use mail_core::engine::{check_account, Engine, Event, Status};
use mail_core::model::*;
use mail_core::secrets::{account_key, MemorySecrets, SecretStore};
use mail_core::settings::{General, Settings};
use mail_core::store::Store;
use mail_core::MailError;
use mail_testserver::{base64, now, text_mail, TestServer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct T {
    srv: TestServer,
    engine: Arc<Engine>,
    account: Account,
    secrets: Arc<MemorySecrets>,
    events: Arc<Mutex<Vec<Event>>>,
    settings: Settings,
    dir: tempfile::TempDir,
}

fn account(srv: &TestServer) -> Account {
    Account {
        id: 0,
        label: "Test".into(),
        email: "me@example.com".into(),
        full_name: "Me".into(),
        username: "me@example.com".into(),
        imap: Server::new("127.0.0.1", srv.imap_port, Security::None),
        smtp: Server::new("127.0.0.1", srv.smtp_port, Security::None),
        signature: String::new(),
    }
}

async fn start(prepare: impl FnOnce(&mut mail_testserver::State)) -> T {
    let srv = TestServer::start("me@example.com", "s3cret \"pw\\").await;
    srv.with(prepare);
    let dir = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(&account_key("me@example.com"), "s3cret \"pw\\").unwrap();
    let settings =
        Settings { general: General { undo_send_seconds: 0, ..General::default() }, accounts: vec![account(&srv)] };
    let (engine, events) = launch(&dir, &secrets);
    let account = engine.apply(&settings).unwrap().remove(0);
    let t = T { srv, engine, account, secrets, events, settings, dir };
    t.until("first sync", |t| t.status() == Status::Idle).await;
    t
}

fn launch(dir: &tempfile::TempDir, secrets: &Arc<MemorySecrets>) -> (Arc<Engine>, Arc<Mutex<Vec<Event>>>) {
    let store = Arc::new(Store::open(&dir.path().join("mail.db")).unwrap());
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let sink = events.clone();
    let engine = Engine::new(
        store,
        secrets.clone(),
        Arc::new(move |e| sink.lock().unwrap().push(e)),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    (engine, events)
}

impl T {
    async fn until(&self, what: &str, cond: impl Fn(&T) -> bool) {
        let t0 = Instant::now();
        while !cond(self) {
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "timed out waiting for: {what}\nstatus {:?}\nops {:?}\nlog {:#?}",
                self.status(),
                self.engine.store.ops(self.account.id, 10),
                self.srv.lock().log.iter().rev().take(15).collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
    fn status(&self) -> Status {
        self.engine.statuses().get(&self.account.id).cloned().unwrap_or(Status::Connecting)
    }
    fn folder(&self, path: &str) -> i64 {
        let all = self.engine.store.account_folders(self.account.id).unwrap();
        all.iter().find(|f| f.path == path).unwrap_or_else(|| panic!("{path} not in {all:?}")).id
    }
    fn view(&self, path: &str) -> View {
        View { folder: Some(self.folder(path)), ..View::default() }
    }
    fn rows(&self, path: &str) -> Vec<Row> {
        self.engine.store.list(&self.view(path), 0, 1000).unwrap().rows
    }
    fn subjects(&self, path: &str) -> Vec<String> {
        self.rows(path).into_iter().map(|r| r.subject).collect()
    }
    fn id(&self, path: &str, subject: &str) -> i64 {
        self.rows(path).iter().find(|r| r.subject == subject).unwrap_or_else(|| panic!("no {subject}")).ids[0]
    }
    fn settled(&self) -> bool {
        self.engine.store.ops(self.account.id, 1).unwrap().is_empty() && self.status() == Status::Idle
    }
    fn count(&self, mailbox: &str) -> usize {
        self.srv.lock().count(mailbox)
    }
    fn server_has(&self, mailbox: &str, text: &str) -> usize {
        self.srv.lock().boxes[mailbox].msgs.iter().filter(|m| String::from_utf8_lossy(&m.raw).contains(text)).count()
    }
    fn server_flags(&self, mailbox: &str) -> Vec<String> {
        self.srv.lock().boxes[mailbox].msgs.iter().map(|m| m.flags.iter().cloned().collect::<Vec<_>>().join(" ")).collect()
    }
    fn event(&self, f: impl Fn(&Event) -> bool) -> bool {
        self.events.lock().unwrap().iter().any(f)
    }
    fn draft(&self, to: &str, subject: &str) -> Draft {
        Draft {
            id: mail_core::compose::random_id(),
            account_id: self.account.id,
            to: vec![Addr::new("", to)],
            subject: subject.into(),
            html: "<p>Hello there</p>".into(),
            ..Draft::default()
        }
    }
}

fn mail(id: &str, subject: &str) -> String {
    text_mail(id, "Ann <ann@x.com>", subject, &format!("Body of {subject}"), now() - 3600, "")
}

// ---- receiving -----------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn downloads_the_account() {
    let t = start(|s| {
        for i in 0..450 {
            s.add("INBOX", mail(&format!("m{i}"), &format!("S{i}")), if i < 400 { &["\\Seen"] } else { &[] }, now());
        }
        s.add("Sent", mail("s1", "Sent one"), &["\\Seen"], now());
        s.create("Projekte", "");
    })
    .await;
    let f = t.engine.store.folders().unwrap();
    let inbox = f.iter().find(|f| f.role == Role::Inbox).unwrap();
    assert_eq!((inbox.total, inbox.unread, inbox.synced), (450, 50, true));
    assert!(f.iter().any(|f| f.name == "Projekte" && f.role == Role::Other));
    assert_eq!(t.subjects("Sent"), ["Sent one"]);
    assert!(t.rows("INBOX").iter().all(|r| r.preview.starts_with("Body of S")), "contents are downloaded too");
    assert!(!t.event(|e| matches!(e, Event::NewMail { .. })), "the first download is not news");
    let found = t.engine.store.list(&View { query: "body s123".into(), ..View::default() }, 0, 9).unwrap();
    assert_eq!(found.total, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn new_mail_arrives_instantly() {
    let t = start(|_| {}).await;
    t.until("idle connection", |t| t.srv.lock().log.iter().any(|l| l == "IDLE")).await;
    t.srv.with(|s| s.add("INBOX", mail("n1", "Breaking"), &[], now()));
    t.until("new mail", |t| t.event(|e| matches!(e, Event::NewMail { .. }))).await;
    let r = &t.rows("INBOX")[0];
    assert_eq!((r.subject.as_str(), r.preview.as_str(), r.unread), ("Breaking", "Body of Breaking", true));
}

#[tokio::test(flavor = "multi_thread")]
async fn works_without_optional_server_features() {
    let t = start(|s| {
        s.caps = "IMAP4rev1".into();
        s.add("INBOX", mail("a", "A"), &[], now());
        s.add("INBOX", mail("b", "B"), &[], now());
    })
    .await;
    t.engine.move_to_role(&[t.id("INBOX", "A")], Role::Archive).unwrap();
    t.until("move by copying", |t| t.settled() && t.server_has("Archive", "Body of A") == 1).await;
    assert_eq!(t.server_has("INBOX", "Body of A"), 0);
    t.srv.with(|s| s.add("INBOX", mail("c", "C"), &[], now()));
    t.engine.sync_now();
    t.until("polling", |t| t.subjects("INBOX").len() == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_changes_made_elsewhere() {
    let t = start(|s| {
        for n in ["A", "B", "C"] {
            s.add("INBOX", mail(n, n), &[], now());
        }
    })
    .await;
    t.srv.with(|s| {
        let b = s.boxes.get_mut("INBOX").unwrap();
        b.msgs.remove(0);
        b.msgs[0].flags.insert("\\Seen".into());
        b.msgs[1].flags.insert("\\Flagged".into());
        s.create("Neu", "");
        s.boxes.remove("Archive");
    });
    t.engine.sync_now();
    t.until("flags and deletion", |t| {
        let r = t.rows("INBOX");
        r.len() == 2 && r.iter().any(|r| r.subject == "B" && !r.unread) && r.iter().any(|r| r.subject == "C" && r.flagged)
    })
    .await;
    t.engine.restart_all();
    t.until("folder list", |t| {
        let f = t.engine.store.folders().unwrap();
        f.iter().any(|f| f.path == "Neu") && !f.iter().any(|f| f.path == "Archive")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn renumbered_mailbox_is_downloaded_again() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
    })
    .await;
    t.srv.with(|s| {
        let b = s.boxes.get_mut("INBOX").unwrap();
        b.uidvalidity += 1;
        b.msgs[0].uid = 500;
        b.uidnext = 501;
    });
    t.engine.sync_now();
    t.until("new uid", |t| t.engine.store.uids(t.folder("INBOX")).unwrap().contains(&500)).await;
    assert_eq!(t.subjects("INBOX"), ["A"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn old_and_huge_messages_load_on_demand() {
    let old = now() - 900 * 86_400;
    let t = start(|s| {
        s.add("INBOX", text_mail("old", "a@x.com", "Old", "Ancient text", old, ""), &[], old);
    })
    .await;
    let id = t.id("INBOX", "Old");
    assert!(t.engine.store.body(id).unwrap().is_none());
    t.engine.ensure_body(id).await.unwrap();
    assert!(String::from_utf8(t.engine.store.body(id).unwrap().unwrap()).unwrap().contains("Ancient text"));
    assert_eq!(t.rows("INBOX")[0].preview, "Ancient text");
    assert!(t.engine.ensure_body(99_999).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn strange_messages_do_not_stop_the_rest() {
    let t = start(|s| {
        s.add("INBOX", "", &[], now());
        s.add("INBOX", b"\xff\xfe\x00 binary rubbish", &[], now());
        s.add("INBOX", "Subject: no date, no sender\r\n\r\nx", &[], now() - 50);
        s.add("INBOX", "From: =?broken?=\r\nSubject: =?utf-8?B?###?=\r\nDate: 99 Foo\r\n\r\nx", &[], now());
        s.add("INBOX", mail("ok", "Fine"), &[], now());
    })
    .await;
    assert_eq!(t.rows("INBOX").len(), 5);
    let r = t.rows("INBOX");
    let undated = r.iter().find(|r| r.subject.starts_with("no date")).unwrap();
    assert!((undated.date - now()).abs() < 120, "falls back to the arrival time");
}

// ---- acting --------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn actions_reach_the_server() {
    let t = start(|s| {
        for i in 0..30 {
            s.add("INBOX", mail(&format!("m{i}"), &format!("S{i}")), &[], now());
        }
    })
    .await;
    let all: Vec<i64> = t.rows("INBOX").iter().map(|r| r.ids[0]).collect();
    t.srv.with(|s| s.log.clear());
    t.engine.set_flag(&all, Flag::Seen, true).unwrap();
    assert!(t.rows("INBOX").iter().all(|r| !r.unread), "visible at once");
    t.until("flags", |t| t.settled() && t.server_flags("INBOX").iter().all(|f| f == "\\Seen")).await;
    let stores = t.srv.lock().log.iter().filter(|l| l.starts_with("UID STORE")).count();
    assert_eq!(stores, 1, "30 changes travel in one command");

    t.engine.set_flag(&all[..1], Flag::Flagged, true).unwrap();
    t.engine.move_to_role(&all[..10], Role::Archive).unwrap();
    assert_eq!(t.rows("INBOX").len(), 20);
    t.until("moves", |t| t.settled() && t.srv.lock().count("Archive") == 10).await;
    assert_eq!(t.srv.lock().count("INBOX"), 20);
    assert_eq!(t.server_flags("Archive").iter().filter(|f| f.contains("\\Flagged")).count(), 1);
    t.until("archive list", |t| t.engine.store.uids(t.folder("Archive")).unwrap().len() == 10).await;
    assert_eq!(t.rows("Archive").len(), 10, "no duplicates after syncing the target");
    assert_eq!(t.rows("Archive").iter().filter(|r| all.contains(&r.ids[0])).count(), 10, "still the same messages");
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_goes_to_trash_then_for_good() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
        s.add("INBOX", mail("b", "B"), &[], now());
    })
    .await;
    t.engine.delete(&[t.id("INBOX", "A")]).unwrap();
    t.until("trash", |t| t.settled() && t.server_has("Trash", "Body of A") == 1).await;
    assert!(t.engine.delete(&[t.id("Trash", "A")]).unwrap().is_empty(), "nothing to undo");
    assert!(t.rows("Trash").is_empty());
    t.until("gone", |t| t.settled() && t.srv.lock().count("Trash") == 0).await;
    t.engine.delete(&[t.id("INBOX", "B")]).unwrap();
    t.until("trash", |t| t.settled() && t.srv.lock().count("Trash") == 1).await;
    t.engine.empty_folder(t.folder("Trash")).unwrap();
    t.until("emptied", |t| t.settled() && t.srv.lock().count("Trash") == 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn undo_before_and_after_the_server_knows() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
    })
    .await;
    let id = t.id("INBOX", "A");
    let moved = t.engine.delete(&[id]).unwrap();
    t.engine.undo_move(&moved).unwrap();
    t.until("quick undo", |t| t.settled()).await;
    assert_eq!((t.count("INBOX"), t.count("Trash")), (1, 0));
    let moved = t.engine.delete(&[id]).unwrap();
    t.until("deleted", |t| t.settled() && t.srv.lock().count("Trash") == 1).await;
    t.engine.undo_move(&moved).unwrap();
    assert_eq!(t.subjects("INBOX"), ["A"]);
    t.until("late undo", |t| t.settled() && t.srv.lock().count("INBOX") == 1).await;
    assert_eq!(t.srv.lock().count("Trash"), 0);
    assert_eq!(t.subjects("INBOX"), ["A"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_archive_is_created() {
    let t = start(|s| {
        s.boxes.remove("Archive");
        s.add("INBOX", mail("a", "A"), &[], now());
    })
    .await;
    t.engine.move_to_role(&[t.id("INBOX", "A")], Role::Archive).unwrap();
    t.until("archive", |t| t.settled() && t.srv.lock().count("Archive") == 1).await;
    t.engine.restart_all();
    t.until("resync", |t| t.settled()).await;
    assert_eq!(t.subjects("Archive"), ["A"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn work_done_offline_is_caught_up() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
        s.add("INBOX", mail("b", "B"), &[], now());
    })
    .await;
    t.srv.set_offline(true);
    t.engine.sync_now();
    t.until("offline", |t| matches!(t.status(), Status::Offline { .. })).await;
    let (a, b) = (t.id("INBOX", "A"), t.id("INBOX", "B"));
    t.engine.set_flag(&[a], Flag::Flagged, true).unwrap();
    t.engine.move_to_role(&[a], Role::Archive).unwrap();
    t.engine.delete(&[b]).unwrap();
    t.engine.send(&t.account, &t.draft("bob@x.com", "Written on a plane")).unwrap();
    assert!(t.rows("INBOX").is_empty());
    assert!(t.srv.lock().sent.is_empty());

    // The app is closed and opened again before the connection is back.
    t.engine.stop();
    let T { srv, secrets, settings, dir, engine, .. } = t;
    drop(engine);
    let (engine, events) = launch(&dir, &secrets);
    srv.set_offline(false);
    let account = engine.apply(&settings).unwrap().remove(0);
    let t = T { srv, engine, account, secrets, events, settings, dir };
    t.until("everything caught up", |t| {
        let s = t.srv.lock();
        s.count("INBOX") == 0 && s.count("Archive") == 1 && s.count("Trash") == 1 && s.sent.len() == 1 && s.count("Sent") == 1
    })
    .await;
    assert_eq!(t.server_flags("Archive"), ["\\Flagged"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_command_is_not_repeated_blindly() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
        s.drop_after.insert("MOVE".into(), 1);
        s.drop_after.insert("APPEND".into(), 1);
    })
    .await;
    // The server performs both commands, but the connection dies before it can say so.
    t.engine.move_to_role(&[t.id("INBOX", "A")], Role::Archive).unwrap();
    t.engine.keep_draft(&t.account, &t.draft("x@y.z", "Draft one")).unwrap();
    t.until("settled", |t| t.settled()).await;
    t.engine.sync_now();
    tokio::time::sleep(Duration::from_millis(300)).await;
    t.until("settled", |t| t.settled()).await;
    let s = t.srv.lock();
    assert_eq!((s.count("INBOX"), s.count("Archive"), s.count("Drafts")), (0, 1, 1), "nothing lost, nothing doubled");
    drop(s);
    assert_eq!(t.subjects("Archive"), ["A"]);
    assert_eq!(t.subjects("Drafts"), ["Draft one"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_changes_are_reported_and_rolled_back() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
        s.refuse.insert("MOVE".into(), 99);
    })
    .await;
    t.engine.move_to_role(&[t.id("INBOX", "A")], Role::Archive).unwrap();
    assert!(t.rows("INBOX").is_empty());
    t.until("rollback", |t| t.subjects("INBOX") == ["A"]).await;
    assert!(t.event(|e| matches!(e, Event::Problem { .. })));
    // A hiccup, on the other hand, goes unnoticed.
    t.srv.with(|s| s.refuse.insert("MOVE".into(), 2));
    t.engine.move_to_role(&[t.id("INBOX", "A")], Role::Archive).unwrap();
    t.until("retry", |t| t.settled() && t.srv.lock().count("Archive") == 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_listings_never_look_like_an_empty_account() {
    let t = start(|s| {
        s.add("INBOX", mail("a", "A"), &[], now());
    })
    .await;
    for cmd in ["LIST", "SEARCH"] {
        t.srv.with(|s| s.refuse.insert(cmd.into(), 1));
        t.engine.restart_all();
        t.until("refused", |t| t.srv.lock().refuse[cmd] == 0).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(t.subjects("INBOX"), ["A"], "{cmd}");
    }
}

// ---- accounts ------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_stops_and_waits() {
    let t = start(|_| {}).await;
    t.secrets.set(&account_key("me@example.com"), "wrong").unwrap();
    t.engine.restart_all();
    t.until("auth", |t| matches!(t.status(), Status::Auth { .. })).await;
    t.secrets.set(&account_key("me@example.com"), "s3cret \"pw\\").unwrap();
    t.engine.restart(t.account.id);
    t.until("recovered", |t| t.status() == Status::Idle).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn account_check_tells_what_is_wrong() {
    let srv = TestServer::start("me@example.com", "pw").await;
    let a = account(&srv);
    check_account(&a, "pw").await.unwrap();
    assert!(matches!(check_account(&a, "no").await, Err(MailError::Auth(_))));
    let mut b = a.clone();
    b.smtp.port = 1;
    let e = check_account(&b, "pw").await.unwrap_err();
    assert!(matches!(&e, MailError::Network(m) if m.contains("outgoing")), "{e}");
    srv.set_offline(true);
    assert!(matches!(check_account(&a, "pw").await, Err(MailError::Network(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_signature_does_not_reconnect() {
    let t = start(|_| {}).await;
    let logins = |t: &T| t.srv.lock().log.iter().filter(|l| l.starts_with("LIST")).count();
    let before = logins(&t);
    let mut s = t.settings.clone();
    s.accounts[0].signature = "Bye".into();
    t.engine.apply(&s).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(logins(&t), before);
    s.accounts.clear();
    t.engine.apply(&s).unwrap();
    assert!(t.engine.statuses().is_empty());
}

// ---- sending -------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn sends_files_and_marks_answered() {
    let t = start(|s| {
        s.add("INBOX", mail("q1", "Question"), &["\\Seen"], now());
    })
    .await;
    let q = t.engine.store.message(t.id("INBOX", "Question")).unwrap().unwrap();
    let mut d = mail_core::compose::respond(&t.account, &q, "<p>orig</p>", Mode::Reply, "today");
    d.bcc = vec![Addr::new("", "hidden@x.com")];
    let f = t.engine.store.add_draft_file(&d.id, "notes.txt", "text/plain", "", "Grüße".as_bytes()).unwrap();
    d.files.push(f);
    t.engine.send(&t.account, &d).unwrap();
    t.until("sent", |t| t.srv.lock().sent.len() == 1 && t.settled() && t.srv.lock().count("Sent") == 1).await;
    let m = t.srv.lock().sent[0].clone();
    assert_eq!(m.from, "me@example.com");
    assert_eq!(m.to, ["ann@x.com", "hidden@x.com"]);
    assert!(!m.data.contains("hidden@x.com"));
    assert!(m.data.contains("In-Reply-To: <q1>") && m.data.contains(&base64("Grüße".as_bytes())));
    assert_eq!(t.server_has("Sent", "hidden@x.com"), 1, "my own copy remembers Bcc");
    assert_eq!(t.server_flags("INBOX"), ["\\Answered \\Seen"]);
    assert!(t.engine.store.outbox().unwrap().is_empty() && t.engine.store.drafts().unwrap().is_empty());
    assert!(t.event(|e| matches!(e, Event::Sent { .. })));
    t.until("thread", |t| t.engine.store.thread(q.thread_id, None).unwrap().len() == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn undo_send() {
    let t = start(|_| {}).await;
    let mut s = t.settings.clone();
    s.general.undo_send_seconds = 60;
    t.engine.apply(&s).unwrap();
    let d = t.draft("bob@x.com", "Oops");
    let id = t.engine.send(&t.account, &d).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(t.engine.cancel_send(id).unwrap(), d);
    assert!(t.engine.cancel_send(id).is_err());
    assert!(t.srv.lock().sent.is_empty());
    // Quitting does not wait for the undo window.
    t.engine.send(&t.account, &d).unwrap();
    t.engine.flush(Duration::from_secs(10)).await;
    assert_eq!(t.srv.lock().sent.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn temporary_failures_are_retried_and_permanent_ones_reported() {
    let t = start(|s| {
        s.smtp_busy = 1;
        s.reject_rcpt = Some("nobody".into());
    })
    .await;
    let id = t.engine.send(&t.account, &t.draft("bob@x.com", "Later")).unwrap();
    t.until("postponed", |t| t.engine.store.outbox().unwrap().iter().any(|o| o.attempts == 1)).await;
    let o = t.engine.store.outbox().unwrap().remove(0);
    assert_eq!((o.id, o.state), (id, OutboxState::Queued));
    assert!(o.send_at > now());
    t.engine.retry_send(id).unwrap();
    t.until("sent", |t| t.srv.lock().sent.len() == 1).await;

    t.engine.send(&t.account, &t.draft("nobody@x.com", "Never")).unwrap();
    t.until("failed", |t| t.engine.store.outbox().unwrap().iter().any(|o| o.state == OutboxState::Failed)).await;
    let o = t.engine.store.outbox().unwrap().remove(0);
    assert!(o.error.contains("no such user"), "{}", o.error);
    assert_eq!(t.srv.lock().sent.len(), 1);
    let d = t.engine.cancel_send(o.id).unwrap();
    assert_eq!(d.subject, "Never", "the text is not lost");
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_addresses_never_enter_the_outbox() {
    let t = start(|_| {}).await;
    assert!(t.engine.send(&t.account, &t.draft("not an address", "X")).is_err());
    assert!(t.engine.store.outbox().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn drafts_live_on_the_server() {
    let t = start(|_| {}).await;
    let first = t.engine.keep_draft(&t.account, &t.draft("bob@x.com", "Version 1")).unwrap();
    t.until("uploaded", |t| t.settled() && t.srv.lock().count("Drafts") == 1).await;
    assert_eq!(t.server_flags("Drafts"), ["\\Draft \\Seen"]);
    let raw = t.engine.store.body(first).unwrap().unwrap();
    let (mut d, _) = mail_core::compose::reopen(t.account.id, first, &raw).unwrap();
    d.subject = "Version 2".into();
    let second = t.engine.keep_draft(&t.account, &d).unwrap();
    t.until("replaced", |t| t.settled() && t.srv.lock().count("Drafts") == 1 && t.server_has("Drafts", "Version 2") == 1).await;
    d.source = Some(second);
    t.engine.send(&t.account, &d).unwrap();
    t.until("sent", |t| t.srv.lock().sent.len() == 1 && t.settled() && t.srv.lock().count("Drafts") == 0).await;
    assert!(t.rows("Drafts").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn drafts_are_rescued_after_a_crash() {
    let t = start(|_| {}).await;
    t.engine.store.save_draft(&t.draft("bob@x.com", "Unsaved work"), now()).unwrap();
    assert_eq!(t.engine.rescue_drafts(std::slice::from_ref(&t.account)).unwrap(), 1);
    assert_eq!(t.subjects("Drafts"), ["Unsaved work"]);
    assert_eq!(t.engine.rescue_drafts(std::slice::from_ref(&t.account)).unwrap(), 0);
}

/// Everything at once, with the connection failing again and again. In the end both sides agree.
#[tokio::test(flavor = "multi_thread")]
async fn both_sides_agree_after_chaos() {
    let t = start(|s| {
        for i in 0..60 {
            s.add("INBOX", mail(&format!("m{i}"), &format!("S{i}")), &[], now());
        }
    })
    .await;
    let ids: Vec<i64> = t.rows("INBOX").iter().map(|r| r.ids[0]).collect();
    for (i, id) in ids.iter().enumerate() {
        match i % 4 {
            0 => drop(t.engine.move_to_role(&[*id], Role::Archive).unwrap()),
            1 => drop(t.engine.set_flag(&[*id], Flag::Seen, true).unwrap()),
            2 => drop(t.engine.delete(&[*id]).unwrap()),
            _ => {
                let m = t.engine.move_to_role(&[*id], Role::Junk).unwrap();
                t.engine.undo_move(&m).unwrap();
            }
        }
        if i % 9 == 0 {
            let cmd = ["MOVE", "STORE", "FETCH"][i / 9 % 3];
            t.srv.with(|s| {
                s.drop_after.insert(cmd.into(), 1);
                s.add("INBOX", mail(&format!("x{i}"), &format!("X{i}")), &[], now());
            });
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    t.until("queue empty", |t| t.settled()).await;
    t.srv.with(|s| s.drop_after.clear());
    t.engine.restart_all();
    t.until("agreement", |t| {
        t.settled() && ["INBOX", "Archive", "Trash", "Junk"].iter().all(|b| {
            let server: std::collections::HashSet<u32> = t.srv.lock().boxes[*b].msgs.iter().map(|m| m.uid).collect();
            t.engine.store.uids(t.folder(b)).unwrap() == server && t.rows(b).len() == server.len()
        })
    })
    .await;
    let s = t.srv.lock();
    assert_eq!((s.count("INBOX"), s.count("Archive"), s.count("Trash"), s.count("Junk")), (30 + 7, 15, 15, 0));
}
