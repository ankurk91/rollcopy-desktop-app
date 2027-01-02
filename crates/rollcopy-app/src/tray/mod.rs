//! Tray icon (PLAN §6). gpui has no tray support, so each platform has its
//! own: StatusNotifierItem with `ksni` on Linux ([`linux`], on the worker's
//! tokio runtime), the notification area with `tray-icon` on Windows
//! ([`windows`], on gpui's main thread). Both show a [`TrayState`] and send
//! [`TrayAction`]s to the UI as [`crate::worker::Event::Tray`].

#[cfg(unix)]
mod linux;
#[cfg(windows)]
pub(crate) mod windows;

#[cfg(unix)]
pub use linux::run;

/// The menu line when no phone is connected; also the tray's idle tooltip.
pub(crate) const NO_PHONE: &str = "No iPhone connected";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayStatus {
    #[default]
    Idle,
    Connected,
    Copying,
    Error,
    /// Nothing failed, but something needs the user (originals only in
    /// iCloud): amber, not red.
    Warning,
}

impl TrayStatus {
    /// Every status, in the order of [`TrayStatus::index`].
    pub(crate) const ALL: [TrayStatus; 5] = [
        TrayStatus::Idle,
        TrayStatus::Connected,
        TrayStatus::Copying,
        TrayStatus::Error,
        TrayStatus::Warning,
    ];

    /// Position in [`TrayStatus::ALL`], and in each platform's icon set.
    pub(crate) fn index(self) -> usize {
        match self {
            TrayStatus::Idle => 0,
            TrayStatus::Connected => 1,
            TrayStatus::Copying => 2,
            TrayStatus::Error => 3,
            TrayStatus::Warning => 4,
        }
    }

    /// The coloured dot drawn on the glyph, if any.
    pub(crate) fn dot(self) -> Option<[u8; 3]> {
        match self {
            TrayStatus::Idle => None,
            TrayStatus::Connected => Some([34, 197, 94]),
            TrayStatus::Copying => Some([59, 130, 246]),
            TrayStatus::Error => Some([239, 68, 68]),
            TrayStatus::Warning => Some([245, 158, 11]),
        }
    }
}

/// What the tray shows; sent by the UI whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayState {
    pub status: TrayStatus,
    /// Second tooltip line, e.g. "Copying 12 of 40 · IMG_0042.MP4".
    pub detail: String,
    pub device: Option<String>,
    /// Copies are queued or running (Pause/Resume makes sense).
    pub active: bool,
    pub paused: bool,
    /// Draw the glyph dark (for a light panel): the system prefers light.
    /// The panel follows the system's setting, not Rollcopy's theme (a dark
    /// system with Rollcopy set to light left a dark icon on a dark panel).
    /// Windows reads the taskbar's own setting and uses this only if that
    /// fails.
    pub light_panel: bool,
}

impl TrayState {
    /// The menu's greyed-out line naming the phone.
    pub(crate) fn device_label(&self) -> &str {
        self.device.as_deref().unwrap_or(NO_PHONE)
    }

    pub(crate) fn pause_label(&self) -> &'static str {
        if self.paused {
            "Resume copying"
        } else {
            "Pause copying"
        }
    }

    /// Resume must always work, even if the queue went idle while paused
    /// (otherwise copying stays paused for good).
    pub(crate) fn pause_enabled(&self) -> bool {
        self.active || self.paused
    }
}

/// Menu and click actions, sent to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    TogglePause,
    Quit,
}

/// Shows `state` in the tray. Linux: through `updates`, to the tray on the
/// worker's runtime. Windows: directly, as the tray lives on this (the main)
/// thread; `updates` isn't used there.
pub(crate) fn show(updates: &async_channel::Sender<TrayState>, state: &TrayState) {
    #[cfg(unix)]
    let _ = updates.try_send(state.clone());
    #[cfg(windows)]
    {
        let _ = updates;
        windows::update(state);
    }
}

#[cfg(test)]
mod tests {
    use super::TrayStatus;

    /// Icon sets are built from `ALL` and looked up by `index`.
    #[test]
    fn index_is_the_place_in_all() {
        for (i, s) in TrayStatus::ALL.iter().enumerate() {
            assert_eq!(s.index(), i, "{s:?}");
        }
    }
}
