//! A plain log file next to the database. Contains no message contents and no addresses.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

struct FileLog(Mutex<File>);

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info && m.target().starts_with("mail_core") || m.target().starts_with("Mail") || m.level() <= log::Level::Error
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let t = mail_core::engine::now();
            let _ = writeln!(self.0.lock().unwrap_or_else(|e| e.into_inner()), "{t} {:5} {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

pub fn init(path: &Path) {
    let fresh = std::fs::metadata(path).map_or(true, |m| m.len() > 1 << 20);
    let file = OpenOptions::new().create(true).write(true).append(!fresh).truncate(fresh).open(path);
    if let Ok(f) = file {
        if log::set_boxed_logger(Box::new(FileLog(Mutex::new(f)))).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
    }
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        log::error!(target: "Mail", "panic: {p}");
        old(p);
    }));
}
