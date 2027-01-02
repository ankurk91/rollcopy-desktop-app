//! Drawing the viewer: what one frame shows ([`Frame`]), then the image,
//! header, stage (photo, buttons, details panel) and footer.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rollcopy_library::{Asset, MediaKind};

use super::{BOTTOM, FOOTER_H, Full, HEADER_H, SIDE, fit};
use crate::view::{MainView, Thumb, btn};

/// What the viewer shows this frame, worked out once.
struct Frame {
    a: Asset,
    key: String,
    /// Place among the visible items, and their number.
    pos: usize,
    total: usize,
    veiled: bool,
    thumb: Option<PathBuf>,
    /// Size the image is drawn at (fitted × zoom).
    w: f32,
    h: f32,
    zoom: f32,
    /// Zoom works on the full photo only (not a thumbnail or a video).
    zoomable: bool,
    pan: (f32, f32),
}

/// The image drawn at `w` × `h`, keeping its shape.
fn fitted(src: impl Into<ImageSource>, w: f32, h: f32) -> Img {
    img(src).w(px(w)).h(px(h)).object_fit(ObjectFit::Contain)
}

/// The thumbnail standing in for the photo, or nothing yet.
fn thumb_or_blank(thumb: Option<PathBuf>, w: f32, h: f32) -> AnyElement {
    thumb.map_or_else(
        || div().into_any_element(),
        |p| fitted(p, w, h).into_any_element(),
    )
}

/// Largest useful zoom for a photo `img_w` pixels wide fitted at `fit_w`:
/// its own pixels (100%), at least 2× and at most 8×. Double-click zooms
/// straight to it.
fn max_zoom(img_w: u32, fit_w: f32) -> f32 {
    (img_w as f32 / fit_w).clamp(2., 8.)
}

/// `pan` kept so an image drawn at `drawn` still covers `room`: it moves at
/// most to its edges, and not at all along a side that fits.
fn clamp_pan(pan: (f32, f32), drawn: (f32, f32), room: (f32, f32)) -> (f32, f32) {
    let max = (
        ((drawn.0 - room.0) / 2.).max(0.),
        ((drawn.1 - room.1) / 2.).max(0.),
    );
    (pan.0.clamp(-max.0, max.0), pan.1.clamp(-max.1, max.1))
}

impl MainView {
    pub(crate) fn render_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.viewer.open {
            self.viewer.images.drop_all(window, cx);
            return None;
        }
        let f = self.viewer_frame(window, cx)?;
        let (image, overlay, loading) = self.viewer_image(&f, window, cx);
        Some(
            v_flex()
                .id("viewer")
                .absolute()
                .inset_0()
                .bg(hsla(0., 0., 0.04, 1.))
                .text_color(white())
                // Clicks stay in the viewer.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.viewer_header(&f, cx))
                .child(self.viewer_stage(&f, image, overlay, loading, cx))
                .child(footer(f.zoomable))
                .into_any_element(),
        )
    }

    /// Works out this frame: asks for full-size and screen-sized copies of
    /// the photo and its neighbours, and sets the zoom limit and pan.
    fn viewer_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Frame> {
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
        if self.viewer.shown != Some(idx) {
            self.viewer.shown = Some(idx);
            self.reset_viewer_zoom();
        }
        let a = self.assets().get(idx)?.clone();
        let key = a.device_path();
        let veiled = self.veiled(&a);
        let thumb = match self.thumbs.get(&key) {
            Some(Thumb::Ready(_)) => self.thumb_for(&a),
            _ => None,
        };
        // The box the image is drawn in: the full image's own size once it's
        // here, else the item's size from the library, else the thumbnail's.
        let full_path = match self.viewer.full.get(&key) {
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
        self.keep_screen_copies(pos, room, window, cx);

        let zoomable = full_path.is_some() && !veiled;
        if zoomable {
            self.viewer.max_zoom = max_zoom(dims.0, fit_w);
        } else {
            self.viewer.max_zoom = 1.;
            self.reset_viewer_zoom();
        }
        let zoom = self.viewer.zoom;
        let (w, h) = (fit_w * zoom, fit_h * zoom);
        self.viewer.pan = clamp_pan(self.viewer.pan, (w, h), room);
        Some(Frame {
            a,
            key,
            pos,
            total: self.visible.len(),
            veiled,
            thumb,
            w,
            h,
            zoom,
            zoomable,
            pan: self.viewer.pan,
        })
    }

    /// Screen-sized copies for the photo at `pos` and its neighbours; drops
    /// the others.
    fn keep_screen_copies(
        &mut self,
        pos: usize,
        room: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scale = window.scale_factor();
        let around = [Some(pos), pos.checked_sub(1), Some(pos + 1)];
        let keep: Vec<PathBuf> = around
            .into_iter()
            .flatten()
            .filter_map(|p| self.visible.get(p).copied())
            .filter_map(|i| self.assets().get(i))
            .filter(|other| !self.veiled(other))
            .filter_map(|other| match self.viewer.full.get(&other.device_path()) {
                Some(Full::Ready(p)) => Some(p.clone()),
                _ => None,
            })
            .collect();
        for p in &keep {
            if let Some(want) = self.screen_size(p, room, scale) {
                self.request_screen(p, want, cx);
            }
        }
        let stale: Vec<PathBuf> = self
            .viewer
            .images
            .screen
            .keys()
            .filter(|k| !keep.contains(k))
            .cloned()
            .collect();
        for k in stale {
            if let Some(img) = self.viewer.images.screen.remove(&k).and_then(|s| s.image) {
                cx.drop_image(img, Some(window));
            }
        }
    }

    /// The image to draw, anything shown over it (a button or an error),
    /// and what's still on its way, shown under the photo while the
    /// thumbnail stands in for it.
    fn viewer_image(
        &mut self,
        f: &Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>, Option<&'static str>) {
        let (w, h) = (f.w, f.h);
        let standin = || thumb_or_blank(f.thumb.clone(), w, h);
        if f.veiled {
            let key = f.key.clone();
            let reveal = btn("viewer-reveal")
                .large()
                .icon(IconName::Eye)
                .label("Show hidden item")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_revealed(key.clone(), true);
                    cx.notify();
                }));
            return (standin(), Some(reveal.into_any_element()), None);
        }
        if f.a.kind == MediaKind::Video {
            let play = btn("viewer-play")
                .large()
                .primary()
                .icon(IconName::Video)
                .label("Play")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_focused();
                    cx.notify();
                }));
            return (standin(), Some(play.into_any_element()), None);
        }
        match self.viewer.full.get(&f.key) {
            Some(Full::Ready(p)) => {
                let p = p.clone();
                let screen = self.viewer.images.screen.get(&p);
                let made = screen.and_then(|s| s.image.clone());
                let done = screen.is_some_and(|s| s.done_for.is_some());
                match made {
                    // Fitted: the copy made for this screen size.
                    Some(m) if f.zoom <= 1. => (fitted(m, w, h).into_any_element(), None, None),
                    // Zoomed in, or the file fits as it is.
                    _ if f.zoom > 1. || done => {
                        let cache = self.viewer_file_cache(&p, window, cx);
                        let image =
                            fitted(p, w, h)
                                .image_cache(&cache)
                                .with_loading(move || match &made {
                                    Some(m) => fitted(m.clone(), w, h).into_any_element(),
                                    None => div().into_any_element(),
                                });
                        (image.into_any_element(), None, None)
                    }
                    // The screen copy is being made (a moment).
                    _ => (standin(), None, Some("Sharpening…")),
                }
            }
            Some(Full::Failed(e)) => {
                let error = div()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(hsla(0., 0., 0., 0.7))
                    .text_sm()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(crate::widgets::tone_icon(
                        crate::widgets::Tone::Error,
                        cx.theme(),
                    ))
                    .child(format!("Couldn't load the full photo: {e}"));
                (standin(), Some(error.into_any_element()), None)
            }
            _ => (standin(), None, Some("Loading from iPhone…")),
        }
    }

    /// Name, date, position and the buttons along the top.
    fn viewer_header(&self, f: &Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let a = &f.a;
        let when = a
            .captured_local()
            .map(|d| format!(" · {}", d.format(crate::format::TAKEN)))
            .unwrap_or_default();
        let copied_path = self.in_dest.get(&f.key).cloned().flatten();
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
                    .child(format!("{} / {}", f.pos + 1, f.total)),
            )
            .when_some(copied_path, |d, path| {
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
                    .when(self.viewer.info, |b| b.selected(true))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.viewer.info = !this.viewer.info;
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
                        this.viewer.open = false;
                        cx.notify();
                    })),
            )
    }

    /// The photo with zoom and pan, what's over it, the ← → buttons and the
    /// details panel.
    fn viewer_stage(
        &self,
        f: &Frame,
        image: AnyElement,
        overlay: Option<AnyElement>,
        loading: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let zoomable = f.zoomable;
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
        let left = nav("viewer-prev", IconName::ChevronLeft, -1, f.pos > 0);
        let right = nav(
            "viewer-next",
            IconName::ChevronRight,
            1,
            f.pos + 1 < f.total,
        );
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
            .when(zoomable && f.zoom > 1., |d| {
                d.cursor(if self.viewer.drag.is_some() {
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
                    if this.viewer.zoom > 1. {
                        this.reset_viewer_zoom();
                    } else {
                        this.viewer.zoom = this.viewer.max_zoom;
                    }
                    cx.notify();
                }
            }))
            // Drag to move a zoomed photo.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, _| {
                    if this.viewer.zoom > 1. {
                        this.viewer.drag = Some(ev.position);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some(last) = this.viewer.drag else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.viewer.drag = None;
                    return;
                }
                this.viewer.pan.0 += (ev.position.x - last.x) / px(1.);
                this.viewer.pan.1 += (ev.position.y - last.y) / px(1.);
                this.viewer.drag = Some(ev.position);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.viewer.drag = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .relative()
                    .left(px(f.pan.0))
                    .top(px(f.pan.1))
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
            .when_some(loading, |d, text| d.child(loading_pill(text)))
            .child(left)
            .child(right)
            .when(self.viewer.info, |d| d.child(self.info_panel(&f.a, cx)))
    }

    /// The details panel on the right (`i`).
    fn info_panel(&self, a: &Asset, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(crate::preview::info_rows(a, self.copied_to(a), &theme, cx))
    }
}

/// "Loading…" with a spinner, under the photo.
fn loading_pill(text: &'static str) -> impl IntoElement {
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
        )
}

/// Key hints along the bottom.
fn footer(zoomable: bool) -> impl IntoElement {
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
        )
}

#[cfg(test)]
mod tests {
    use super::{clamp_pan, max_zoom};

    #[test]
    fn zoom_goes_to_the_photos_own_pixels_within_2_to_8() {
        // 4000 px photo fitted at 1000 px: 100% is 4×.
        assert_eq!(max_zoom(4000, 1000.), 4.);
        // Small photo: still 2×.
        assert_eq!(max_zoom(800, 1000.), 2.);
        // Huge photo: at most 8×.
        assert_eq!(max_zoom(20_000, 1000.), 8.);
    }

    #[test]
    fn pan_stops_at_the_edges() {
        let room = (1000., 800.);
        // Fitted: no pan at all.
        assert_eq!(clamp_pan((50., -50.), (1000., 600.), room), (0., 0.));
        // Zoomed 2×: up to half the overflow each way.
        assert_eq!(
            clamp_pan((5000., -5000.), (2000., 1200.), room),
            (500., -200.)
        );
        // Inside the limits: unchanged.
        assert_eq!(clamp_pan((10., 20.), (2000., 1200.), room), (10., 20.));
    }
}
