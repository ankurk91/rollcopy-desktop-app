//! The status bar along the bottom of the window (PLAN §6): what's on
//! screen or selected, short messages ("Copied to the clipboard") and the
//! free space where copies go. Always the window's last line; the transfer
//! dock sits above it.

use std::collections::BTreeMap;
use std::hash::{Hash as _, Hasher as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::h_flex;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rollcopy_device::Phase;
use rollcopy_library::{Asset, MediaKind, Source};

use crate::format::{human_size, plural};
use crate::view::{LibState, MainView};
use crate::widgets::{Tone, tone_icon};

/// Height of the bar; the transfer dock's resize counts it.
pub(crate) const STATUS_BAR_H: f32 = 28.;

/// How long the free space reading is trusted before it's read again.
const SPACE_FRESH: Duration = Duration::from_secs(20);

/// A short message in the bar.
pub(crate) struct Status {
    pub(crate) text: String,
    /// Stays until replaced ("Opening…", errors); others fade.
    pub(crate) sticky: bool,
    /// Errors get their icon before the text.
    pub(crate) tone: Option<Tone>,
    id: u64,
}

/// Status bar state kept on [`MainView`].
#[derive(Default)]
pub(crate) struct Bar {
    pub(crate) status: Option<Status>,
    next_id: u64,
    /// The fade timer and the message it's for.
    fade: Option<(u64, Task<()>)>,
    /// Counts for the items on screen, by `visible_gen`.
    shown: Option<(u64, Tally)>,
    /// Counts for the selection, by (`visible_gen`, selection fingerprint).
    picked: Option<((u64, u64), Tally)>,
    /// Free bytes at the destination, when read and for which folder.
    space: Option<(PathBuf, Option<u64>, Instant)>,
    space_task: Option<Task<()>>,
}

/// Items, by kind, their size on the phone and what they convert to.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Tally {
    pub(crate) items: usize,
    pub(crate) photos: usize,
    pub(crate) videos: usize,
    pub(crate) bytes: u64,
    /// "HEIC → JPG" → count. A JPEG copied as .JPG isn't a conversion.
    pub(crate) conversions: BTreeMap<String, usize>,
}

impl Tally {
    pub(crate) fn of<'a>(assets: impl IntoIterator<Item = &'a Asset>) -> Self {
        let mut t = Self::default();
        for a in assets {
            t.items += 1;
            match a.kind {
                MediaKind::Photo => t.photos += 1,
                MediaKind::Video => t.videos += 1,
            }
            t.bytes += a.original_size.unwrap_or(0);
            let plan = a.save_plan();
            if plan.converts() && plan.from_ext != "JPEG" {
                *t.conversions
                    .entry(format!("{} → {}", plan.from_ext, plan.to_ext))
                    .or_default() += 1;
            }
        }
        t
    }

    /// "120 items · 100 photos · 20 videos · 1.20 GB".
    pub(crate) fn shown_text(&self) -> String {
        if self.items == 0 {
            return "No items".to_owned();
        }
        let mut parts = vec![plural(self.items, "item")];
        if self.photos > 0 && self.videos > 0 {
            parts.push(plural(self.photos, "photo"));
            parts.push(plural(self.videos, "video"));
        }
        if self.bytes > 0 {
            parts.push(human_size(self.bytes));
        }
        parts.join(" · ")
    }

    /// "3 of 120 selected · 12.4 MB · 2 HEIC → JPG, 1 MOV → MP4".
    pub(crate) fn picked_text(&self, of: usize) -> String {
        let mut parts = vec![format!("{} of {of} selected", self.items)];
        if self.bytes > 0 {
            parts.push(human_size(self.bytes));
        }
        if !self.conversions.is_empty() {
            let conv: Vec<String> = self
                .conversions
                .iter()
                .map(|(what, n)| format!("{n} {what}"))
                .collect();
            parts.push(conv.join(", "));
        }
        parts.join(" · ")
    }
}

/// How long a message stays: longer ones get time to be read.
pub(crate) fn fade_after(text: &str) -> Duration {
    Duration::from_millis((4000 + 50 * text.chars().count() as u64).min(15_000))
}

impl MainView {
    /// Shows a message that fades after a few seconds.
    pub(crate) fn say(&mut self, text: impl Into<String>) {
        self.set_status(text.into(), false, None);
    }

    /// Shows a message until another one replaces it or an item is clicked.
    pub(crate) fn say_until_replaced(&mut self, text: impl Into<String>) {
        self.set_status(text.into(), true, None);
    }

    /// Shows an error, with its icon, until another message replaces it.
    pub(crate) fn say_error(&mut self, text: impl Into<String>) {
        self.set_status(text.into(), true, Some(Tone::Error));
    }

    fn set_status(&mut self, text: String, sticky: bool, tone: Option<Tone>) {
        self.bar.next_id += 1;
        self.bar.status = Some(Status {
            text,
            sticky,
            tone,
            id: self.bar.next_id,
        });
    }

    pub(crate) fn clear_status(&mut self) {
        self.bar.status = None;
    }

    /// Starts the fade timer for the message on screen, once per message.
    pub(crate) fn schedule_status_fade(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.bar.status else {
            return;
        };
        if s.sticky || self.bar.fade.as_ref().is_some_and(|(id, _)| *id == s.id) {
            return;
        }
        let (id, after) = (s.id, fade_after(&s.text));
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |view, cx| {
                if view.bar.status.as_ref().is_some_and(|s| s.id == id) {
                    view.bar.status = None;
                    cx.notify();
                }
            });
        });
        self.bar.fade = Some((id, task));
    }

    /// Counts for the items on screen, worked out again only when the list
    /// changes.
    fn shown_tally(&mut self) -> Tally {
        let gen_ = self.visible_gen;
        if let Some((g, t)) = &self.bar.shown
            && *g == gen_
        {
            return t.clone();
        }
        let assets = self.assets();
        let t = Tally::of(self.visible.iter().filter_map(|&i| assets.get(i)));
        self.bar.shown = Some((gen_, t.clone()));
        t
    }

    /// Counts for the selection, worked out again only when it changes.
    fn picked_tally(&mut self) -> Tally {
        // Order-free fingerprint of the selected paths; hashing them is cheap
        // next to rebuilding each item's path.
        let mut fp = self.selected.len() as u64;
        for key in &self.selected {
            let mut h = std::hash::DefaultHasher::new();
            key.hash(&mut h);
            fp ^= h.finish();
        }
        let key = (self.visible_gen, fp);
        if let Some((k, t)) = &self.bar.picked
            && *k == key
        {
            return t.clone();
        }
        let assets = self.assets();
        let t = Tally::of(
            self.visible
                .iter()
                .filter_map(|&i| assets.get(i))
                .filter(|a| self.selected.contains(&a.device_path())),
        );
        self.bar.picked = Some((key, t.clone()));
        t
    }

    /// Free bytes in the Save-to folder's disk, read off the UI thread (a
    /// network share may take long to answer) and at most every 20 s.
    fn free_space(&mut self, cx: &mut Context<Self>) -> Option<u64> {
        let dest = self.dest_root()?;
        let fresh = self
            .bar
            .space
            .as_ref()
            .is_some_and(|(p, _, at)| *p == dest && at.elapsed() < SPACE_FRESH);
        if !fresh && self.bar.space_task.is_none() {
            let path = dest.clone();
            let read = cx
                .background_executor()
                .spawn(async move { rollcopy_queue::free_space(&path) });
            self.bar.space_task = Some(cx.spawn(async move |this, cx| {
                let free = read.await;
                let _ = this.update(cx, |view, cx| {
                    view.bar.space = Some((dest, free, Instant::now()));
                    view.bar.space_task = None;
                    cx.notify();
                });
            }));
        }
        match &self.bar.space {
            Some((p, free, _)) if Some(p) == self.dest_root().as_ref() => *free,
            _ => None,
        }
    }

    /// The bar along the bottom of the window.
    pub(crate) fn render_status_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        // Until a library is on screen the sidebar's phone row and the guide
        // in the middle say what's going on; the bar stays empty.
        let mut text = match (&self.phase, &self.library) {
            (Phase::Ready { .. }, LibState::Loaded { .. }) => {
                let shown = self.shown_tally();
                if self.selected.is_empty() {
                    shown.shown_text()
                } else {
                    self.picked_tally().picked_text(shown.items)
                }
            }
            _ => String::new(),
        };
        if let LibState::Loaded { library, .. } = &self.library
            && let Source::DcimScan { reason } = &library.source
        {
            text.push_str(&format!(" · from the DCIM folder ({reason})"));
        }
        let message = self.bar.status.as_ref().map(|s| (s.text.clone(), s.tone));
        let free = self.free_space(cx);
        let need = if self.selected.is_empty() {
            0
        } else {
            self.picked_tally().bytes
        };
        let short = free.is_some_and(|f| need > f);
        let disk = self
            .dest_root()
            .map_or_else(|| "this computer".to_owned(), |d| disk_name(&d));

        let line = |s: String, color: Hsla| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(color)
                .child(s)
        };
        h_flex()
            .id("status-bar")
            .w_full()
            .flex_shrink_0()
            .h(px(STATUS_BAR_H))
            .px_3()
            .gap_3()
            .items_center()
            .text_xs()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.status_bar)
            .child(match message {
                Some((m, Some(tone))) => h_flex()
                    .min_w_0()
                    .gap_1()
                    .items_center()
                    .child(tone_icon(tone, &theme))
                    .child(line(m, theme.foreground))
                    .into_any_element(),
                Some((m, None)) => line(m, theme.foreground).into_any_element(),
                None => line(text, theme.muted_foreground).into_any_element(),
            })
            .child(div().flex_1())
            .when_some(free, |d, f| {
                d.child(
                    div()
                        .id("free-space")
                        .flex_shrink_0()
                        .text_color(if short {
                            theme.warning
                        } else {
                            theme.muted_foreground
                        })
                        .flex()
                        .gap_1()
                        .items_center()
                        .child(
                            gpui_kit::component::Icon::new(if short {
                                IconName::TriangleAlert
                            } else {
                                IconName::HardDrive
                            })
                            .xsmall(),
                        )
                        .child(if short {
                            format!(
                                "{} free on {disk}: not enough for the selection",
                                human_size(f)
                            )
                        } else {
                            format!("{} free on {disk}", human_size(f))
                        })
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "Free space on the disk that Save to is on, where copies go",
                            )
                            .build(window, cx)
                        }),
                )
            })
            .into_any_element()
    }
}

/// Which disk a Save-to folder is on, for "… free on …": the drive
/// letter on Windows (`C:`), a network folder, the name of a drive mounted
/// under `/media`, `/run/media` or `/mnt` on Linux, otherwise this
/// computer.
fn disk_name(dest: &std::path::Path) -> String {
    use std::path::{Component, Prefix};
    if let Some(Component::Prefix(p)) = dest.components().next() {
        return match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:", char::from(d)),
            _ => "a network folder".to_owned(),
        };
    }
    let parts: Vec<&str> = dest
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    // /media/<user>/<drive>, /run/media/<user>/<drive>, /mnt/<drive>
    let drive = match parts.as_slice() {
        ["media", _, drive, ..] | ["run", "media", _, drive, ..] | ["mnt", drive, ..] => {
            Some(*drive)
        }
        _ => None,
    };
    drive.map_or_else(|| "this computer".to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rollcopy_library::{Asset, MediaKind};

    use super::{Tally, disk_name, fade_after};

    fn asset(name: &str, kind: MediaKind, size: u64) -> Asset {
        let mut a = Asset::new("DCIM/100APPLE", name, kind);
        a.original_size = Some(size);
        a
    }

    #[test]
    fn counts_kinds_sizes_and_conversions() {
        let items = [
            asset("IMG_0001.HEIC", MediaKind::Photo, 2_000_000),
            asset("IMG_0002.HEIC", MediaKind::Photo, 3_000_000),
            asset("IMG_0003.JPEG", MediaKind::Photo, 1_000_000),
            asset("IMG_0004.MOV", MediaKind::Video, 10_000_000),
        ];
        let t = Tally::of(&items);
        assert_eq!((t.items, t.photos, t.videos), (4, 3, 1));
        assert_eq!(t.bytes, 16_000_000);
        assert_eq!(t.shown_text(), "4 items · 3 photos · 1 video · 16.0 MB");
        assert_eq!(
            t.picked_text(10),
            "4 of 10 selected · 16.0 MB · 2 HEIC → JPG, 1 MOV → MP4"
        );
    }

    #[test]
    fn one_kind_skips_the_breakdown() {
        let t = Tally::of(&[asset("IMG_0001.PNG", MediaKind::Photo, 500)]);
        assert_eq!(t.shown_text(), "1 item · 1 KB");
        assert_eq!(t.picked_text(1), "1 of 1 selected · 1 KB");
        assert_eq!(Tally::default().shown_text(), "No items");
    }

    #[test]
    fn longer_messages_stay_longer() {
        assert_eq!(fade_after("Up to date"), Duration::from_millis(4500));
        assert!(fade_after(&"x".repeat(80)) > fade_after("Up to date"));
        assert_eq!(fade_after(&"x".repeat(1000)), Duration::from_secs(15));
    }

    #[test]
    fn free_space_names_the_disk() {
        let name = |p: &str| disk_name(std::path::Path::new(p));
        assert_eq!(
            name("/home/me/Pictures/Rollcopy/My iPhone"),
            "this computer"
        );
        assert_eq!(name("/media/me/USB Stick/Photos"), "USB Stick");
        assert_eq!(name("/run/media/me/Backup/Photos"), "Backup");
        assert_eq!(name("/mnt/photos/Rollcopy"), "photos");
        // The folder /media/me itself is on the computer's own disk.
        assert_eq!(name("/media/me"), "this computer");
        if cfg!(windows) {
            assert_eq!(name(r"C:\Users\me\Pictures\Rollcopy"), "C:");
            assert_eq!(name(r"D:\Photos"), "D:");
            assert_eq!(name(r"\\nas\photos\Rollcopy"), "a network folder");
        }
    }
}
