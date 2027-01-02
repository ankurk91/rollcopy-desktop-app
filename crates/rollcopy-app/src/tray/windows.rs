//! Windows tray (notification area), with `tray-icon`. It has to live on the
//! thread that runs the window message loop, which is gpui's main thread, so
//! the UI creates it ([`start`]) and updates it directly ([`update`]); clicks
//! and menu choices reach the UI through the worker's event channel, the
//! same way the Linux tray's do.

use std::cell::RefCell;
use std::sync::Arc;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{NO_PHONE, TrayAction, TrayState, TrayStatus};
use crate::icons;
use crate::worker::Event;

const SHOW: &str = "show";
const PAUSE: &str = "pause";
const QUIT: &str = "quit";
/// The rendered size handed to Windows, which scales it for the taskbar.
const ICON_SIZE: u32 = 32;
/// Windows cuts tray tooltips at 127 characters.
const TOOLTIP_MAX: usize = 120;

struct WinTray {
    icon: TrayIcon,
    device: MenuItem,
    pause: MenuItem,
    /// Per status (idle, connected, copying, error, warning): for a dark taskbar,
    /// then for a light one.
    icons: [[Option<Icon>; TrayStatus::ALL.len()]; 2],
    shown: Option<TrayState>,
    /// Whether the icon shown is the one for a light taskbar.
    light: bool,
}

/// How often the taskbar's light or dark setting is read again: Windows
/// changes it without telling the app (audit #21).
const THEME_POLL: std::time::Duration = std::time::Duration::from_secs(3);

impl WinTray {
    /// Shows the icon for `status` on a light or dark taskbar.
    fn show_icon(&mut self, light: bool, status: usize) {
        let icon = self.icons[usize::from(light)][status].clone();
        if icon.is_some() {
            let _ = self.icon.set_icon(icon);
            self.light = light;
        }
    }
}

thread_local! {
    static TRAY: RefCell<Option<WinTray>> = const { RefCell::new(None) };
}

/// The glyph in `fg` with the status dot, as a Windows icon.
fn icon(fg: [u8; 3], status: TrayStatus) -> Option<Icon> {
    let argb = icons::tray_icons(fg, status.dot())
        .into_iter()
        .find(|i| i.width == ICON_SIZE)?;
    let rgba = argb
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[a, r, g, b]| [r, g, b, a])
        .collect();
    Icon::from_rgba(rgba, argb.width, argb.height).ok()
}

/// Creates the tray icon and keeps it in step with the taskbar's light or
/// dark setting. Call on the main thread once the window is open. Tells the
/// UI through `events` that a tray is there.
pub fn start(events: async_channel::Sender<Event>, cx: &mut gpui_kit::App) {
    create(events);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(THEME_POLL).await;
            follow_taskbar_theme();
        }
    })
    .detach();
}

fn create(events: async_channel::Sender<Event>) {
    let show = MenuItem::with_id(SHOW, "Show Rollcopy", true, None);
    let device = MenuItem::new(NO_PHONE, false, None);
    let pause = MenuItem::with_id(PAUSE, "Pause copying", false, None);
    let quit = MenuItem::with_id(QUIT, "Quit", true, None);
    let menu = Menu::new();
    let appended = menu.append_items(&[
        &show,
        &device,
        &PredefinedMenuItem::separator(),
        &pause,
        &PredefinedMenuItem::separator(),
        &quit,
    ]);
    if let Err(e) = appended {
        crate::applog!("tray unavailable: {e}");
        return;
    }

    let tx = events.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let action = match e.id.0.as_str() {
            SHOW => TrayAction::Show,
            PAUSE => TrayAction::TogglePause,
            QUIT => TrayAction::Quit,
            _ => return,
        };
        let _ = tx.try_send(Event::Tray(action));
    })));
    let tx = events.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            let _ = tx.try_send(Event::Tray(TrayAction::Show));
        }
    }));

    let icons = [icons::ON_DARK, icons::ON_LIGHT].map(|fg| TrayStatus::ALL.map(|s| icon(fg, s)));
    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("Rollcopy");
    let light = taskbar_is_light().unwrap_or(false);
    if let Some(first) = icons[usize::from(light)][0].clone() {
        builder = builder.with_icon(first);
    }
    match builder.build() {
        Ok(icon) => {
            TRAY.with(|t| {
                *t.borrow_mut() = Some(WinTray {
                    icon,
                    device,
                    pause,
                    icons,
                    shown: None,
                    light,
                });
            });
            let _ = events.try_send(Event::TrayAvailable(true));
        }
        Err(e) => crate::applog!("tray unavailable: {e}"),
    }
}

/// Whether the taskbar is light. Windows sets it apart from apps' light or
/// dark mode (Personalisation → Colours), so Rollcopy's theme says nothing
/// about it.
fn taskbar_is_light() -> Option<bool> {
    let key = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .ok()?;
    key.get_u32("SystemUsesLightTheme").ok().map(|v| v != 0)
}

/// Shows `state` in the tray, if there is one. Main thread only.
pub fn update(state: &TrayState) {
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(tray) = t.as_mut() else {
            return;
        };
        let light = taskbar_is_light().unwrap_or(state.light_panel);
        if tray.shown.as_ref() == Some(state) && tray.light == light {
            return;
        }
        tray.show_icon(light, state.status.index());
        let mut tip = format!("Rollcopy\n{}", state.detail);
        if tip.chars().count() > TOOLTIP_MAX {
            tip = tip.chars().take(TOOLTIP_MAX - 1).collect::<String>() + "…";
        }
        let _ = tray.icon.set_tooltip(Some(tip));
        tray.device.set_text(state.device_label());
        tray.pause.set_text(state.pause_label());
        tray.pause.set_enabled(state.pause_enabled());
        tray.shown = Some(state.clone());
    });
}

/// Swaps the icon if the taskbar turned light or dark since it was drawn.
/// Main thread only; runs every [`THEME_POLL`].
fn follow_taskbar_theme() {
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(tray) = t.as_mut() else {
            return;
        };
        let Some(light) = taskbar_is_light() else {
            return;
        };
        if light == tray.light {
            return;
        }
        let status = tray.shown.as_ref().map_or(0, |s| s.status.index());
        tray.show_icon(light, status);
    });
}
