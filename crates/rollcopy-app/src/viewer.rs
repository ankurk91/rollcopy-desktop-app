//! Full-window viewer (PLAN §6: "Double-click opens fullscreen with ← / →").
//!
//! Shows the focused item over the whole window. Photos are fetched at full
//! size by the worker (HEIC converted to JPG, at most 3000 px); the thumbnail
//! shows while that loads. At the fitted size the viewer draws a copy scaled
//! to the window's exact pixel size ([`ViewerImages`]); the 3000 px copy is
//! drawn only when zoomed in. Videos show their poster frame with a Play
//! button that hands the file to the system player. Arrow keys reuse the
//! grid's cursor movement, so the grid selection follows the viewer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::*;
use rollcopy_library::MediaKind;

use crate::view::MainView;
use crate::worker::Command;

mod render;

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

/// The full-window viewer's state.
pub(crate) struct ViewerState {
    /// Showing the focused item.
    pub(crate) open: bool,
    /// Zoom (1 = fit the window), pan offset and the item they're for.
    pub(crate) zoom: f32,
    pub(crate) pan: (f32, f32),
    pub(crate) shown: Option<usize>,
    /// Largest useful zoom for the photo on screen (its own pixels, at
    /// least 2×), worked out when it's drawn.
    pub(crate) max_zoom: f32,
    /// Mouse position at the last move of a drag to pan.
    pub(crate) drag: Option<Point<Pixels>>,
    /// Details panel (`i`).
    pub(crate) info: bool,
    /// Full-size photos, by device path.
    pub(crate) full: HashMap<String, Full>,
    /// Screen-sized and decoded images.
    pub(crate) images: ViewerImages,
    /// Pixel sizes of images shown, read once per file.
    pub(crate) image_dims: HashMap<PathBuf, Option<(u32, u32)>>,
}

impl Default for ViewerState {
    fn default() -> Self {
        Self {
            open: false,
            zoom: 1.,
            pan: (0., 0.),
            shown: None,
            max_zoom: 2.,
            drag: None,
            info: false,
            full: HashMap::new(),
            images: ViewerImages::default(),
            image_dims: HashMap::new(),
        }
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
            self.viewer.open = true;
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
        if self.viewer.full.contains_key(&key) {
            return;
        }
        let dest = self.paths.view(&udid, a);
        if dest.exists() {
            self.viewer.full.insert(key, Full::Ready(dest));
            return;
        }
        let source = a.save_plan().source;
        self.viewer.full.insert(key.clone(), Full::Pending);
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
            .viewer
            .images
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
                let Some(s) = view.viewer.images.screen.get_mut(&key) else {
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
            .viewer
            .images
            .files
            .get_or_insert_with(|| RetainAllImageCache::new(cx))
            .clone();
        let shown = &mut self.viewer.images.files_shown;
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
            .viewer
            .image_dims
            .entry(path.to_path_buf())
            .or_insert_with(|| rollcopy_convert::image_size(path))
    }

    /// Zooms the viewer's photo by `factor` (fit = 1).
    pub(crate) fn zoom_viewer(&mut self, factor: f32, cx: &mut Context<Self>) {
        let next = (self.viewer.zoom * factor).clamp(1., self.viewer.max_zoom);
        if next != self.viewer.zoom {
            if next == 1. {
                self.viewer.pan = (0., 0.);
            }
            self.viewer.zoom = next;
            cx.notify();
        }
    }

    pub(crate) fn reset_viewer_zoom(&mut self) {
        self.viewer.zoom = 1.;
        self.viewer.pan = (0., 0.);
        self.viewer.drag = None;
    }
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
