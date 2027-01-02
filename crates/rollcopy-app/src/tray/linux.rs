//! Linux tray over StatusNotifierItem with `ksni`. It runs on the worker's
//! tokio runtime: state comes in through a channel, clicks go out as
//! [`Event::Tray`].

use ksni::menu::{MenuItem, StandardItem};
use ksni::{Icon, ToolTip, TrayMethods as _};

use super::{TrayAction, TrayState, TrayStatus};
use crate::icons;
use crate::worker::Event;

struct RollcopyTray {
    state: TrayState,
    /// Per status (idle, connected, copying, error, warning): for a dark panel, then
    /// for a light one.
    icons: [[Vec<Icon>; TrayStatus::ALL.len()]; 2],
    events: async_channel::Sender<Event>,
}

fn to_ksni(icons: Vec<icons::Argb>) -> Vec<Icon> {
    icons
        .into_iter()
        .map(|i| Icon {
            width: i.width as i32,
            height: i.height as i32,
            data: i.data,
        })
        .collect()
}

impl RollcopyTray {
    fn send(&self, a: TrayAction) {
        let _ = self.events.try_send(Event::Tray(a));
    }

    fn icon_set(&self) -> &[Vec<Icon>; TrayStatus::ALL.len()] {
        &self.icons[usize::from(self.state.light_panel)]
    }
}

impl ksni::Tray for RollcopyTray {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn title(&self) -> String {
        "Rollcopy".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon_set()[self.state.status.index()].clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Rollcopy".into(),
            description: self.state.detail.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayAction::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Show Rollcopy".into(),
                activate: Box::new(|t: &mut Self| t.send(TrayAction::Show)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.state.device_label().into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.state.pause_label().into(),
                enabled: self.state.pause_enabled(),
                activate: Box::new(|t: &mut Self| t.send(TrayAction::TogglePause)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| t.send(TrayAction::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Starts the tray on the current tokio runtime and applies state updates
/// until the UI goes away. Returns `false` (and does nothing) when no tray
/// host is available; the UI then keeps the "still copying" prompt.
pub async fn run(
    updates: async_channel::Receiver<TrayState>,
    events: async_channel::Sender<Event>,
) -> bool {
    let set = |fg| TrayStatus::ALL.map(|s| to_ksni(icons::tray_icons(fg, s.dot())));
    let icons = [set(icons::ON_DARK), set(icons::ON_LIGHT)];
    let tray = RollcopyTray {
        state: TrayState::default(),
        icons,
        events,
    };
    // A Flatpak may not own the `StatusNotifierItem-<pid>-<n>` name the
    // spec asks for (the watcher then answers "ServiceUnknown"); ksni can
    // register without it, as Chromium does in sandboxes.
    let handle = match tray
        .disable_dbus_name(crate::flatpak::active())
        .spawn()
        .await
    {
        Ok(h) => h,
        Err(e) => {
            crate::applog!("tray unavailable: {e}");
            return false;
        }
    };
    tokio::spawn(async move {
        while let Ok(state) = updates.recv().await {
            if handle.update(|t| t.state = state).await.is_none() {
                break;
            }
        }
    });
    true
}
