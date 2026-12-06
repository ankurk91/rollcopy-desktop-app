//! Full-window viewer (PLAN §6: "Double-click opens fullscreen with ← / →").
//!
//! Shows the focused item over the whole window. Photos are fetched at full
//! size by the worker (HEIC converted to JPG, at most 3000 px); the thumbnail
//! shows while that loads. At the fitted size the viewer draws a copy scaled
//! to the window's exact pixel size ([`ViewerImages`]); the 3000 px copy is
//! drawn only when zoomed in. Videos show their poster frame with a Play button that hands the
//! file to the system player. Arrow keys reuse the grid's cursor movement, so
//! the grid selection follows the viewer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rollcopy_library::MediaKind;

use crate::view::{MainView, Thumb, btn};
use crate::worker::Command;

const HEADER_H: f32 = 44.;
const FOOTER_H: f32 = 28.;
/// Room on each side for the ← → buttons.
const SIDE: f32 = 64.;
const BOTTOM: f32 = 8.;

/// Size to draw an image of `img` pixels so it fits inside `room`, keeping
/// its aspect ratio (scaled up or down). gpui's `img()` gives itself the
/// image's aspect ratio and, inside a flexible box, grew to the full width
/// and spilled out at the bottom, so the viewer sizes images itself.
pub(crate) fn fit(img: (u32, u32), room: (f32, f32)) -> (f32, f32) {
    let (iw, ih) = (img.0.max(1) as f32, img.1.max(1) as f32);
    let (rw, rh) = (room.0.max(1.), room.1.max(1.));
    let scale = (rw / iw).min(rh / ih);
    (iw * scale, ih * scale)
}

/// State of a full-size image, by asset device path.
pub(crate) enum Full {
    Pending,
    Ready(PathBuf),
    Failed(String),
}

/// Most zoomed-in photos kept decoded at once; each is up to ~36 MB.
const FULL_KEPT: usize = 3;

/// Images the viewer has decoded, released when it closes.
///
/// gpui shrinks an image on the GPU with plain bilinear sampling and no
/// mipmaps, so a 3000 px photo drawn at 1000 px looked soft. Each photo is
/// therefore drawn from a copy made at the exact screen size with a good
/// filter (`rollcopy_convert::screen_image`), for the one on screen and its
/// neighbours. Images loaded by path go into a cache of the viewer's own,
/// not gpui's app-wide one, which kept every viewed photo until quit.
#[derive(Default)]
pub(crate) struct ViewerImages {
    /// By viewer file (the full-size copy's path).
    screen: HashMap<PathBuf, Screen>,
    files: Option<Entity<RetainAllImageCache>>,
    /// Files drawn from `files`, most recent last.
    files_shown: Vec<PathBuf>,
}

#[derive(Default)]
struct Screen {
    /// Screen size (device pixels) the last finished copy was made for.
    done_for: Option<(u32, u32)>,
    /// That copy; `None` once done means "draw the file" (it already fits,
    /// or couldn't be scaled).
    image: Option<Arc<RenderImage>>,
    task: Option<Task<()>>,
}

impl ViewerImages {
    fn drop_all(&mut self, window: &mut Window, cx: &mut App) {
        for (_, s) in self.screen.drain() {
            if let Some(img) = s.image {
                cx.drop_image(img, Some(window));
            }
        }
        // Dropping the cache entity releases what it loaded.
        self.files = None;
        self.files_shown.clear();
    }
}

impl MainView {
    /// Space / Enter / double-click: photos open in the viewer, videos in
    /// the system player.
    pub(crate) fn activate_focused(&mut self) {
        let Some(idx) = self.focused else {
            return;
        };
        if self.assets().get(idx).map(|a| a.kind) == Some(MediaKind::Photo) {
            self.viewer_open = true;
        } else {
            self.open_focused();
        }
    }

    /// Asks the worker for a full-size copy of a photo, once.
    fn request_full(&mut self, idx: usize) {
        let Some(udid) = self.udid().map(str::to_owned) else {
            return;
        };
        let Some(a) = self.assets().get(idx) else {
            return;
        };
        // Hidden album: nothing full-size until the user asks to see it.
        if a.kind != MediaKind::Photo || self.veiled(a) {
            return;
        }
        let key = a.device_path();
        if self.full.contains_key(&key) {
            return;
        }
        let dest = self.paths.view(&udid, a);
        if dest.exists() {
            self.full.insert(key, Full::Ready(dest));
            return;
        }
        let source = a.save_plan().source;
        self.full.insert(key.clone(), Full::Pending);
        let _ = self.commands.try_send(Command::FullImage {
            udid,
            key,
            source,
            dest,
        });
    }

    /// Starts making a screen-sized copy of the viewer file at `path`, unless
    /// one for `want` is done or any is being made (the next frame asks
    /// again with the size it needs then).
    fn request_screen(&mut self, path: &Path, want: (u32, u32), cx: &mut Context<Self>) {
        let s = self
            .viewer_images
            .screen
            .entry(path.to_path_buf())
            .or_default();
        if s.task.is_some() || s.done_for == Some(want) {
            return;
        }
        let file = path.to_path_buf();
        let key = file.clone();
        let make = cx
            .background_executor()
            .spawn(async move { rollcopy_convert::screen_image(&file, want.0, want.1) });
        s.task = Some(cx.spawn(async move |this, cx| {
            let made = make.await;
            let _ = this.update(cx, |view, cx| {
                let Some(s) = view.viewer_images.screen.get_mut(&key) else {
                    return;
                };
                s.task = None;
                s.done_for = Some(want);
                let new = match made {
                    Ok(Some(m)) => image::RgbaImage::from_raw(m.width, m.height, m.bgra)
                        .map(|buf| Arc::new(RenderImage::new(vec![image::Frame::new(buf)]))),
                    // Fits already, or not decodable here: draw the file.
                    Ok(None) | Err(_) => None,
                };
                if let Some(old) = std::mem::replace(&mut s.image, new) {
                    cx.drop_image(old, None);
                }
                cx.notify();
            });
        }));
    }

    /// Screen size in device pixels a viewer file is drawn at when fitted.
    fn screen_size(&mut self, path: &Path, room: (f32, f32), scale: f32) -> Option<(u32, u32)> {
        let (w, h) = fit(self.dims_of(path)?, room);
        Some(((w * scale).round() as u32, (h * scale).round() as u32))
    }

    /// The viewer's own image cache, for files drawn as they are. Keeps the
    /// last few; older ones are released.
    fn viewer_file_cache(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RetainAllImageCache> {
        let cache = self
            .viewer_images
            .files
            .get_or_insert_with(|| RetainAllImageCache::new(cx))
            .clone();
        let shown = &mut self.viewer_images.files_shown;
        if shown.last().map(PathBuf::as_path) != Some(path) {
            shown.retain(|p| p != path);
            shown.push(path.to_path_buf());
            while shown.len() > FULL_KEPT {
                let old = shown.remove(0);
                cache.update(cx, |c, cx| {
                    c.remove(&Resource::Path(old.into()), window, cx)
                });
            }
        }
        cache
    }

    /// An image file's pixel size, cached.
    fn dims_of(&mut self, path: &std::path::Path) -> Option<(u32, u32)> {
        *self
            .image_dims
            .entry(path.to_path_buf())
            .or_insert_with(|| rollcopy_convert::image_size(path))
    }

    /// Zooms the viewer's photo by `factor` (fit = 1).
    pub(crate) fn zoom_viewer(&mut self, factor: f32, cx: &mut Context<Self>) {
        let next = (self.viewer_zoom * factor).clamp(1., self.viewer_max_zoom);
        if next != self.viewer_zoom {
            if next == 1. {
                self.viewer_pan = (0., 0.);
            }
            self.viewer_zoom = next;
            cx.notify();
        }
    }

    pub(crate) fn reset_viewer_zoom(&mut self) {
        self.viewer_zoom = 1.;
        self.viewer_pan = (0., 0.);
        self.viewer_drag = None;
    }

    pub(crate) fn render_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.viewer_open {
            self.viewer_images.drop_all(window, cx);
            return None;
        }
        let idx = self.focused?;
        let pos = self.visible.iter().position(|&v| v == idx)?;
        // This item and its neighbours, so ← → feel instant.
        self.request_full(idx);
        if let Some(&prev) = pos.checked_sub(1).and_then(|p| self.visible.get(p)) {
            self.request_full(prev);
        }
        if let Some(&next) = self.visible.get(pos + 1) {
            self.request_full(next);
        }

        // Zoom and pan belong to one photo.
        if self.viewer_for != Some(idx) {
            self.viewer_for = Some(idx);
            self.reset_viewer_zoom();
        }
        let a = self.assets().get(idx)?.clone();
        let key = a.device_path();
        let total = self.visible.len();
        let veiled = self.veiled(&a);
        let thumb = match self.thumbs.get(&key) {
            Some(Thumb::Ready(_)) => self.thumb_for(&a),
            _ => None,
        };
        // The box the image is drawn in: the full image's own size once it's
        // here, else the item's size from the library, else the thumbnail's.
        let full_path = match self.full.get(&key) {
            Some(Full::Ready(p)) if a.kind == MediaKind::Photo => Some(p.clone()),
            _ => None,
        };
        let dims = full_path
            .as_ref()
            .and_then(|p| self.dims_of(p))
            .or_else(|| a.width.zip(a.height))
            .or_else(|| thumb.as_ref().and_then(|p| self.dims_of(p)))
            .unwrap_or((4, 3));
        let viewport = window.viewport_size();
        let room = (
            f32::from(viewport.width) - 2. * SIDE,
            f32::from(viewport.height) - HEADER_H - FOOTER_H - BOTTOM,
        );
        let (fit_w, fit_h) = fit(dims, room);

        // Screen-sized copies for this photo and its neighbours; drop others.
        let scale = window.scale_factor();
        let around = [Some(pos), pos.checked_sub(1), Some(pos + 1)];
        let files: Vec<PathBuf> = around
            .into_iter()
            .flatten()
            .filter_map(|p| self.visible.get(p).copied())
            .filter_map(|i| self.assets().get(i))
            .filter(|other| !self.veiled(other))
            .filter_map(|other| match self.full.get(&other.device_path()) {
                Some(Full::Ready(p)) => Some(p.clone()),
                _ => None,
            })
            .collect();
        for p in &files {
            if let Some(want) = self.screen_size(p, room, scale) {
                self.request_screen(p, want, cx);
            }
        }
        let keep = files;
        let stale: Vec<PathBuf> = self
            .viewer_images
            .screen
            .keys()
            .filter(|k| !keep.contains(k))
            .cloned()
            .collect();
        for k in stale {
            if let Some(img) = self.viewer_images.screen.remove(&k).and_then(|s| s.image) {
                cx.drop_image(img, Some(window));
            }
        }
        // Zoom works on the full photo only (not a thumbnail or a video).
        let zoomable = full_path.is_some() && !veiled;
        self.viewer_max_zoom = if zoomable {
            (dims.0 as f32 / fit_w).clamp(2., 8.)
        } else {
            1.
        };
        if !zoomable {
            self.reset_viewer_zoom();
        }
        let zoom = self.viewer_zoom;
        let (w, h) = (fit_w * zoom, fit_h * zoom);
        // Keep the photo covering its box: pan at most to its edges.
        let max_pan = (((w - room.0) / 2.).max(0.), ((h - room.1) / 2.).max(0.));
        self.viewer_pan = (
            self.viewer_pan.0.clamp(-max_pan.0, max_pan.0),
            self.viewer_pan.1.clamp(-max_pan.1, max_pan.1),
        );
        let pan = self.viewer_pan;
        let copied_path = self.in_dest.get(&key).cloned().flatten();
        let copied_rel = self.copy_settings().and_then(|s| {
            copied_path.as_ref().map(|p| {
                p.strip_prefix(&s.dest)
                    .map(|r| r.display().to_string())
                    .unwrap_or_else(|_| p.display().to_string())
            })
        });
        let contained = move |p: PathBuf| {
            img(p)
                .w(px(w))
                .h(px(h))
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        };

        let reveal_key = key.clone();
        // What's still on its way, shown under the photo while the
        // thumbnail stands in for it.
        let mut loading: Option<&'static str> = None;
        let (image, overlay): (AnyElement, Option<AnyElement>) = match a.kind {
            _ if veiled => (
                thumb
                    .map(contained)
                    .unwrap_or_else(|| div().into_any_element()),
                Some(
                    btn("viewer-reveal")
                        .large()
                        .icon(IconName::Eye)
                        .label("Show hidden item")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_revealed(reveal_key.clone(), true);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ),
            MediaKind::Photo => match self.full.get(&key) {
                Some(Full::Ready(p)) => {
                    let p = p.clone();
                    let screen = self.viewer_images.screen.get(&p);
                    let made = screen.and_then(|s| s.image.clone());
                    let done = screen.is_some_and(|s| s.done_for.is_some());
                    match made {
                        // Fitted: the copy made for this screen size.
                        Some(m) if zoom <= 1. => (
                            img(m)
                                .w(px(w))
                                .h(px(h))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            None,
                        ),
                        // Zoomed in, or the file fits as it is.
                        _ if zoom > 1. || done => {
                            let cache = self.viewer_file_cache(&p, window, cx);
                            let loading = made.clone();
                            (
                                img(p)
                                    .image_cache(&cache)
                                    .w(px(w))
                                    .h(px(h))
                                    .object_fit(ObjectFit::Contain)
                                    .with_loading(move || match &loading {
                                        Some(m) => img(m.clone())
                                            .w(px(w))
                                            .h(px(h))
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element(),
                                        None => div().into_any_element(),
                                    })
                                    .into_any_element(),
                                None,
                            )
                        }
                        // The screen copy is being made (a moment).
                        _ => {
                            loading = Some("Sharpening…");
                            (
                                thumb
                                    .clone()
                                    .map(contained)
                                    .unwrap_or_else(|| div().into_any_element()),
                                None,
                            )
                        }
                    }
                }
                Some(Full::Failed(e)) => (
                    thumb
                        .map(contained)
                        .unwrap_or_else(|| div().into_any_element()),
                    Some(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(hsla(0., 0., 0., 0.7))
                            .text_sm()
                            .child(format!("Couldn't load the full photo: {e}"))
                            .into_any_element(),
                    ),
                ),
                _ => {
                    loading = Some("Loading from iPhone…");
                    (
                        thumb
                            .map(contained)
                            .unwrap_or_else(|| div().into_any_element()),
                        None,
                    )
                }
            },
            MediaKind::Video => (
                thumb
                    .map(contained)
                    .unwrap_or_else(|| div().into_any_element()),
                Some(
                    btn("viewer-play")
                        .large()
                        .primary()
                        .icon(IconName::Video)
                        .label("Play")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_focused();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ),
        };

        let when = a
            .captured_local()
            .map(|d| d.format(" · %-d %b %Y %H:%M").to_string())
            .unwrap_or_default();
        let nav = |id: &'static str, icon: IconName, delta: isize, enabled: bool| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .px_3()
                .when(delta < 0, |d| d.left_0())
                .when(delta > 0, |d| d.right_0())
                .when(enabled, |d| {
                    d.child(btn(id).large().ghost().icon(icon).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.move_cursor(delta, false);
                            cx.notify();
                        },
                    )))
                })
        };
        let left = nav("viewer-prev", IconName::ChevronLeft, -1, pos > 0);
        let right = nav("viewer-next", IconName::ChevronRight, 1, pos + 1 < total);

        Some(
            v_flex()
                .id("viewer")
                .absolute()
                .inset_0()
                .bg(hsla(0., 0., 0.04, 1.))
                .text_color(white())
                // Clicks stay in the viewer.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    h_flex()
                        .w_full()
                        .h(px(HEADER_H))
                        .flex_shrink_0()
                        .px_4()
                        .gap_3()
                        .items_center()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(a.filename.clone()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(hsla(0., 0., 0.75, 1.))
                                .child(format!(
                                    "{}{when}",
                                    if a.is_edited() { "Edited" } else { "" }
                                )),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_sm()
                                .text_color(hsla(0., 0., 0.75, 1.))
                                .child(format!("{} / {total}", pos + 1)),
                        )
                        .when_some(copied_path.clone(), |d, path| {
                            d.child(
                                btn("viewer-show")
                                    .small()
                                    .ghost()
                                    .icon(IconName::FolderOpen)
                                    .label("Show in folder")
                                    .tooltip("Open the copy in the file manager")
                                    .on_click(move |_, _, _| crate::desktop::show_in_folder(&path)),
                            )
                        })
                        .child(
                            btn("viewer-info-toggle")
                                .small()
                                .ghost()
                                .icon(IconName::Info)
                                .tooltip("Details (I)")
                                .when(self.viewer_info, |b| b.selected(true))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.viewer_info = !this.viewer_info;
                                    cx.notify();
                                })),
                        )
                        .child(
                            btn("viewer-close")
                                .small()
                                .ghost()
                                .icon(IconName::X)
                                .tooltip("Close (Esc)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.viewer_open = false;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("viewer-photo")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .pb(px(BOTTOM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(zoomable && zoom > 1., |d| {
                            d.cursor(if self.viewer_drag.is_some() {
                                CursorStyle::ClosedHand
                            } else {
                                CursorStyle::OpenHand
                            })
                        })
                        // Wheel zooms; double-click toggles fit / 100%.
                        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
                            if !zoomable {
                                return;
                            }
                            let dy = match ev.delta {
                                ScrollDelta::Lines(p) => p.y,
                                ScrollDelta::Pixels(p) => p.y / px(1.) / 40.,
                            };
                            if dy != 0. {
                                this.zoom_viewer(1.15_f32.powf(dy.clamp(-3., 3.)), cx);
                            }
                        }))
                        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                            if zoomable && ev.click_count() >= 2 {
                                if this.viewer_zoom > 1. {
                                    this.reset_viewer_zoom();
                                } else {
                                    let actual = this.viewer_max_zoom.min(dims.0 as f32 / fit_w);
                                    this.viewer_zoom = actual.max(2.).min(this.viewer_max_zoom);
                                }
                                cx.notify();
                            }
                        }))
                        // Drag to move a zoomed photo.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, _| {
                                if this.viewer_zoom > 1. {
                                    this.viewer_drag = Some(ev.position);
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                            let Some(last) = this.viewer_drag else {
                                return;
                            };
                            if ev.pressed_button != Some(MouseButton::Left) {
                                this.viewer_drag = None;
                                return;
                            }
                            this.viewer_pan.0 += (ev.position.x - last.x) / px(1.);
                            this.viewer_pan.1 += (ev.position.y - last.y) / px(1.);
                            this.viewer_drag = Some(ev.position);
                            cx.notify();
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                this.viewer_drag = None;
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .relative()
                                .left(px(pan.0))
                                .top(px(pan.1))
                                .child(image),
                        )
                        .when_some(overlay, |d, o| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(o),
                            )
                        })
                        .when_some(loading, |d, text| {
                            d.child(
                                h_flex()
                                    .absolute()
                                    .bottom(px(16.))
                                    .left_0()
                                    .right_0()
                                    .justify_center()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .px_3()
                                            .py_1()
                                            .rounded_full()
                                            .bg(hsla(0., 0., 0., 0.7))
                                            .text_sm()
                                            .child(Spinner::new().small())
                                            .child(text),
                                    ),
                            )
                        })
                        .child(left)
                        .child(right)
                        .when(self.viewer_info, |d| {
                            let theme = cx.theme().clone();
                            d.child(
                                div()
                                    .id("viewer-info")
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .w(px(320.))
                                    .p_4()
                                    .bg(theme.background)
                                    .text_color(theme.foreground)
                                    .border_l_1()
                                    .border_color(theme.border)
                                    .overflow_y_scroll()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(crate::preview::info_rows(
                                        &a,
                                        copied_rel.clone(),
                                        &theme,
                                        cx,
                                    )),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .h(px(FOOTER_H))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(hsla(0., 0., 0.6, 1.))
                                .child(if zoomable {
                                    "← → move   scroll / double-click zoom   drag move   I details   Esc close"
                                } else {
                                    "← → move   I details   Esc close"
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Small helper so the empty-state code can show a large icon.
pub(crate) fn big_icon(icon: IconName, color: Hsla) -> impl IntoElement {
    Icon::new(icon).with_size(px(48.)).text_color(color)
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn fits_inside_the_room_keeping_shape() {
        // Tall photo in a wide window: limited by height.
        let (w, h) = fit((899, 1599), (1028., 700.));
        assert_eq!(h, 700.);
        assert!((w - 393.56).abs() < 0.01, "{w}");
        // Wide photo: limited by width.
        assert_eq!(fit((4000, 3000), (1000., 1000.)), (1000., 750.));
        // Small images are scaled up to fill.
        assert_eq!(fit((480, 360), (960., 960.)), (960., 720.));
        // Degenerate input doesn't divide by zero.
        let (w, h) = fit((0, 0), (0., 0.));
        assert!(w.is_finite() && h.is_finite());
    }
}
