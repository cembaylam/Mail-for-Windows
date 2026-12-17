//! The local database: lists, conversations, search and the optimistic operation queue.

use mail_core::compose::{self, Draft};
use mail_core::model::*;
use mail_core::store::{ServerFolder, Store};

struct T {
    s: Store,
    _dir: tempfile::TempDir,
    a: Account,
    inbox: i64,
}

fn account(email: &str) -> Account {
    Account {
        id: 0,
        label: email.into(),
        email: email.into(),
        full_name: "Me".into(),
        username: email.into(),
        imap: Server::new("h", 1, Security::None),
        smtp: Server::new("h", 1, Security::None),
        signature: String::new(),
    }
}

fn sf(path: &str, role: Role) -> ServerFolder {
    ServerFolder { path: path.into(), display_path: path.into(), role, selectable: true, holds_all: false }
}

fn setup() -> T {
    setup_with(vec![
        sf("INBOX", Role::Inbox),
        sf("Sent", Role::Sent),
        sf("Trash", Role::Trash),
        sf("Work", Role::Other),
    ])
}

fn setup_with(f: Vec<ServerFolder>) -> T {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("m.db")).unwrap();
    let a = s.sync_accounts(&[account("me@example.com")]).unwrap().remove(0);
    s.replace_folders(a.id, &f).unwrap();
    let inbox = folder(&s, a.id, "INBOX");
    T { s, _dir: dir, a, inbox }
}

fn folder(s: &Store, account: i64, path: &str) -> i64 {
    s.account_folders(account).unwrap().into_iter().find(|f| f.path == path).unwrap().id
}

fn msg(uid: u32, id: &str, subject: &str, date: i64, refs: &[&str]) -> Incoming {
    Incoming {
        uid,
        flags: Flags::default(),
        size: 100,
        envelope: Envelope {
            message_id: id.into(),
            references: refs.iter().map(|s| s.to_string()).collect(),
            subject: subject.into(),
            from: Addr::new(&format!("Sender {uid}"), &format!("s{uid}@example.com")),
            to: vec![Addr::new("Me", "me@example.com")],
            date,
            ..Envelope::default()
        },
    }
}

fn view(folder: i64) -> View {
    View { folder: Some(folder), threaded: true, ..View::default() }
}

fn subjects(s: &Store, v: &View) -> Vec<String> {
    s.list(v, 0, 100).unwrap().rows.into_iter().map(|r| r.subject).collect()
}

impl T {
    fn add(&self, m: &[Incoming]) -> Vec<i64> {
        self.s.insert_incoming(self.inbox, m).unwrap().new_ids
    }
    fn path(&self, p: &str) -> i64 {
        folder(&self.s, self.a.id, p)
    }
    fn ops(&self) -> Vec<OpKind> {
        self.s.ops(self.a.id, 100).unwrap().into_iter().map(|o| o.kind).collect()
    }
}

#[test]
fn lists_newest_first_in_pages() {
    let t = setup();
    let batch: Vec<_> = (1..=120).map(|i| msg(i, &format!("m{i}"), &format!("S{i}"), i as i64, &[])).collect();
    assert_eq!(t.add(&batch).len(), 120);
    let p = t.s.list(&view(t.inbox), 0, 50).unwrap();
    assert_eq!((p.total, p.unread, p.rows.len()), (120, 120, 50));
    assert_eq!(p.rows[0].subject, "S120");
    let p = t.s.list(&view(t.inbox), 100, 50).unwrap();
    assert_eq!(p.rows.len(), 20);
    assert_eq!(p.rows[19].subject, "S1");
    let flat = View { threaded: false, ..view(t.inbox) };
    assert_eq!(t.s.list(&flat, 0, 50).unwrap().rows[0].subject, "S120");
    assert_eq!(t.s.all_ids(&flat).unwrap().len(), 120);
}

#[test]
fn inserting_twice_changes_nothing() {
    let t = setup();
    t.add(&[msg(1, "a", "A", 1, &[])]);
    assert!(t.add(&[msg(1, "a", "A", 1, &[])]).is_empty());
    assert_eq!(t.s.list(&view(t.inbox), 0, 9).unwrap().total, 1);
}

#[test]
fn conversations_form_in_any_order() {
    let t = setup();
    // The middle message arrives last and joins what looked like two conversations.
    t.add(&[msg(1, "a", "Plan", 1, &[])]);
    t.add(&[msg(3, "c", "Re: Plan", 3, &["b"])]);
    assert_eq!(t.s.list(&view(t.inbox), 0, 9).unwrap().total, 2);
    t.add(&[msg(2, "b", "Re: Plan", 2, &["a"])]);
    let p = t.s.list(&view(t.inbox), 0, 9).unwrap();
    assert_eq!(p.total, 1);
    let r = &p.rows[0];
    assert_eq!((r.count, r.ids.len(), r.date), (3, 3, 3));
    assert_eq!(r.senders, "Sender 3, Sender 2, Sender 1");
    let th = t.s.thread(r.key, Some(t.inbox)).unwrap();
    assert_eq!(th.iter().map(|m| m.message_id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
}

#[test]
fn messages_without_id_stay_apart() {
    let t = setup();
    t.add(&[msg(1, "", "A", 1, &[]), msg(2, "", "B", 2, &[])]);
    assert_eq!(t.s.list(&view(t.inbox), 0, 9).unwrap().total, 2);
}

#[test]
fn a_conversation_row_shows_its_newest_message() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "Old", 10, &[]), msg(2, "b", "New", 20, &["a"])]);
    t.s.set_flag(&[ids[1]], Flag::Seen, true).unwrap();
    t.s.set_flag(&[ids[0]], Flag::Flagged, true).unwrap();
    let r = &t.s.list(&view(t.inbox), 0, 9).unwrap().rows[0];
    assert_eq!(r.subject, "New");
    assert!(r.unread && r.flagged, "state of any message shows on the row");
}

#[test]
fn filters() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[]), msg(2, "b", "B", 2, &[]), msg(3, "c", "C", 3, &[])]);
    t.s.set_flag(&[ids[0]], Flag::Seen, true).unwrap();
    t.s.set_flag(&[ids[2]], Flag::Flagged, true).unwrap();
    assert_eq!(subjects(&t.s, &View { only_unread: true, ..view(t.inbox) }), ["C", "B"]);
    assert_eq!(subjects(&t.s, &View { only_flagged: true, ..view(t.inbox) }), ["C"]);
    assert_eq!(subjects(&t.s, &View { only_attachments: true, ..view(t.inbox) }), [""; 0]);
    assert_eq!(subjects(&t.s, &View { flagged: true, ..View::default() }), ["C"]);
    assert_eq!(subjects(&t.s, &View { role: Some(Role::Inbox), ..View::default() }), ["C", "B", "A"]);
    assert_eq!(subjects(&t.s, &View { role: Some(Role::Junk), ..View::default() }), [""; 0]);
    assert_eq!(t.s.flagged_count().unwrap(), 1);
    let f = t.s.folders().unwrap();
    let inbox = f.iter().find(|f| f.role == Role::Inbox).unwrap();
    assert_eq!((inbox.total, inbox.unread), (3, 2));
}

#[test]
fn search_covers_everything_people_remember() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "İstanbul gezisi", 1, &[]), msg(2, "b", "Invoice 2041", 2, &[])]);
    t.s.save_body(ids[1], b"Subject: x\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nTotal caf\xc3\xa9 amount due").unwrap();
    let find = |q: &str| subjects(&t.s, &View { query: q.into(), ..View::default() });
    assert_eq!(find("istanbul"), ["İstanbul gezisi"]);
    assert_eq!(find("ISTAN gez"), ["İstanbul gezisi"]);
    assert_eq!(find("cafe due"), ["Invoice 2041"]);
    assert_eq!(find("2041"), ["Invoice 2041"]);
    assert_eq!(find("from:\"sender 1\""), ["İstanbul gezisi"]);
    assert_eq!(find("to:me@example.com").len(), 2);
    assert_eq!(find("subject:amount"), [""; 0]);
    assert_eq!(find("is:unread").len(), 2);
    assert_eq!(find("\"\" * ( NEAR"), [""; 0]);
    assert_eq!(find("***"), [""; 0]);
    let narrowed = View { query: "invoice".into(), ..view(t.path("Sent")) };
    assert!(subjects(&t.s, &narrowed).is_empty(), "search respects the mailbox");
    t.s.delete_forever(&[ids[1]]).unwrap();
    assert!(find("invoice").is_empty());
}

#[test]
fn bodies_give_preview_and_attachments() {
    let t = setup();
    let id = t.add(&[msg(1, "a", "A", 1, &[])])[0];
    assert_eq!(t.s.bodies_wanted(t.a.id, 0, 1000, 10).unwrap(), vec![(id, t.inbox, 1, 100)]);
    assert!(t.s.bodies_wanted(t.a.id, 2, 1000, 10).unwrap().is_empty(), "too old");
    assert!(t.s.bodies_wanted(t.a.id, 0, 99, 10).unwrap().is_empty(), "too large");
    t.s.save_body(id, b"Subject: A\r\n\r\nHello\r\n  world").unwrap();
    let m = t.s.message(id).unwrap().unwrap();
    assert!(m.has_body && !m.has_attachments);
    assert_eq!(m.preview, "Hello world");
    assert!(t.s.body(id).unwrap().unwrap().ends_with(b"world"));
    assert!(t.s.bodies_wanted(t.a.id, 0, 1000, 10).unwrap().is_empty());
    t.s.save_body(9999, b"x").unwrap(); // the message vanished meanwhile
}

#[test]
fn flag_changes_are_queued_and_cancel_out() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[])]);
    assert_eq!(t.s.set_flag(&ids, Flag::Seen, true).unwrap(), ids);
    assert!(t.s.set_flag(&ids, Flag::Seen, true).unwrap().is_empty(), "no change, no work");
    assert_eq!(t.ops(), vec![OpKind::Flag { flag: Flag::Seen, value: true }]);
    t.s.set_flag(&ids, Flag::Seen, false).unwrap();
    assert!(t.ops().is_empty(), "undone before it was sent");
}

#[test]
fn server_flags_do_not_override_pending_changes() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[]), msg(2, "b", "B", 2, &[])]);
    t.s.set_flag(&[ids[0]], Flag::Seen, true).unwrap();
    let server = [(1, Flags::default()), (2, Flags { seen: true, flagged: true, ..Flags::default() })];
    assert_eq!(t.s.update_flags(t.inbox, &server).unwrap(), 1);
    assert!(t.s.message(ids[0]).unwrap().unwrap().seen);
    assert!(t.s.message(ids[1]).unwrap().unwrap().flagged);
    assert_eq!(t.s.update_flags(t.inbox, &server).unwrap(), 0);
}

#[test]
fn moving_is_instant_and_can_be_undone() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[])]);
    let work = t.path("Work");
    let moved = t.s.move_to_folder(&ids, work).unwrap();
    assert_eq!(moved, vec![(ids[0], t.inbox)]);
    assert!(subjects(&t.s, &view(t.inbox)).is_empty());
    assert_eq!(subjects(&t.s, &view(work)), ["A"]);
    assert!(t.s.move_to_folder(&ids, work).unwrap().is_empty());
    let m = t.s.message(ids[0]).unwrap().unwrap();
    assert_eq!((m.srv_folder_id, m.uid), (Some(t.inbox), Some(1)), "the server has not heard of it yet");
    // A sync in between must not bring it back.
    assert!(t.add(&[msg(1, "a", "A", 1, &[])]).is_empty());
    t.s.move_to_folder(&ids, t.inbox).unwrap();
    assert_eq!(subjects(&t.s, &view(t.inbox)), ["A"]);
}

#[test]
fn a_finished_move_adopts_the_new_uid() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[])]);
    let work = t.path("Work");
    t.s.move_to_folder(&ids, work).unwrap();
    let op = t.s.ops(t.a.id, 1).unwrap().remove(0);
    t.s.op_done(&op).unwrap();
    assert!(t.ops().is_empty());
    let r = t.s.insert_incoming(work, &[msg(77, "a", "A", 1, &[])]).unwrap();
    assert_eq!((r.adopted, r.new_ids.len()), (1, 0));
    assert_eq!(t.s.message(ids[0]).unwrap().unwrap().uid, Some(77));
    assert_eq!(t.s.drop_unmatched(work).unwrap(), 0);
}

#[test]
fn unmatched_leftovers_disappear_but_hand_over_their_content() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[])]);
    t.s.save_body(ids[0], b"Subject: A\r\n\r\nText").unwrap();
    let work = t.path("Work");
    let twin = t.s.insert_incoming(work, &[msg(50, "a", "A", 1, &[])]).unwrap().new_ids[0];
    t.s.move_to_folder(&ids, work).unwrap();
    assert_eq!(t.s.drop_unmatched(work).unwrap(), 0, "operation still open");
    t.s.op_done(&t.s.ops(t.a.id, 1).unwrap()[0]).unwrap();
    assert_eq!(t.s.drop_unmatched(work).unwrap(), 1);
    let m = t.s.message(twin).unwrap().unwrap();
    assert!(m.has_body);
    assert_eq!(m.preview, "Text");
    assert!(t.s.body(twin).unwrap().is_some());
}

#[test]
fn messages_with_open_changes_outlive_their_uid() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[]), msg(2, "b", "B", 2, &[])]);
    t.s.move_to_folder(&ids[..1], t.path("Work")).unwrap();
    assert_eq!(t.s.remove_uids(t.inbox, &[1, 2, 3]).unwrap(), 2);
    assert!(t.s.message(ids[1]).unwrap().is_none());
    assert_eq!(t.s.message(ids[0]).unwrap().unwrap().uid, None);
    assert_eq!(t.ops().len(), 1);
}

#[test]
fn a_rejected_move_returns_the_message() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[])]);
    t.s.move_to_folder(&ids, t.path("Work")).unwrap();
    t.s.op_abandoned(&t.s.ops(t.a.id, 1).unwrap()[0]).unwrap();
    assert_eq!(subjects(&t.s, &view(t.inbox)), ["A"]);
    t.s.delete_forever(&ids).unwrap();
    assert!(subjects(&t.s, &view(t.inbox)).is_empty());
    t.s.op_abandoned(&t.s.ops(t.a.id, 1).unwrap()[0]).unwrap();
    assert_eq!(subjects(&t.s, &view(t.inbox)), ["A"]);
}

#[test]
fn missing_role_folders_are_created_where_the_server_allows() {
    let t = setup();
    let id = t.s.ensure_role(t.a.id, Role::Archive).unwrap();
    assert_eq!(t.s.folder(id).unwrap().unwrap().path, "Archive");
    assert!(t.s.folder(id).unwrap().unwrap().pending_create);
    assert_eq!(t.s.ensure_role(t.a.id, Role::Archive).unwrap(), id);
    // A refresh from the server must not remove what has not been created yet.
    t.s.replace_folders(t.a.id, &[sf("INBOX", Role::Inbox)]).unwrap();
    assert!(t.s.folder(id).unwrap().is_some());

    let t = setup_with(vec![sf("INBOX", Role::Inbox), sf("INBOX.Sent", Role::Sent)]);
    let id = t.s.ensure_role(t.a.id, Role::Trash).unwrap();
    assert_eq!(t.s.folder(id).unwrap().unwrap().path, "INBOX.Trash");
}

#[test]
fn renumbered_mailboxes_start_over() {
    let t = setup();
    assert!(!t.s.check_uidvalidity(t.inbox, 1).unwrap());
    t.add(&[msg(1, "a", "A", 1, &[])]);
    assert!(!t.s.check_uidvalidity(t.inbox, 1).unwrap());
    assert_eq!(t.s.uids(t.inbox).unwrap().len(), 1);
    assert!(t.s.check_uidvalidity(t.inbox, 2).unwrap());
    assert!(t.s.uids(t.inbox).unwrap().is_empty());
}

#[test]
fn removed_folders_and_accounts_take_their_mail_along() {
    let t = setup();
    t.add(&[msg(1, "a", "Findme", 1, &[])]);
    let q = View { query: "findme".into(), ..View::default() };
    assert!(t.s.replace_folders(t.a.id, &[sf("INBOX", Role::Inbox)]).unwrap());
    assert!(!t.s.replace_folders(t.a.id, &[sf("INBOX", Role::Inbox)]).unwrap(), "nothing new");
    assert_eq!(t.s.folders().unwrap().len(), 1);
    // Taking an account out of the settings hides it, putting it back restores it.
    t.s.sync_accounts(&[]).unwrap();
    assert!(t.s.folders().unwrap().is_empty());
    assert!(subjects(&t.s, &q).is_empty());
    let again = t.s.sync_accounts(&[account("ME@example.com")]).unwrap();
    assert_eq!(again[0].id, t.a.id);
    assert_eq!(subjects(&t.s, &q), ["Findme"]);
    t.s.delete_account("me@example.com").unwrap();
    assert!(t.s.folders().unwrap().is_empty());
}

#[test]
fn moving_between_accounts_is_refused() {
    let t = setup();
    let ids = t.add(&[msg(1, "a", "A", 1, &[])]);
    let two = t.s.sync_accounts(&[account("me@example.com"), account("you@example.com")]).unwrap();
    t.s.replace_folders(two[1].id, &[sf("INBOX", Role::Inbox)]).unwrap();
    let other = folder(&t.s, two[1].id, "INBOX");
    assert!(t.s.move_to_folder(&ids, other).is_err());
    assert_eq!(t.s.message(ids[0]).unwrap().unwrap().folder_id, t.inbox);
}

// ---- Gmail ---------------------------------------------------------------------------------

fn gmail() -> T {
    setup_with(vec![
        sf("INBOX", Role::Inbox),
        ServerFolder { holds_all: true, ..sf("All Mail", Role::Archive) },
        sf("Trash", Role::Trash),
    ])
}

#[test]
fn gmail_copies_stay_out_of_the_way() {
    let t = gmail();
    let all = t.path("All Mail");
    let id = t.add(&[msg(1, "a", "Hello", 1, &[])])[0];
    t.s.insert_incoming(all, &[msg(10, "a", "Hello", 1, &[]), msg(11, "b", "Hello archived", 2, &[])]).unwrap();
    let q = View { query: "hello".into(), ..View::default() };
    assert_eq!(subjects(&t.s, &q), ["Hello archived", "Hello"], "no duplicates in search");
    let wanted: Vec<u32> = t.s.bodies_wanted(t.a.id, 0, 1000, 10).unwrap().iter().map(|w| w.2).collect();
    assert_eq!(wanted, [11, 1], "every message is downloaded once");
    t.s.save_body(id, b"Subject: Hello\r\n\r\nContent").unwrap();
    let rows = t.s.list(&view(all), 0, 9).unwrap().rows;
    assert_eq!(rows[1].preview, "Content", "the copy shows the preview too");
    assert!(t.s.body(rows[1].ids[0]).unwrap().is_some(), "and opens without a download");
    let key = t.s.message(id).unwrap().unwrap().thread_id;
    assert_eq!(t.s.thread(key, None).unwrap().len(), 1);
    assert_eq!(t.s.list(&view(t.inbox), 0, 9).unwrap().rows[0].count, 1);
}

#[test]
fn gmail_copies_follow_flags_and_deletion() {
    let t = gmail();
    let all = t.path("All Mail");
    let id = t.add(&[msg(1, "a", "Hello", 1, &[])])[0];
    t.s.insert_incoming(all, &[msg(10, "a", "Hello", 1, &[])]).unwrap();
    t.s.set_flag(&[id], Flag::Flagged, true).unwrap();
    assert!(t.s.list(&view(all), 0, 9).unwrap().rows[0].flagged);
    assert_eq!(t.ops().len(), 1);
    assert_eq!(t.s.flagged_count().unwrap(), 1);
    assert_eq!(subjects(&t.s, &View { flagged: true, ..View::default() }), ["Hello"]);
    t.s.move_to_role(&[id], Role::Trash).unwrap();
    assert!(subjects(&t.s, &view(all)).is_empty());
}

// ---- contacts ------------------------------------------------------------------------------

#[test]
fn suggests_people_i_write_to_first() {
    let t = setup();
    let mut spam = msg(1, "a", "x", 5, &[]);
    spam.envelope.from = Addr::new("Anna Newsletter", "anna@shop.example");
    let mut robot = msg(2, "b", "x", 6, &[]);
    robot.envelope.from = Addr::new("Anna", "no-reply@shop.example");
    t.add(&[spam, robot]);
    let mut sent = msg(1, "c", "x", 1, &[]);
    sent.envelope.to = vec![Addr::new("Anna Işık", "isik@friends.example")];
    t.s.insert_incoming(t.path("Sent"), &[sent]).unwrap();
    let s = |q: &str| t.s.suggest_contacts(q, 5).unwrap().into_iter().map(|a| a.email).collect::<Vec<_>>();
    assert_eq!(s("ann"), ["isik@friends.example", "anna@shop.example"]);
    assert_eq!(s("ISIK"), ["isik@friends.example"], "found by address");
    assert_eq!(s("%"), [""; 0]);
    assert_eq!(s(""), [""; 0]);
}

// ---- drafts and outbox ---------------------------------------------------------------------

fn draft(t: &T) -> Draft {
    Draft { id: "d1".into(), account_id: t.a.id, to: vec![Addr::new("", "x@y.z")], subject: "Hi".into(), html: "<p>x</p>".into(), ..Draft::default() }
}

#[test]
fn drafts_are_autosaved_with_files() {
    let t = setup();
    let mut d = draft(&t);
    let f = t.s.add_draft_file(&d.id, "a.txt", "text/plain", "", b"hey").unwrap();
    let dropped = t.s.add_draft_file(&d.id, "b.txt", "text/plain", "", b"no").unwrap();
    t.s.add_draft_file(&d.id, "i.png", "image/png", "cid1", b"img").unwrap();
    d.files = vec![f.clone()];
    t.s.save_draft(&d, 1).unwrap();
    t.s.save_draft(&d, 2).unwrap();
    assert_eq!(t.s.drafts().unwrap(), vec![d.clone()]);
    let files = t.s.draft_files(&d).unwrap();
    assert_eq!(files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a.txt", "i.png"]);
    assert_eq!(t.s.draft_file(f.id).unwrap().unwrap().data, b"hey");
    t.s.add_draft_file("never saved", "c.txt", "text/plain", "", b"c").unwrap();
    assert_eq!(t.s.clean_files().unwrap(), 1);
    assert_eq!(t.s.draft_files(&d).unwrap().len(), 2);
    t.s.drop_draft(&d.id).unwrap();
    assert!(t.s.drafts().unwrap().is_empty() && t.s.draft_file(dropped.id).unwrap().is_none());
}

#[test]
fn outbox_life_cycle() {
    let t = setup();
    let orig = t.add(&[msg(1, "orig", "Q", 1, &[])])[0];
    let d = Draft { in_reply_to: "orig".into(), references: vec!["orig".into()], ..draft(&t) };
    t.s.save_draft(&d, 1).unwrap();
    let b = compose::build(&t.a, &d, &[], 100, true).unwrap();
    let id = t.s.enqueue_send(&d, &b, 50).unwrap();
    assert!(t.s.claim_send(t.a.id, 49).unwrap().is_none(), "still inside the undo window");
    assert_eq!(t.s.next_send_at(t.a.id).unwrap(), Some(50));
    let (item, raw) = t.s.claim_send(t.a.id, 50).unwrap().unwrap();
    assert_eq!((item.id, raw), (id, b.raw.clone()));
    assert!(t.s.claim_send(t.a.id, 50).unwrap().is_none(), "never claimed twice");
    assert!(t.s.cancel_send(id).unwrap().is_none(), "too late to cancel");
    t.s.send_later(id, 60, "busy").unwrap();
    assert_eq!(t.s.outbox().unwrap()[0].attempts, 1);
    let (item, _) = t.s.claim_send(t.a.id, 60).unwrap().unwrap();
    t.s.sent(&item, true).unwrap();
    assert!(t.s.outbox().unwrap().is_empty() && t.s.drafts().unwrap().is_empty());
    assert!(t.s.message(orig).unwrap().unwrap().answered);
    assert_eq!(subjects(&t.s, &view(t.path("Sent"))), ["Hi"]);
    let row = &t.s.list(&view(t.inbox), 0, 9).unwrap().rows[0];
    assert_eq!(row.count, 2, "my answer belongs to the conversation");
    assert!(t.ops().iter().any(|o| matches!(o, OpKind::Append { .. })));
}

#[test]
fn cancelled_and_interrupted_sends() {
    let t = setup();
    let d = draft(&t);
    let b = compose::build(&t.a, &d, &[], 1, true).unwrap();
    let id = t.s.enqueue_send(&d, &b, 5).unwrap();
    assert_eq!(t.s.cancel_send(id).unwrap().unwrap(), d);
    assert!(t.s.outbox().unwrap().is_empty());
    t.s.enqueue_send(&d, &b, 5).unwrap();
    t.s.claim_send(t.a.id, 5).unwrap().unwrap();
    assert_eq!(t.s.recover_outbox().unwrap(), 1);
    let o = &t.s.outbox().unwrap()[0];
    assert_eq!(o.state, OutboxState::Failed);
    assert!(o.error.contains("Check whether it arrived"));
    t.s.retry_send(o.id, 9).unwrap();
    assert!(t.s.claim_send(t.a.id, 9).unwrap().is_some());
}

#[test]
fn local_messages_deleted_before_upload_leave_no_trace() {
    let t = setup();
    let b = compose::build(&t.a, &draft(&t), &[], 1, true).unwrap();
    let id = t.s.add_local(t.path("Work"), &b.raw, Flags::default()).unwrap();
    assert_eq!(t.ops().len(), 1);
    t.s.delete_forever(&[id]).unwrap();
    assert!(t.ops().is_empty());
    assert!(t.s.message(id).unwrap().is_none());
}

#[test]
fn data_survives_reopening() {
    let t = setup();
    t.add(&[msg(1, "a", "A", 1, &[])]);
    let T { s, _dir, inbox, .. } = t;
    s.optimize().unwrap();
    drop(s);
    let s = Store::open(&_dir.path().join("m.db")).unwrap();
    assert_eq!(subjects(&s, &view(inbox)), ["A"]);
}

#[test]
fn reading_works_while_another_thread_writes() {
    let t = setup();
    std::thread::scope(|sc| {
        sc.spawn(|| {
            for i in 0..40u32 {
                let batch: Vec<_> = (1..=50).map(|j| msg(i * 50 + j, &format!("m{i}-{j}"), "S", j as i64, &[])).collect();
                t.add(&batch);
            }
        });
        for _ in 0..200 {
            let p = t.s.list(&view(t.inbox), 0, 50).unwrap();
            assert!(p.rows.len() <= 50 && p.total % 50 == 0, "only whole batches are visible");
        }
    });
    assert_eq!(t.s.list(&view(t.inbox), 0, 1).unwrap().total, 2000);
}

/// Not a benchmark, but a guard: with a mailbox this size every screen must stay instant.
#[test]
fn stays_fast_with_100_000_messages() {
    let t = setup();
    let t0 = std::time::Instant::now();
    for chunk in (1..=100_000u32).collect::<Vec<_>>().chunks(5000) {
        let batch: Vec<_> = chunk
            .iter()
            .map(|&i| {
                let root = format!("m{}", i - i % 4);
                msg(i, &format!("m{i}"), &format!("Subject number {i}"), i as i64, if i % 4 == 0 { &[] } else { std::slice::from_ref(&root) }.iter().map(|s| s.as_str()).collect::<Vec<_>>().as_slice())
            })
            .collect();
        t.add(&batch);
    }
    println!("insert 100k: {:?}", t0.elapsed());
    let time = |name: &str, f: &dyn Fn()| {
        f();
        let t0 = std::time::Instant::now();
        f();
        let d = t0.elapsed();
        println!("{name}: {d:?}");
        assert!(d.as_millis() < 400, "{name} took {d:?}");
    };
    time("first page", &|| assert_eq!(t.s.list(&view(t.inbox), 0, 60).unwrap().rows.len(), 60));
    time("deep page", &|| assert_eq!(t.s.list(&view(t.inbox), 20_000, 60).unwrap().rows.len(), 60));
    time("flat page", &|| drop(t.s.list(&View { threaded: false, ..view(t.inbox) }, 0, 60).unwrap()));
    time("search", &|| assert!(t.s.list(&View { query: "subject 9999".into(), threaded: true, ..View::default() }, 0, 60).unwrap().total > 0));
    time("folders", &|| drop(t.s.folders().unwrap()));
}
