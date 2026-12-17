//! Everything the user interface can ask for. Commands are `async` so that none of them runs on
//! the window thread.

use crate::document::{self, Opened};
use crate::{notify, windows};
use mail_core::autoconfig::{self, Discovery};
use mail_core::compose::{self, Draft, DraftFile, FileData, Mode};
use mail_core::engine::{check_account, now, Engine, Event, Status};
use mail_core::mime;
use mail_core::model::*;
use mail_core::secrets::{account_key, SecretStore};
use mail_core::settings::{General, SettingsFile};
use mail_core::{MailError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

pub struct App {
    pub engine: Arc<Engine>,
    pub settings: SettingsFile,
    secrets: Arc<dyn SecretStore>,
    pub data: PathBuf,
    problem: Mutex<Option<String>>,
    accounts: Mutex<Vec<Account>>,
    /// Drafts handed to composer windows that have not asked for them yet.
    opening: Mutex<HashMap<String, Draft>>,
}

impl App {
    pub fn new(engine: Arc<Engine>, settings: SettingsFile, secrets: Arc<dyn SecretStore>, data: PathBuf, problem: Option<String>) -> App {
        App {
            engine,
            settings,
            secrets,
            data,
            problem: Mutex::new(problem),
            accounts: Mutex::default(),
            opening: Mutex::default(),
        }
    }

    pub fn set_problem(&self, p: Option<String>) {
        *self.problem.lock().unwrap() = p;
    }

    pub fn apply_settings(&self, app: &AppHandle) -> Result<Vec<Account>> {
        let accounts = self.engine.apply(&self.settings.get())?;
        *self.accounts.lock().unwrap() = accounts.clone();
        let _ = app.emit("mail", Event::Settings);
        windows::apply_theme(app);
        Ok(accounts)
    }

    fn account(&self, id: i64) -> Result<Account> {
        self.accounts
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or_else(|| MailError::invalid("Add a mail account first."))
    }

    fn body(&self, id: i64) -> Result<Vec<u8>> {
        self.engine.store.body(id)?.ok_or_else(|| MailError::invalid("This message has not been downloaded yet."))
    }
}

type S<'a> = State<'a, App>;

pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        ready, bootstrap, folders, list, all_ids, thread, open_message, open_attachment, save_attachment, save_all,
        set_flag, move_to_role, move_to_folder, delete, undo_move, empty_folder, sync_now, compose_new, compose_reply,
        compose_mailto, compose_draft, load_draft, save_draft, keep_draft, discard_draft, pick_files, add_files,
        add_image, send, cancel_send, retry_send, contacts, discover, save_account, remove_account, set_general,
        open_settings_file, open_url
    ]
}

/// A window has drawn its first frame and can be shown without flicker.
#[tauri::command]
async fn ready(window: tauri::WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    general: General,
    accounts: Vec<Account>,
    statuses: HashMap<i64, Status>,
    settings_path: String,
    problem: Option<String>,
    /// The clock chosen in the Windows settings.
    clock24: bool,
}

fn clock24() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey("Control Panel\\International")
        .and_then(|k| k.get_value::<String, _>("sShortTime"))
        .is_ok_and(|f| f.contains('H'))
}

#[tauri::command]
async fn bootstrap(s: S<'_>) -> Result<Bootstrap> {
    Ok(Bootstrap {
        general: s.settings.get().general,
        accounts: s.accounts.lock().unwrap().clone(),
        statuses: s.engine.statuses(),
        settings_path: s.settings.path().display().to_string(),
        problem: s.problem.lock().unwrap().clone(),
        clock24: clock24(),
    })
}

#[derive(Serialize)]
struct Folders {
    folders: Vec<Folder>,
    flagged: i64,
    outbox: Vec<OutboxItem>,
}

#[tauri::command]
async fn folders(s: S<'_>) -> Result<Folders> {
    let st = &s.engine.store;
    Ok(Folders { folders: st.folders()?, flagged: st.flagged_count()?, outbox: st.outbox()? })
}

#[tauri::command]
async fn list(s: S<'_>, view: View, offset: i64, limit: i64) -> Result<Page> {
    s.engine.store.list(&view, offset.max(0), limit.clamp(1, 1_000_000))
}

#[tauri::command]
async fn all_ids(s: S<'_>, view: View) -> Result<Vec<i64>> {
    s.engine.store.all_ids(&view)
}

/// The messages to show for a row: the whole conversation or just the one message.
#[tauri::command]
async fn thread(s: S<'_>, id: i64, threaded: bool) -> Result<Vec<MessageMeta>> {
    let Some(m) = s.engine.store.message(id)? else { return Ok(vec![]) };
    if threaded {
        s.engine.store.thread(m.thread_id, Some(m.folder_id))
    } else {
        Ok(vec![m])
    }
}

#[tauri::command]
async fn open_message(s: S<'_>, id: i64, remote: bool) -> Result<Opened> {
    s.engine.ensure_body(id).await?;
    let allow = remote || s.settings.get().general.load_remote_images;
    let raw = s.body(id)?;
    Ok(tokio::task::block_in_place(|| document::build(id, &raw, allow)))
}

// ---- attachments ---------------------------------------------------------------------------

/// Marks a file as coming from the internet, so that Windows and Office open it with care.
fn mark_of_the_web(path: &Path) {
    let mut p = path.as_os_str().to_owned();
    p.push(":Zone.Identifier");
    let _ = std::fs::write(PathBuf::from(p), "[ZoneTransfer]\r\nZoneId=3\r\n");
}

fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data).map_err(|e| MailError::invalid(format!("{}: {e}", path.display())))?;
    mark_of_the_web(path);
    Ok(())
}

/// `report.pdf`, `report (2).pdf`, …
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = p.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    (1..)
        .map(|i| dir.join(if i == 1 { name.to_string() } else { format!("{stem} ({i}){ext}") }))
        .find(|p| !p.exists())
        .unwrap_or_else(|| dir.join(name))
}

fn attachment(s: &App, id: i64, index: u32) -> Result<mime::Part> {
    mime::part_by_index(&s.body(id)?, index).ok_or_else(|| MailError::invalid("This attachment cannot be read."))
}

#[tauri::command]
async fn open_attachment(s: S<'_>, id: i64, index: u32) -> Result<()> {
    let p = attachment(&s, id, index)?;
    let dir = s.data.join("Attachments").join(format!("{id}-{index}"));
    std::fs::create_dir_all(&dir).map_err(|e| MailError::invalid(e.to_string()))?;
    let path = free_name(&dir, &p.name);
    write_file(&path, &p.data)?;
    opener::open(&path).map_err(|e| MailError::invalid(format!("{} cannot be opened. {e}", p.name)))
}

#[tauri::command]
async fn save_attachment(app: AppHandle, s: S<'_>, id: i64, index: u32) -> Result<bool> {
    let p = attachment(&s, id, index)?;
    let picked = tokio::task::block_in_place(|| app.dialog().file().set_file_name(&p.name).blocking_save_file());
    let Some(path) = picked.and_then(|f| f.into_path().ok()) else { return Ok(false) };
    write_file(&path, &p.data)?;
    Ok(true)
}

#[tauri::command]
async fn save_all(app: AppHandle, s: S<'_>, id: i64) -> Result<usize> {
    let raw = s.body(id)?;
    let list = mime::parse(&raw).map(|m| mime::attachments_of(&m)).unwrap_or_default();
    let picked = tokio::task::block_in_place(|| app.dialog().file().blocking_pick_folder());
    let Some(dir) = picked.and_then(|f| f.into_path().ok()) else { return Ok(0) };
    for a in &list {
        if let Some(p) = mime::part_by_index(&raw, a.index) {
            write_file(&free_name(&dir, &p.name), &p.data)?;
        }
    }
    Ok(list.len())
}

// ---- actions -------------------------------------------------------------------------------

#[tauri::command]
async fn set_flag(s: S<'_>, ids: Vec<i64>, flag: Flag, value: bool) -> Result<Vec<i64>> {
    s.engine.set_flag(&ids, flag, value)
}

#[tauri::command]
async fn move_to_role(s: S<'_>, ids: Vec<i64>, role: Role) -> Result<Vec<(i64, i64)>> {
    s.engine.move_to_role(&ids, role)
}

#[tauri::command]
async fn move_to_folder(s: S<'_>, ids: Vec<i64>, dest: i64) -> Result<Vec<(i64, i64)>> {
    s.engine.move_to_folder(&ids, dest)
}

#[tauri::command]
async fn delete(s: S<'_>, ids: Vec<i64>) -> Result<Vec<(i64, i64)>> {
    s.engine.delete(&ids)
}

#[tauri::command]
async fn undo_move(s: S<'_>, moved: Vec<(i64, i64)>) -> Result<()> {
    s.engine.undo_move(&moved)
}

#[tauri::command]
async fn empty_folder(s: S<'_>, folder: i64) -> Result<()> {
    s.engine.empty_folder(folder)
}

#[tauri::command]
async fn sync_now(s: S<'_>) -> Result<()> {
    s.engine.sync_now();
    Ok(())
}

// ---- writing -------------------------------------------------------------------------------

fn open_composer(app: &AppHandle, s: &App, d: Draft) -> Result<()> {
    let title = if d.subject.is_empty() { "New Message".to_string() } else { d.subject.clone() };
    let id = d.id.clone();
    s.opening.lock().unwrap().insert(id.clone(), d);
    windows::open_compose(app, &id, &title).map_err(|e| MailError::invalid(e.to_string()))
}

fn store_files(s: &App, d: &mut Draft, files: Vec<FileData>) -> Result<Vec<FileData>> {
    let mut out = Vec::new();
    for mut f in files {
        let saved = s.engine.store.add_draft_file(&d.id, &f.name, &f.mime, &f.cid, &f.data)?;
        f.id = saved.id;
        if f.cid.is_empty() {
            d.files.push(saved);
        }
        out.push(f);
    }
    Ok(out)
}

#[tauri::command]
async fn compose_new(app: AppHandle, s: S<'_>, account: i64) -> Result<()> {
    let d = compose::new_draft(&s.account(account)?);
    open_composer(&app, &s, d)
}

#[tauri::command]
pub async fn compose_mailto(app: AppHandle, url: String) -> Result<()> {
    let s = app.state::<App>();
    let a = s.accounts.lock().unwrap().first().cloned().ok_or_else(|| MailError::invalid("Add a mail account first."))?;
    open_composer(&app, &s, compose::from_mailto(&a, &url))
}

#[tauri::command]
async fn compose_reply(app: AppHandle, s: S<'_>, id: i64, mode: Mode, date: String) -> Result<()> {
    s.engine.ensure_body(id).await?;
    let m = s.engine.store.message(id)?.ok_or_else(|| MailError::invalid("This message no longer exists."))?;
    let a = s.account(m.account_id)?;
    let raw = s.body(id)?;
    let (original, mut files) = compose::reopen(a.id, id, &raw)?;
    if mode != Mode::Forward {
        // Answers carry the pictures inside the text, but not the attachments.
        files.retain(|f| !f.cid.is_empty());
    }
    let mut d = compose::respond(&a, &m, "\u{1}", mode, &date);
    let files = store_files(&s, &mut d, files)?;
    d.html = d.html.replace('\u{1}', &compose::link_inline(&original.html, &files));
    open_composer(&app, &s, d)
}

/// Continues a message from the Drafts mailbox.
#[tauri::command]
async fn compose_draft(app: AppHandle, s: S<'_>, id: i64) -> Result<()> {
    s.engine.ensure_body(id).await?;
    let m = s.engine.store.message(id)?.ok_or_else(|| MailError::invalid("This draft no longer exists."))?;
    let (mut d, files) = compose::reopen(m.account_id, id, &s.body(id)?)?;
    // One window per stored draft, however often it is double-clicked.
    d.id = format!("stored{id}");
    let files = store_files(&s, &mut d, files)?;
    d.html = compose::link_inline(&d.html, &files);
    open_composer(&app, &s, d)
}

#[tauri::command]
async fn load_draft(s: S<'_>, id: String) -> Result<Draft> {
    let waiting = s.opening.lock().unwrap().remove(&id);
    match waiting {
        Some(d) => Ok(d),
        // The page was reloaded.
        None => s.engine.store.draft(&id)?.ok_or_else(|| MailError::invalid("This draft no longer exists.")),
    }
}

#[tauri::command]
async fn save_draft(s: S<'_>, draft: Draft) -> Result<()> {
    s.engine.store.save_draft(&draft, now())
}

#[tauri::command]
async fn keep_draft(s: S<'_>, draft: Draft) -> Result<()> {
    s.engine.keep_draft(&s.account(draft.account_id)?, &draft)?;
    Ok(())
}

#[tauri::command]
async fn discard_draft(s: S<'_>, draft: Draft, delete_stored: bool) -> Result<()> {
    s.engine.store.drop_draft(&draft.id)?;
    if let (true, Some(id)) = (delete_stored, draft.source) {
        s.engine.delete(&[id])?;
    }
    Ok(())
}

const MAX_FILE: u64 = 35 << 20;

fn mime_of(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "ics" => "text/calendar",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn attach(s: &App, draft: &str, paths: Vec<PathBuf>) -> Result<Vec<DraftFile>> {
    let mut out = Vec::new();
    for p in paths {
        let err = |e: std::io::Error| MailError::invalid(format!("{}: {e}", p.display()));
        let m = std::fs::metadata(&p).map_err(err)?;
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("File");
        if m.is_dir() {
            return Err(MailError::invalid(format!("“{name}” is a folder. Compress it to a ZIP file first.")));
        }
        if m.len() > MAX_FILE {
            return Err(MailError::invalid(format!("“{name}” is too large to send by mail.")));
        }
        // Read it now: the file may be moved or changed before the message is sent.
        let data = std::fs::read(&p).map_err(err)?;
        out.push(s.engine.store.add_draft_file(draft, name, mime_of(&p), "", &data)?);
    }
    Ok(out)
}

#[tauri::command]
async fn pick_files(window: tauri::WebviewWindow, s: S<'_>, draft: String) -> Result<Vec<DraftFile>> {
    let picked = tokio::task::block_in_place(|| window.dialog().file().set_parent(&window).blocking_pick_files());
    let paths = picked.unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).collect();
    attach(&s, &draft, paths)
}

#[tauri::command]
async fn add_files(s: S<'_>, draft: String, paths: Vec<PathBuf>) -> Result<Vec<DraftFile>> {
    attach(&s, &draft, paths)
}

/// A pasted picture. Returns the address to show it under.
#[tauri::command]
async fn add_image(s: S<'_>, draft: String, mime: String, data: Vec<u8>) -> Result<String> {
    if !mime.starts_with("image/") {
        return Err(MailError::invalid("Only pictures can be inserted into the text."));
    }
    let ext = mime[6..].split('+').next().unwrap_or("png");
    let cid = format!("{}@mail", compose::random_id());
    let f = s.engine.store.add_draft_file(&draft, &format!("image.{ext}"), &mime, &cid, &data)?;
    Ok(compose::file_url(f.id))
}

#[tauri::command]
async fn send(s: S<'_>, draft: Draft) -> Result<i64> {
    s.engine.send(&s.account(draft.account_id)?, &draft)
}

/// Undo Send, or editing a message that could not be sent.
#[tauri::command]
async fn cancel_send(app: AppHandle, s: S<'_>, id: i64, reopen: bool) -> Result<()> {
    let d = s.engine.cancel_send(id)?;
    if reopen {
        open_composer(&app, &s, d)
    } else {
        s.engine.store.drop_draft(&d.id)
    }
}

#[tauri::command]
async fn retry_send(s: S<'_>, id: i64) -> Result<()> {
    s.engine.retry_send(id)
}

#[tauri::command]
async fn contacts(s: S<'_>, text: String) -> Result<Vec<Addr>> {
    s.engine.store.suggest_contacts(&text, 8)
}

// ---- settings ------------------------------------------------------------------------------

#[tauri::command]
async fn discover(email: String) -> Result<Discovery> {
    autoconfig::discover(&email).await
}

#[derive(Deserialize)]
struct Password(String);

/// Adds or changes an account. The servers are tried first, so a saved account is one that works.
#[tauri::command]
async fn save_account(app: AppHandle, s: S<'_>, account: Account, password: Option<Password>) -> Result<()> {
    let key = account_key(&account.email);
    let old = s.accounts.lock().unwrap().iter().find(|a| a.email.eq_ignore_ascii_case(&account.email)).cloned();
    let connection = |a: &Account| (a.imap.clone(), a.smtp.clone(), a.username.clone());
    let new_password = password.map(|p| p.0).filter(|p| !p.is_empty());
    let moved = old.as_ref().is_none_or(|o| connection(o) != connection(&account));
    if moved || new_password.is_some() {
        let pw = match &new_password {
            Some(p) => p.clone(),
            None => s.secrets.get(&key)?.ok_or_else(|| MailError::Auth("Enter the password for this account.".into()))?,
        };
        // Google shows app passwords in groups of four; the spaces are not part of them.
        let compact: String = pw.split_whitespace().collect();
        let pw = if account.imap.host.ends_with("gmail.com") && compact.len() == 16 { compact } else { pw };
        check_account(&account, &pw).await?;
        s.secrets.set(&key, &pw)?;
    }
    s.settings.save_account(&account)?;
    s.apply_settings(&app)?;
    if let (Some(o), false, true) = (old, moved, new_password.is_some()) {
        s.engine.restart(o.id);
    }
    Ok(())
}

#[tauri::command]
async fn remove_account(app: AppHandle, s: S<'_>, email: String) -> Result<()> {
    s.settings.remove_account(&email)?;
    s.apply_settings(&app)?;
    s.secrets.delete(&account_key(&email))?;
    s.engine.store.delete_account(&email)
}

#[tauri::command]
async fn set_general(app: AppHandle, s: S<'_>, general: General) -> Result<()> {
    s.settings.set_general(&general)?;
    s.apply_settings(&app)?;
    Ok(())
}

#[tauri::command]
async fn open_settings_file(s: S<'_>) -> Result<()> {
    // Not every PC has a program for .toml files, but every PC has Notepad.
    std::process::Command::new("notepad.exe")
        .arg(s.settings.path())
        .spawn()
        .map(|_| ())
        .map_err(|e| MailError::invalid(e.to_string()))
}

#[tauri::command]
async fn open_url(app: AppHandle, url: String) -> Result<()> {
    let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
    match scheme.as_str() {
        "mailto" => compose_mailto(app, url).await,
        "http" | "https" | "tel" => opener::open_browser(&url).map_err(|e| MailError::invalid(e.to_string())),
        _ => Err(MailError::invalid("This kind of link cannot be opened.")),
    }
}

// ---- notifications -------------------------------------------------------------------------

pub fn announce(app: &AppHandle, ids: &[i64]) {
    let Some(s) = app.try_state::<App>() else { return };
    if !s.settings.get().general.notifications {
        return;
    }
    let messages: Vec<MessageMeta> = ids.iter().filter_map(|id| s.engine.store.message(*id).ok().flatten()).collect();
    let go = |app: &AppHandle, id: i64| {
        let app = app.clone();
        move || {
            windows::show_main(&app);
            let _ = app.emit("show-message", id);
        }
    };
    if let (true, Some(m)) = (messages.len() > 3, messages.first()) {
        let mut names: Vec<&str> = Vec::new();
        for m in &messages {
            if !names.contains(&m.from.display()) {
                names.push(m.from.display());
            }
        }
        names.truncate(4);
        notify::show(&format!("{} new messages", messages.len()), &names.join(", "), "", go(app, m.id));
        return;
    }
    for m in &messages {
        let subject = if m.subject.is_empty() { "(No Subject)" } else { &m.subject };
        notify::show(m.from.display(), subject, &m.preview.chars().take(120).collect::<String>(), go(app, m.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_overwrites_files() {
        let d = tempfile::tempdir().unwrap();
        for want in ["a.pdf", "a (2).pdf", "a (3).pdf"] {
            let p = free_name(d.path(), "a.pdf");
            assert_eq!(p.file_name().unwrap(), want);
            write_file(&p, b"x").unwrap();
        }
        assert_eq!(free_name(d.path(), "noext").file_name().unwrap(), "noext");
    }

    #[test]
    fn downloads_are_marked() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.docx");
        write_file(&p, b"x").unwrap();
        let zone = std::fs::read_to_string(format!("{}:Zone.Identifier", p.display())).unwrap();
        assert!(zone.contains("ZoneId=3"));
    }

    #[test]
    fn knows_common_types() {
        assert_eq!(mime_of(Path::new("A.PDF")), "application/pdf");
        assert_eq!(mime_of(Path::new("x")), "application/octet-stream");
    }
}
