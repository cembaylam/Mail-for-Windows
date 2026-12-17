#![windows_subsystem = "windows"]

mod commands;
mod document;
mod log_file;
mod notify;
mod windows;

use commands::App;
use mail_core::engine::{Engine, Event};
use mail_core::secrets::{account_key, CredentialManager, MemorySecrets, SecretStore};
use mail_core::settings::SettingsFile;
use mail_core::store::Store;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, RunEvent};

/// Where settings and mail live. `MAIL_HOME` runs an independent copy, for the demo and tests.
struct Places {
    settings: PathBuf,
    data: PathBuf,
    separate: bool,
}

fn places() -> Places {
    if let Some(home) = std::env::var_os("MAIL_HOME") {
        let home = PathBuf::from(home);
        return Places { settings: home.join("settings.toml"), data: home, separate: true };
    }
    let dir = |v: &str| PathBuf::from(std::env::var_os(v).unwrap_or_else(|| ".".into())).join("Mail for Windows");
    Places { settings: dir("APPDATA").join("settings.toml"), data: dir("LOCALAPPDATA"), separate: false }
}

fn main() {
    let places = places();
    let _ = std::fs::create_dir_all(&places.data);
    log_file::init(&places.data.join("mail.log"));

    let mut builder = tauri::Builder::default();
    if !places.separate {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
            windows::show_main(app);
            open_mailto(app, &args);
        }));
    }
    let data = places.data.clone();
    let result = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_filter(|label| label == "main")
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::SIZE
                        | tauri_plugin_window_state::StateFlags::POSITION
                        | tauri_plugin_window_state::StateFlags::MAXIMIZED,
                )
                .build(),
        )
        .register_asynchronous_uri_scheme_protocol("mail", |ctx, req, reply| {
            let app = ctx.app_handle().clone();
            std::thread::spawn(move || reply.respond(document::serve(&app, req.uri().path())));
        })
        .invoke_handler(commands::handler())
        .setup(move |app| {
            setup(app.handle(), &places)?;
            Ok(())
        })
        .build(tauri::generate_context!());
    let app = match result {
        Ok(a) => a,
        Err(e) => {
            log::error!(target: "Mail", "start: {e}");
            fatal(&e.to_string(), &data);
        }
    };
    let finished = AtomicBool::new(false);
    app.run(move |app, event| {
        if let RunEvent::ExitRequested { api, .. } = event {
            if finished.swap(true, SeqCst) {
                return;
            }
            // The windows are gone already; use the moment to send what is still waiting.
            api.prevent_exit();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let engine = app.state::<App>().engine.clone();
                engine.flush(Duration::from_secs(15)).await;
                engine.stop();
                let _ = engine.store.optimize();
                app.exit(0);
            });
        }
    });
}

fn fatal(message: &str, data: &std::path::Path) -> ! {
    let text = format!("Mail could not start.\n\n{message}\n\nDetails are in {}", data.join("mail.log").display());
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (text, title) = (wide(&text), wide("Mail"));
    // SAFETY: both strings are NUL terminated and live until the call returns.
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR);
    }
    std::process::exit(1)
}

fn setup(app: &AppHandle, places: &Places) -> Result<(), Box<dyn std::error::Error>> {
    let (settings, problem) = SettingsFile::open(&places.settings)?;
    let store = Arc::new(Store::open(&places.data.join("mail.db"))?);
    let secrets: Arc<dyn SecretStore> = match std::env::var("MAIL_PASSWORD") {
        Ok(pw) if places.separate => {
            let m = MemorySecrets::default();
            for a in &settings.get().accounts {
                m.set(&account_key(&a.email), &pw)?;
            }
            Arc::new(m)
        }
        _ => Arc::new(CredentialManager::new("Mail for Windows")),
    };
    let sink = event_sink(app.clone());
    let engine = Engine::new(store, secrets.clone(), sink, tauri::async_runtime::handle().inner().clone())?;
    app.manage(App::new(engine, settings, secrets, places.data.clone(), problem.map(|e| e.to_string())));

    let icon = places.data.join("icon.png");
    let _ = std::fs::write(&icon, include_bytes!("../icons/128x128@2x.png"));
    notify::register(&icon);

    windows::open_main(app)?;
    let state = app.state::<App>();
    let accounts = state.apply_settings(app)?;
    state.engine.rescue_drafts(&accounts)?;
    state.engine.store.clean_files()?;
    open_mailto(app, &std::env::args().collect::<Vec<_>>());
    watch_settings(app.clone());
    Ok(())
}

fn open_mailto(app: &AppHandle, args: &[String]) {
    if let Some(url) = args.iter().find(|a| a.to_ascii_lowercase().starts_with("mailto:")).cloned() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = commands::compose_mailto(app, url).await {
                log::warn!(target: "Mail", "mailto: {e}");
            }
        });
    }
}

/// Settings are meant to be edited by hand, so look for changes while running.
fn watch_settings(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(1500));
        let state = app.state::<App>();
        match state.settings.reload_if_changed() {
            Ok(None) => {}
            Ok(Some(_)) => {
                state.set_problem(None);
                if let Err(e) = state.apply_settings(&app) {
                    log::error!(target: "Mail", "settings: {e}");
                }
            }
            Err(e) => {
                state.set_problem(Some(e.to_string()));
                let _ = app.emit("mail", Event::Settings);
            }
        }
    });
}

/// Forwards engine events to the windows. "Changed" can fire hundreds of times per second during
/// a first download, so it is limited to what the eye can follow.
fn event_sink(app: AppHandle) -> mail_core::engine::Sink {
    let pending = Arc::new(AtomicBool::new(false));
    Arc::new(move |e| match e {
        Event::Changed => {
            if pending.swap(true, SeqCst) {
                return;
            }
            let (app, pending) = (app.clone(), pending.clone());
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                pending.store(false, SeqCst);
                let _ = app.emit("mail", Event::Changed);
                windows::update_title(&app);
            });
        }
        Event::NewMail { account_id, ids } => {
            commands::announce(&app, &ids);
            let _ = app.emit("mail", Event::NewMail { account_id, ids });
        }
        e => {
            let _ = app.emit("mail", e);
        }
    })
}
