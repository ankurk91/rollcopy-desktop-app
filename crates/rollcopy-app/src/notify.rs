//! Desktop notifications (PLAN §6): D-Bus on Linux (`linux`), toasts on
//! Windows (`windows`). Clicking one shows the window or opens a folder.

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::tray::TrayAction;
use crate::worker::Event;

#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod windows;

/// What clicking a notification does.
#[derive(Debug, Clone)]
pub enum OnClick {
    /// Bring the Rollcopy window back.
    ShowWindow,
    /// Open this folder in the file manager.
    OpenFolder(PathBuf),
}

impl OnClick {
    /// Does what a click asks: opens the folder here, or returns the event
    /// that shows the window, for the caller to send to the UI.
    fn perform(&self) -> Option<Event> {
        match self {
            Self::ShowWindow => Some(Event::Tray(TrayAction::Show)),
            Self::OpenFolder(dir) => {
                crate::desktop::open(dir);
                None
            }
        }
    }
}

struct Note {
    summary: String,
    body: String,
    click: OnClick,
}

static SENDER: OnceLock<async_channel::Sender<Note>> = OnceLock::new();

/// Queues a notification; clicking it shows the window. Does nothing until
/// [`start`] has run.
pub fn send(summary: impl Into<String>, body: impl Into<String>) {
    send_with(summary, body, OnClick::ShowWindow);
}

/// Queues a notification with a click action.
pub fn send_with(summary: impl Into<String>, body: impl Into<String>, click: OnClick) {
    if let Some(tx) = SENDER.get() {
        let _ = tx.try_send(Note {
            summary: summary.into(),
            body: body.into(),
            click,
        });
    }
}

/// Starts the notifier on the current tokio runtime. Clicks that should
/// show the window are sent to the UI on `events`.
pub fn start(events: async_channel::Sender<Event>) {
    let (tx, rx) = async_channel::unbounded::<Note>();
    if SENDER.set(tx).is_err() {
        return;
    }
    #[cfg(unix)]
    linux::start(rx, events);
    #[cfg(windows)]
    windows::start(rx, events);
}
