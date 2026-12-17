//! Native Windows notifications. Clicking one opens the message.

use std::path::Path;
use tauri_winrt_notification::{Duration, Toast};

const APP_ID: &str = "MailForWindows";

/// Windows shows the name and icon registered here at the top of each notification.
pub fn register(icon: &Path) {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    if let Ok((k, _)) = hkcu.create_subkey(format!("Software\\Classes\\AppUserModelId\\{APP_ID}")) {
        let _ = k.set_value("DisplayName", &"Mail");
        let _ = k.set_value("IconUri", &icon.to_string_lossy().to_string());
    }
}

pub fn show(title: &str, line1: &str, line2: &str, clicked: impl Fn() + Send + 'static) {
    let r = Toast::new(APP_ID)
        .title(title)
        .text1(line1)
        .text2(line2)
        .duration(Duration::Short)
        .on_activated(move |_| {
            clicked();
            Ok(())
        })
        .show();
    if let Err(e) = r {
        log::warn!(target: "Mail", "notification: {e}");
    }
}
