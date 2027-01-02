//! Preferences window (PLAN §8a): a separate window with sections. Every
//! change is saved and applied at once (no OK/Apply button).

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::setting::{
    SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::{ConflictPref, LayoutPref, ThemePref, VideoPref, default_base_folder};
use crate::prefs::Prefs;
use crate::view::btn;

use crate::APP_ID;

/// The Preferences window, so a second request focuses it instead. Opening
/// is asynchronous (gpui-kit 0.13), so a request while it opens is ignored.
#[derive(Default)]
struct PrefsWindow {
    handle: Option<WindowHandle<gpui_kit::base::Root>>,
    opening: bool,
}

impl Global for PrefsWindow {}

/// Opens the Preferences window, or brings the open one to the front.
pub fn open(cx: &mut App) {
    let (opening, handle) = {
        let state = cx.default_global::<PrefsWindow>();
        (state.opening, state.handle)
    };
    if opening {
        return;
    }
    if let Some(handle) = handle
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(760.), px(580.)), cx)),
        app_id: Some(APP_ID.into()),
        window_decorations: crate::widgets::requested_decorations(),
        window_background: crate::widgets::window_background(),
        window_min_size: Some(size(px(560.), px(400.))),
        titlebar: Some(crate::widgets::titlebar("Rollcopy Preferences")),
        ..Default::default()
    };
    cx.default_global::<PrefsWindow>().opening = true;
    let window = gpui_kit::open_window(options, cx, |_, cx| cx.new(PrefsView::new));
    cx.spawn(async move |cx| {
        let opened = window.await;
        cx.update(|cx| {
            let state = cx.default_global::<PrefsWindow>();
            state.opening = false;
            match opened {
                Ok((handle, _)) => state.handle = handle.downcast::<gpui_kit::base::Root>(),
                Err(e) => crate::applog!("couldn't open Preferences: {e}"),
            }
        });
    })
    .detach();
}

pub struct PrefsView {
    _prefs: Subscription,
}

impl PrefsView {
    fn new(cx: &mut Context<Self>) -> Self {
        // Re-render when a value changes (here or from the main window).
        Self {
            _prefs: cx.observe_global::<Prefs>(|_, cx| cx.notify()),
        }
    }
}

/// (value, label) pairs for a dropdown.
fn options(items: &[(&'static str, &'static str)]) -> Vec<(SharedString, SharedString)> {
    items
        .iter()
        .map(|(v, l)| (SharedString::from(*v), SharedString::from(*l)))
        .collect()
}

fn pages() -> Vec<SettingPage> {
    vec![
        SettingPage::new("Destination")
            .description("Where copies go and how they're arranged.")
            .default_open(true)
            .group(
                SettingGroup::new()
                    .item(
                        SettingItem::render(|_, _, cx| base_folder_row(cx))
                            .description("Each phone gets its own folder inside this one."),
                    )
                    .item(SettingItem::new(
                        "Subfolder per device",
                        SettingField::switch(
                            |cx| Prefs::get(cx).config.destination.subfolder_per_device,
                            |v, cx| {
                                Prefs::update_config(cx, |c| c.destination.subfolder_per_device = v)
                            },
                        ),
                    ))
                    .item(
                        SettingItem::new(
                            "Folder layout",
                            SettingField::dropdown(
                                options(&[
                                    ("by-date", "By date"),
                                    ("flat", "One folder"),
                                ]),
                                |cx| match Prefs::get(cx).config.destination.layout {
                                    LayoutPref::ByDate => "by-date".into(),
                                    LayoutPref::Flat => "flat".into(),
                                },
                                |v, cx| {
                                    let layout = if v == "flat" {
                                        LayoutPref::Flat
                                    } else {
                                        LayoutPref::ByDate
                                    };
                                    Prefs::update_config(cx, |c| c.destination.layout = layout)
                                },
                            ),
                        )
                        .description(
                            "By date: 2026/11/images/IMG_0001.JPG, using the date each item was \
                             taken in its own time zone. One folder: everything side by side.",
                        ),
                    )
                    .item(SettingItem::new(
                        "When a file already exists",
                        SettingField::dropdown(
                            options(&[
                                ("ask", "Ask"),
                                ("skip", "Always skip"),
                                ("overwrite", "Always overwrite"),
                            ]),
                            |cx| match Prefs::get(cx).config.destination.on_conflict {
                                ConflictPref::Ask => "ask".into(),
                                ConflictPref::Skip => "skip".into(),
                                ConflictPref::Overwrite => "overwrite".into(),
                            },
                            |v, cx| {
                                let p = match v.as_ref() {
                                    "skip" => ConflictPref::Skip,
                                    "overwrite" => ConflictPref::Overwrite,
                                    _ => ConflictPref::Ask,
                                };
                                Prefs::update_config(cx, |c| c.destination.on_conflict = p)
                            },
                        ),
                    ))
                    .item(SettingItem::render(|_, _, cx| per_device_row(cx))),
            ),
        SettingPage::new("Conversion")
            .description("How photos and videos are made Android/PC friendly.")
            .group(
                SettingGroup::new()
                    .item(
                        SettingItem::new(
                            "JPEG quality for HEIC",
                            // Presets in a dropdown: simpler than a number box,
                            // and avoids a focus bug in the number input.
                            SettingField::dropdown(
                                [80u8, 85, 90, 92, 95, 98, 100]
                                    .iter()
                                    .map(|q| {
                                        let label = if *q == 92 {
                                            "92 (default)".to_owned()
                                        } else {
                                            q.to_string()
                                        };
                                        (
                                            SharedString::from(q.to_string()),
                                            SharedString::from(label),
                                        )
                                    })
                                    .collect(),
                                |cx| {
                                    Prefs::get(cx)
                                        .config
                                        .conversion
                                        .jpeg_quality
                                        .to_string()
                                        .into()
                                },
                                |v, cx| {
                                    if let Ok(q) = v.parse::<u8>() {
                                        Prefs::update_config(cx, |c| c.conversion.jpeg_quality = q)
                                    }
                                },
                            ),
                        )
                        .description("92 keeps detail at about half the size of 100."),
                    )
                    .item(
                        SettingItem::new(
                            "Videos",
                            SettingField::dropdown(
                                options(&[
                                    ("lossless", "Lossless MP4"),
                                    ("h264", "H.264 (slower)"),
                                ]),
                                |cx| match Prefs::get(cx).config.conversion.video {
                                    VideoPref::Lossless => "lossless".into(),
                                    VideoPref::H264 => "h264".into(),
                                },
                                |v, cx| {
                                    let p = if v == "h264" {
                                        VideoPref::H264
                                    } else {
                                        VideoPref::Lossless
                                    };
                                    Prefs::update_config(cx, |c| c.conversion.video = p)
                                },
                            ),
                        )
                        .description(if rollcopy_library::mov_to_mp4() {
                            "Lossless keeps the iPhone's HDR video as is (plays in VLC, Android, \
                             iPhone). H.264 converts to standard colour and is much slower."
                                .to_owned()
                        } else {
                            format!(
                                "ffmpeg isn't installed, so videos are copied as MOV and this \
                                 doesn't apply. To get MP4, run {} in Terminal and restart \
                                 Rollcopy.",
                                crate::about::INSTALL_FFMPEG
                            )
                        }),
                    )
                    .item(
                        SettingItem::new(
                            "Live Photos: also copy the motion",
                            SettingField::switch(
                                |cx| Prefs::get(cx).config.conversion.live_motion,
                                |v, cx| Prefs::update_config(cx, |c| c.conversion.live_motion = v),
                            ),
                        )
                        .description(
                            "Saves the short video part next to the photo (IMG_0001.MP4 in that \
                             month's videos folder). Off: the still photo only.",
                        ),
                    )
                    .item(
                        SettingItem::new(
                            "Copy at once",
                            SettingField::dropdown(
                                options(&[
                                    ("0", "Automatic"),
                                    ("1", "1 file"),
                                    ("2", "2 files"),
                                    ("3", "3 files"),
                                    ("4", "4 files"),
                                ]),
                                |cx| {
                                    Prefs::get(cx)
                                        .config
                                        .conversion
                                        .copy_at_once
                                        .to_string()
                                        .into()
                                },
                                |v, cx| {
                                    if let Ok(n) = v.parse::<u8>() {
                                        Prefs::update_config(cx, |c| c.conversion.copy_at_once = n)
                                    }
                                },
                            ),
                        )
                        .description(
                            "Each file uses its own phone connection and conversion. More is \
                             faster on a fast computer. Automatic: 4 with 8 or more CPU \
                             threads, else 2.",
                        ),
                    ),
            ),
        SettingPage::new("Library").group(
            SettingGroup::new()
                .item(
                    SettingItem::new(
                        "Show Hidden album",
                        SettingField::switch(
                            |cx| Prefs::get(cx).config.library.show_hidden,
                            |v, cx| Prefs::update_config(cx, |c| c.library.show_hidden = v),
                        ),
                    )
                    .description(
                        "The iPhone locks this album with Face ID or the passcode. When on, \
                         hidden items are listed under Hidden, never in All media.",
                    ),
                )
                .item(
                    SettingItem::new(
                        "Show Recently Deleted",
                        SettingField::switch(
                            |cx| Prefs::get(cx).config.library.show_recently_deleted,
                            |v, cx| {
                                Prefs::update_config(cx, |c| c.library.show_recently_deleted = v)
                            },
                        ),
                    )
                    .description("Listed greyed out in the library. Never copied."),
                ),
        ),
        SettingPage::new("App").group(
            SettingGroup::new()
                .item(SettingItem::new(
                    "Theme",
                    SettingField::dropdown(
                        options(&[("system", "System"), ("light", "Light"), ("dark", "Dark")]),
                        |cx| match Prefs::get(cx).config.app.theme {
                            ThemePref::System => "system".into(),
                            ThemePref::Light => "light".into(),
                            ThemePref::Dark => "dark".into(),
                        },
                        |v, cx| {
                            let t = match v.as_ref() {
                                "light" => ThemePref::Light,
                                "dark" => ThemePref::Dark,
                                _ => ThemePref::System,
                            };
                            Prefs::update_config(cx, |c| c.app.theme = t)
                        },
                    ),
                ))
                // FlatPark updates the Flatpak; the check points at GitHub's
                // releases, so it's left out there.
                .items((!crate::flatpak::active()).then(|| {
                    SettingItem::new(
                        "Check for updates on startup",
                        SettingField::switch(
                            |cx| Prefs::get(cx).config.app.check_updates_on_startup,
                            |v, cx| {
                                Prefs::update_config(cx, |c| c.app.check_updates_on_startup = v)
                            },
                        ),
                    )
                    .description("At most once a day. Only shows something when an update exists.")
                }))
                .item(
                    SettingItem::new(
                        "Keep running in tray while copying",
                        SettingField::switch(
                            |cx| Prefs::get(cx).config.app.keep_in_tray,
                            |v, cx| Prefs::update_config(cx, |c| c.app.keep_in_tray = v),
                        ),
                    )
                    .description(
                        "Closing the window during a copy keeps Rollcopy in the tray, and it \
                         stays there after the copies finish. Quit from the tray menu.",
                    ),
                )
                .item(
                    SettingItem::new(
                        "Notify about transfers",
                        SettingField::switch(
                            |cx| Prefs::get(cx).config.app.notify_when_done,
                            |v, cx| Prefs::update_config(cx, |c| c.app.notify_when_done = v),
                        ),
                    )
                    .description(
                        "When copies finish, pause or resume, and Rollcopy isn't the active window.",
                    ),
                )
                .item(SettingItem::render(|_, _, cx| reset_row(cx)).description(
                    "Back to defaults: preferences, window layout, error history and \
                             the thumbnail cache. Your phone and copied files aren't touched.",
                )),
        ),
    ]
}

/// Base folder: current path, "Choose…" and "Reset".
fn base_folder_row(cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let base = Prefs::get(cx).config.destination.base_folder.clone();
    h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(div().font_weight(FontWeight::MEDIUM).child("Base folder"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(base.display().to_string()),
        )
        .child(
            btn("base-choose")
                .small()
                .outline()
                .label("Choose…")
                .on_click(|_, _, cx| choose_base_folder(cx)),
        )
        .child(
            btn("base-reset")
                .small()
                .ghost()
                .label("Reset")
                .on_click(|_, _, cx| {
                    Prefs::update_config(cx, |c| c.destination.base_folder = default_base_folder())
                }),
        )
        .into_any_element()
}

/// Asks for a new base folder and saves it.
pub(crate) fn choose_base_folder(cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Use this folder".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await
            && let Some(dir) = paths.into_iter().next()
        {
            cx.update(|cx| Prefs::update_config(cx, |c| c.destination.base_folder = dir));
        }
    })
    .detach();
}

/// Folders picked per phone with the toolbar's 📁, with a way to forget them.
fn per_device_row(cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let devices = Prefs::get(cx).config.destination.devices.clone();
    let mut col = v_flex().w_full().gap_1().child(
        div()
            .font_weight(FontWeight::MEDIUM)
            .child("Folders chosen per phone"),
    );
    if devices.is_empty() {
        col = col.child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("None. Use 📁 in the toolbar to pick a folder for the connected phone."),
        );
    }
    for (i, (udid, path)) in devices.into_iter().enumerate() {
        let short = udid.chars().take(8).collect::<String>();
        col = col.child(
            h_flex()
                .gap_2()
                .items_center()
                .text_sm()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("{short}…")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(path.display().to_string()),
                )
                .child(
                    btn(("forget-device", i))
                        .xsmall()
                        .ghost()
                        .label("Use default")
                        .on_click(move |_, _, cx| {
                            let u = udid.clone();
                            Prefs::update_config(cx, |c| {
                                c.destination.devices.remove(&u);
                            })
                        }),
                ),
        );
    }
    col.into_any_element()
}

/// Two-step "Reset and restart" (state kept in a global so the settings
/// item, which only sees `App`, can show the confirmation).
#[derive(Default)]
struct ResetPrompt(bool);

impl Global for ResetPrompt {}

fn reset_row(cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let asking = cx.try_global::<ResetPrompt>().is_some_and(|r| r.0);
    let row = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child("Reset Rollcopy"),
        )
        .child(div().flex_1());
    if !asking {
        return row
            .child(
                btn("reset-ask")
                    .small()
                    .outline()
                    .label("Reset and restart…")
                    .on_click(|_, _, cx| {
                        cx.set_global(ResetPrompt(true));
                        cx.refresh_windows();
                    }),
            )
            .into_any_element();
    }
    row.child(
        h_flex()
            .gap_1()
            .items_center()
            .text_sm()
            .text_color(theme.warning)
            .child(crate::widgets::tone_icon(
                crate::widgets::Tone::Warning,
                &theme,
            ))
            .child("Copies in progress will stop."),
    )
    .child(
        btn("reset-cancel")
            .small()
            .ghost()
            .label("Cancel")
            .on_click(|_, _, cx| {
                cx.set_global(ResetPrompt(false));
                cx.refresh_windows();
            }),
    )
    .child(
        btn("reset-confirm")
            .small()
            .danger()
            .label("Reset and restart")
            .on_click(|_, _, cx| Prefs::reset_all_and_restart(cx)),
    )
    .into_any_element()
}

impl Render for PrefsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let notice = Prefs::get(cx).notice.clone();
        let path = Prefs::get(cx).config_path().display().to_string();
        let settings =
            RenderOnce::render(Settings::new("rollcopy-prefs").pages(pages()), window, cx)
                .into_any_element();
        let csd = crate::widgets::draws_title_bar(window);
        crate::widgets::window_frame().child(
            v_flex()
                .size_full()
                .bg(theme.background)
                .text_color(theme.foreground)
                // Windows, and GNOME on Wayland: draw the title bar.
                .when(csd, |d| {
                    d.child(
                        gpui_kit::component::TitleBar::new()
                            .on_close_window(|_, window, _| window.remove_window())
                            .child(crate::widgets::app_title("Preferences")),
                    )
                })
                .when_some(notice, |d, n| {
                    d.child(
                        div()
                            .px_4()
                            .py_2()
                            .text_sm()
                            .bg(theme.warning.opacity(0.15))
                            .child(crate::widgets::with_tone(
                                crate::widgets::Tone::Warning,
                                n,
                                &theme,
                            )),
                    )
                })
                .child(div().flex_1().min_h_0().child(settings))
                .child(
                    div()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Saved automatically to {path}")),
                ),
        )
    }
}
