//! Windows toasts, sent under Rollcopy's AppUserModelID when the installer
//! registered it, else (the zip) under PowerShell's, so Windows names
//! PowerShell as their sender.

use super::Note;
use crate::worker::Event;

/// The app id the installer registers (packaging/windows/rollcopy.iss), so
/// toasts show "Rollcopy" and its icon.
const NOTIFY_APP_ID: &str = "ankurk91.Rollcopy";

/// Rollcopy's app id when the installer registered it; otherwise (the zip)
/// PowerShell's, as Windows drops toasts from an unknown id.
fn toast_app_id() -> &'static str {
    let registered = windows_registry::CURRENT_USER
        .open(format!(r"Software\Classes\AppUserModelId\{NOTIFY_APP_ID}"))
        .is_ok();
    if registered {
        NOTIFY_APP_ID
    } else {
        tauri_winrt_notification::Toast::POWERSHELL_APP_ID
    }
}

/// Shows each note as a Windows toast, on a thread of its own.
pub(super) fn start(rx: async_channel::Receiver<Note>, events: async_channel::Sender<Event>) {
    use tauri_winrt_notification::Toast;
    let spawned = std::thread::Builder::new()
        .name("notifications".into())
        .spawn(move || {
            let app_id = toast_app_id();
            while let Ok(note) = rx.recv_blocking() {
                let events = events.clone();
                let click = note.click;
                let shown = Toast::new(app_id)
                    .title(&note.summary)
                    .text1(&note.body)
                    .on_activated(move |_| {
                        if let Some(ev) = click.perform() {
                            let _ = events.send_blocking(ev);
                        }
                        Ok(())
                    })
                    .show();
                if let Err(e) = shown {
                    crate::applog!("notification failed: {e}");
                }
            }
        });
    if let Err(e) = spawned {
        crate::applog!("notifications unavailable: {e}");
    }
}
