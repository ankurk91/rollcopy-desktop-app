//! ☰ app menu actions, About dialog (PLAN §8b) and Check for updates (§8c).

use gpui_kit::assets::IconName;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::prefs::Prefs;
use crate::update::{self, UpdateCheck};
use crate::view::{
    CheckForUpdates, MainView, OpenLogsFolder, OpenPreferences, Quit, ReportIssue, ShowAbout,
    ShowShortcuts, ShowWelcome, ViewOnGitHub, btn, muted,
};
use crate::widgets::{Tone, tone_icon};

/// Path the app icon is served under (see `main.rs` asset source).
pub const APP_ICON: &str = "rollcopy/app-icon.svg";
pub(crate) const GIT_HASH: &str = env!("ROLLCOPY_GIT_HASH");
/// Once-a-day limit for the automatic startup check.
const DAY_SECS: i64 = 24 * 60 * 60;

/// What this build contains; the tray crate differs by platform.
const CREDITS: &[(&str, &str)] = &[
    ("gpui, gpui-kit, gpui-component", "Apache-2.0"),
    ("idevice", "MIT"),
    ("heifer", "MIT/Apache-2.0"),
    #[cfg(unix)]
    ("ksni", "Unlicense"),
    #[cfg(windows)]
    ("tray-icon", "MIT/Apache-2.0"),
    ("FFmpeg (run as a separate program)", "LGPL/GPL"),
    ("Lucide icons", "ISC/MIT"),
];

/// Keyboard shortcuts (shown with F1 or ☰ → Keyboard Shortcuts). The
/// README names only a few and points here.
pub(crate) const SHORTCUTS: &[(&str, &str)] = &[
    ("← → ↑ ↓", "Move between items"),
    ("Shift + arrows", "Extend the selection"),
    (
        "Click / Ctrl+click / Shift+click",
        "Select / add to / extend the selection",
    ),
    ("Ctrl+A", "Select all items shown"),
    (
        "Esc",
        "Close a dialog or the viewer, or clear the selection",
    ),
    (
        "Space / Enter / double-click",
        "View the item full-window (videos: open the player)",
    ),
    (
        "Ctrl+F",
        "Search by name, caption, keyword, place, album, app, camera or what's in the photo",
    ),
    (
        "Ctrl+= / Ctrl+− / Ctrl+0",
        "Bigger / smaller / default thumbnails (or Ctrl+scroll)",
    ),
    (
        "Viewer: scroll / double-click / drag",
        "Zoom / 100% / move the photo",
    ),
    ("I", "Show or hide info (details in the viewer)"),
    ("F5 / Ctrl+R", "Reload the library from the iPhone"),
    ("Ctrl+,", "Preferences"),
    ("F1", "This list"),
    ("Ctrl+Q", "Quit"),
];

/// State of the update dialog.
pub(crate) enum UpdateUi {
    Checking,
    Done(UpdateCheck),
}

pub(crate) fn version_line() -> String {
    format!("Version {} ({GIT_HASH})", update::current_version())
}

impl MainView {
    /// The ☰ button and its menu (PLAN §6 toolbar).
    pub(crate) fn render_app_menu(&self) -> impl IntoElement {
        btn("app-menu")
            .xsmall()
            .ghost()
            .icon(IconName::Menu)
            .tooltip("Menu")
            .dropdown_menu(|menu, _, _| {
                let menu = menu.menu("Preferences…", Box::new(OpenPreferences));
                // Flathub updates the Flatpak itself.
                let menu = if crate::flatpak::active() {
                    menu
                } else {
                    menu.menu("Check for Updates…", Box::new(CheckForUpdates))
                };
                menu.separator()
                    .menu("View on GitHub", Box::new(ViewOnGitHub))
                    .menu("Report an Issue", Box::new(ReportIssue))
                    .menu("Open Logs Folder", Box::new(OpenLogsFolder))
                    .separator()
                    .menu("Getting Started", Box::new(ShowWelcome))
                    .menu("Keyboard Shortcuts", Box::new(ShowShortcuts))
                    .menu("About Rollcopy", Box::new(ShowAbout))
                    .menu("Quit", Box::new(Quit))
            })
    }

    /// Starts an update check. `manual` shows the dialog with every outcome;
    /// the automatic startup check stays silent unless there's an update.
    pub(crate) fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        // Flathub updates the Flatpak, and the sandbox has no network.
        if crate::flatpak::active() {
            return;
        }
        if manual {
            self.update_ui = Some(UpdateUi::Checking);
            self.about_open = false;
        }
        let task = cx.background_executor().spawn(async { update::check() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                let now = chrono::Utc::now().timestamp();
                Prefs::update_ui(cx, |ui| ui.last_update_check = Some(now));
                if manual {
                    view.update_ui = Some(UpdateUi::Done(result));
                } else if let UpdateCheck::Newer { version, url, .. } = result {
                    view.update_banner = Some((version, url));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Automatic check on startup: only if enabled and not done in a day.
    pub(crate) fn maybe_check_on_startup(&mut self, cx: &mut Context<Self>) {
        let prefs = Prefs::get(cx);
        if !prefs.config.app.check_updates_on_startup {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        if prefs
            .ui
            .last_update_check
            .is_some_and(|t| now - t < DAY_SECS)
        {
            return;
        }
        self.check_for_updates(false, cx);
    }

    /// Phone model and iOS version for bug reports (never its name or serial).
    pub(crate) fn phone_summary(&self) -> Option<String> {
        match &self.phase {
            rollcopy_device::Phase::Ready { info } => Some(format!(
                "{} on iOS {} ({})",
                info.model, info.ios_version, info.build_version
            )),
            _ => None,
        }
    }

    /// Puts the debug info on the clipboard. Collected in the background:
    /// it runs `usbmuxd --version` and `ffmpeg -version` (review P8).
    fn copy_debug_info(&mut self, cx: &mut Context<Self>) {
        let phone = self.phone_summary();
        let task = cx
            .background_executor()
            .spawn(async move { crate::report::DebugInfo::collect(phone).text() });
        cx.spawn(async move |this, cx| {
            let text = task.await;
            let _ = this.update(cx, |this, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.about_note = Some("Debug info copied".into());
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the bug-report form with version, OS and phone model filled in.
    pub(crate) fn report_issue(&self, cx: &mut Context<Self>) {
        self.report_issue_with(None, cx);
    }

    /// Opens the issue form, with `what` in "What happened?".
    pub(crate) fn report_issue_with(&self, what: Option<String>, cx: &mut Context<Self>) {
        let phone = self.phone_summary();
        let task = cx.background_executor().spawn(async move {
            crate::report::DebugInfo::collect(phone).issue_url(what.as_deref())
        });
        cx.spawn(async move |_, cx| {
            let url = task.await;
            cx.update(|cx| cx.open_url(&url));
        })
        .detach();
    }

    pub(crate) fn render_about(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.about_open {
            return None;
        }
        let theme = cx.theme().clone();
        let credits_open = self.credits_open;
        let card = v_flex()
            .w(px(440.))
            .p_6()
            .gap_2()
            .items_center()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(img(APP_ICON).size(px(96.)))
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Rollcopy"),
            )
            .child(muted(version_line(), &theme))
            .child(div().text_center().child(
                "Copy photos and videos from your iPhone to your computer over a USB cable.",
            ))
            .child(
                h_flex()
                    .mt_2()
                    .gap_2()
                    .child(
                        btn("about-github")
                            .small()
                            .outline()
                            .label("GitHub")
                            .on_click(|_, _, cx| cx.open_url(update::REPO_URL)),
                    )
                    .child(
                        btn("about-issue")
                            .small()
                            .outline()
                            .label("Report an issue")
                            .on_click(|_, _, cx| cx.open_url(update::ISSUES_URL)),
                    )
                    .when(!crate::flatpak::active(), |d| {
                        d.child(
                            btn("about-updates")
                                .small()
                                .outline()
                                .label("Check for updates")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.check_for_updates(true, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .mt_2()
                    .gap_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Licence: MIT ·")
                    .child(
                        div()
                            .id("credits-toggle")
                            .cursor_pointer()
                            .text_color(theme.link)
                            .child(if credits_open {
                                "Credits ▾"
                            } else {
                                "Credits ▸"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.credits_open = !this.credits_open;
                                cx.notify();
                            })),
                    ),
            )
            .when(credits_open, |d| {
                d.child(
                    v_flex()
                        .w_full()
                        .mt_1()
                        .gap_0p5()
                        .text_xs()
                        .children(CREDITS.iter().map(|(name, lic)| {
                            h_flex()
                                .justify_between()
                                .child(*name)
                                .child(div().text_color(theme.muted_foreground).child(*lic))
                        }))
                        .child(
                            h_flex().mt_2().justify_center().child(
                                btn("copy-debug")
                                    .xsmall()
                                    .outline()
                                    .icon(IconName::Copy)
                                    .label("Copy debug info")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.copy_debug_info(cx)),
                                    ),
                            ),
                        ),
                )
            })
            .when_some(self.about_note.clone(), |d, n| d.child(muted(n, &theme)))
            .child(
                h_flex().mt_3().child(
                    btn("about-close")
                        .small()
                        .primary()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.about_open = false;
                            cx.notify();
                        })),
                ),
            );
        Some(crate::widgets::overlay(
            "about-backdrop",
            card.into_any_element(),
        ))
    }

    pub(crate) fn render_shortcuts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.shortcuts_open {
            return None;
        }
        let theme = cx.theme().clone();
        // At most 90% of the window either way; long descriptions wrap and
        // the list scrolls in a small window.
        let card = v_flex()
            .w(px(560.))
            .max_w(relative(0.9))
            .max_h(relative(0.9))
            .p_5()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(
                div()
                    .flex_shrink_0()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Keyboard shortcuts"),
            )
            .child(
                v_flex()
                    .id("shortcuts-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .gap_1p5()
                    .text_sm()
                    .children(SHORTCUTS.iter().map(|(keys, what)| {
                        h_flex()
                            .gap_3()
                            .items_start()
                            .child(
                                div()
                                    .w(px(190.))
                                    .flex_shrink_0()
                                    .font_family(crate::theme::MONO_FONT)
                                    .child(*keys),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(theme.muted_foreground)
                                    .child(*what),
                            )
                    })),
            )
            .child(
                h_flex().justify_end().child(
                    btn("shortcuts-close")
                        .small()
                        .primary()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.shortcuts_open = false;
                            cx.notify();
                        })),
                ),
            );
        Some(crate::widgets::overlay(
            "shortcuts-backdrop",
            card.into_any_element(),
        ))
    }

    pub(crate) fn render_update_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.update_ui.as_ref()?;
        let theme = cx.theme().clone();
        let current = update::current_version();
        let mut card = v_flex()
            .w(px(480.))
            .p_5()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg();
        let mut download: Option<String> = None;
        match state {
            UpdateUi::Checking => {
                card = card.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Checking for updates…"),
                );
            }
            UpdateUi::Done(UpdateCheck::Newer {
                version,
                notes,
                url,
            }) => {
                download = Some(url.clone());
                card = card
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "Rollcopy {version} is available (you have {current})"
                    )))
                    .when(!notes.trim().is_empty(), |d| {
                        d.child(
                            div()
                                .id("release-notes")
                                .max_h(px(240.))
                                .overflow_y_scroll()
                                .p_2()
                                .rounded_md()
                                .bg(theme.muted)
                                .text_sm()
                                .child(notes.clone()),
                        )
                    });
            }
            UpdateUi::Done(UpdateCheck::UpToDate { current }) => {
                card = card.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("You're on the latest version ({current})")),
                );
            }
            UpdateUi::Done(UpdateCheck::NoReleases) => {
                card = card
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("No releases published yet"),
                    )
                    .child(muted(
                        format!("You're running {current}. Releases will appear on GitHub."),
                        &theme,
                    ));
            }
            UpdateUi::Done(UpdateCheck::Failed { reason }) => {
                card = card
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tone_icon(Tone::Error, &theme))
                            .child("Couldn't check for updates — try again later"),
                    )
                    .child(muted(format!("Details: {reason}"), &theme));
            }
        }
        card = card.child(
            h_flex()
                .gap_2()
                .justify_end()
                .when_some(download, |d, url| {
                    d.child(
                        btn("update-download")
                            .primary()
                            .label("Download")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                })
                .child(
                    btn("update-close")
                        .outline()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_ui = None;
                            cx.notify();
                        })),
                ),
        );
        Some(crate::widgets::overlay(
            "update-backdrop",
            card.into_any_element(),
        ))
    }

    /// Small banner after a startup check found an update.
    pub(crate) fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (version, url) = self.update_banner.clone()?;
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .w_full()
                .px_4()
                .py_1()
                .gap_2()
                .items_center()
                .text_sm()
                .bg(theme.primary.opacity(0.15))
                .child(format!("Rollcopy {version} is available."))
                .child(
                    btn("banner-download")
                        .xsmall()
                        .outline()
                        .label("Download")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .child(div().flex_1())
                .child(
                    btn("banner-close")
                        .xsmall()
                        .ghost()
                        .icon(IconName::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_banner = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

impl MainView {
    /// After a crash: the previous run's, or the phone thread's in this run.
    pub(crate) fn render_crash_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let note = self.crash_note.clone()?;
        let theme = cx.theme().clone();
        let (text, restart) = match note {
            crate::crash::Note::PreviousRun(_) => (
                "Rollcopy closed unexpectedly last time. Reporting it helps get it fixed.",
                false,
            ),
            crate::crash::Note::WorkerStopped => (
                "Something went wrong inside Rollcopy, and it stopped talking to the phone. \
                 Restart Rollcopy to carry on.",
                true,
            ),
        };
        Some(
            h_flex()
                .w_full()
                .px_4()
                .py_1()
                .gap_2()
                .items_center()
                .text_sm()
                .bg(theme.danger.opacity(0.15))
                .child(tone_icon(Tone::Error, &theme))
                .child(div().flex_1().min_w_0().child(text))
                .when(restart, |row| {
                    row.child(
                        btn("crash-restart")
                            .xsmall()
                            .outline()
                            .label("Restart")
                            .on_click(|_, _, cx| cx.restart()),
                    )
                })
                .child(
                    btn("crash-report")
                        .xsmall()
                        .outline()
                        .label("Report an Issue")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.report_issue_with(Some(note.what_happened()), cx);
                        })),
                )
                .child(
                    btn("crash-close")
                        .xsmall()
                        .ghost()
                        .icon(IconName::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.crash_note = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

/// The command that installs ffmpeg, shown where MOV → MP4 is off.
pub(crate) const INSTALL_FFMPEG: &str = if cfg!(windows) {
    "winget install -e --id Gyan.FFmpeg"
} else {
    "sudo apt install ffmpeg"
};

/// Why videos come out as MOV (ffmpeg missing), until closed for good.
pub(crate) fn render_ffmpeg_banner(cx: &App) -> Option<AnyElement> {
    if rollcopy_library::mov_to_mp4() || Prefs::get(cx).ui.ffmpeg_notice_closed {
        return None;
    }
    let theme = cx.theme().clone();
    Some(
        h_flex()
            .w_full()
            .px_4()
            .py_1()
            .gap_2()
            .items_center()
            .text_sm()
            .bg(theme.warning.opacity(0.15))
            .child(tone_icon(Tone::Warning, &theme))
            .child(div().flex_1().min_w_0().child(
                "ffmpeg isn't installed, so videos are copied as MOV, not MP4. To get MP4, run \
                 this in Terminal and restart Rollcopy:",
            ))
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .rounded_md()
                    .bg(theme.muted)
                    .font_family(crate::theme::MONO_FONT)
                    .child(INSTALL_FFMPEG),
            )
            .child(
                btn("ffmpeg-copy")
                    .xsmall()
                    .outline()
                    .icon(IconName::Copy)
                    .label("Copy")
                    .on_click(|_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(INSTALL_FFMPEG.to_owned()))
                    }),
            )
            .child(
                btn("ffmpeg-close")
                    .xsmall()
                    .ghost()
                    .icon(IconName::X)
                    .on_click(|_, _, cx| {
                        Prefs::update_ui(cx, |ui| ui.ffmpeg_notice_closed = true);
                    }),
            )
            .into_any_element(),
    )
}

/// Banner when the base folder is in OneDrive: everything copied there is
/// uploaded too (audit #9). Never moves the folder by itself.
pub(crate) fn render_onedrive_banner(cx: &App) -> Option<AnyElement> {
    let prefs = Prefs::get(cx);
    if prefs.ui.onedrive_notice_closed
        || !crate::config::in_onedrive(&prefs.config.destination.base_folder)
    {
        return None;
    }
    let theme = cx.theme().clone();
    Some(
        h_flex()
            .w_full()
            .px_4()
            .py_1()
            .gap_2()
            .items_center()
            .text_sm()
            .bg(theme.warning.opacity(0.15))
            .child(tone_icon(Tone::Warning, &theme))
            .child(div().flex_1().min_w_0().child(
                "Copies go to a folder in OneDrive, so they're uploaded too and use your \
                 OneDrive storage.",
            ))
            .child(
                btn("onedrive-choose")
                    .xsmall()
                    .outline()
                    .label("Choose another folder")
                    .on_click(|_, _, cx| crate::prefs_window::choose_base_folder(cx)),
            )
            .child(
                btn("onedrive-close")
                    .xsmall()
                    .ghost()
                    .icon(IconName::X)
                    .on_click(|_, _, cx| {
                        Prefs::update_ui(cx, |ui| ui.onedrive_notice_closed = true);
                    }),
            )
            .into_any_element(),
    )
}
