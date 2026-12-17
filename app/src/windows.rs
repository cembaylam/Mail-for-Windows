//! Windows with the real Windows 11 frame: native title bar, snap layouts and Mica.

use crate::commands::App;
use mail_core::model::Role;
use tauri::window::{Effect, EffectsBuilder};
use tauri::{AppHandle, Manager, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

fn theme(app: &AppHandle) -> Option<Theme> {
    match app.state::<App>().settings.get().general.theme.as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    }
}

fn build<'a>(app: &'a AppHandle, label: &str, page: &str, title: &str) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(title)
        .theme(theme(app))
        .transparent(true)
        // Windows shows the backdrop wherever the window itself is painted black.
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .effects(EffectsBuilder::new().effect(Effect::Mica).build())
        .visible(false)
        .data_directory(app.state::<App>().data.join("WebView"))
        .zoom_hotkeys_enabled(false)
        // Messages must never navigate the app away; links open in the browser instead.
        .on_navigation(|url| matches!(url.host_str(), Some("tauri.localhost")) || url.scheme() == "about")
}

pub fn open_main(app: &AppHandle) -> tauri::Result<()> {
    // Dragging messages onto mailboxes needs the page's own drag and drop.
    build(app, "main", "index.html", "Mail").disable_drag_drop_handler().inner_size(1280.0, 820.0).min_inner_size(760.0, 480.0).center().build()?;
    Ok(())
}

pub fn show_main(app: &AppHandle) {
    match app.get_webview_window("main") {
        Some(w) => bring_up(&w),
        None => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = open_main(&app) {
                    log::error!(target: "Mail", "main window: {e}");
                }
            });
        }
    }
}

pub fn bring_up(w: &WebviewWindow) {
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
}

pub fn open_compose(app: &AppHandle, draft_id: &str, title: &str) -> tauri::Result<()> {
    let label = format!("compose-{draft_id}");
    if let Some(w) = app.get_webview_window(&label) {
        bring_up(&w);
        return Ok(());
    }
    let mut b = build(app, &label, &format!("compose.html?draft={draft_id}"), title)
        .inner_size(720.0, 620.0)
        .min_inner_size(460.0, 360.0);
    // Cascade from the main window like documents do.
    let open = app.webview_windows().keys().filter(|l| l.starts_with("compose-")).count() as f64;
    if let Some(main) = app.get_webview_window("main") {
        if let (Ok(p), Ok(s), Ok(f)) = (main.outer_position(), main.outer_size(), main.scale_factor()) {
            let (p, s) = (p.to_logical::<f64>(f), s.to_logical::<f64>(f));
            b = b.position(
                p.x + (s.width - 720.0).max(0.0) / 2.0 + open * 26.0,
                p.y + (s.height - 620.0).max(0.0) / 2.5 + open * 26.0,
            );
        }
    }
    b.build()?;
    Ok(())
}

pub fn apply_theme(app: &AppHandle) {
    let t = theme(app);
    for w in app.webview_windows().values() {
        let _ = w.set_theme(t);
    }
}

/// "Mail (3)" in the title bar and on the taskbar.
pub fn update_title(app: &AppHandle) {
    let (Some(w), Some(state)) = (app.get_webview_window("main"), app.try_state::<App>()) else { return };
    let unread: i64 = state
        .engine
        .store
        .folders()
        .map(|f| f.iter().filter(|f| f.role == Role::Inbox).map(|f| f.unread).sum())
        .unwrap_or(0);
    let title = if unread > 0 { format!("Mail ({unread})") } else { "Mail".into() };
    if w.title().is_ok_and(|t| t != title) {
        let _ = w.set_title(&title);
    }
}
