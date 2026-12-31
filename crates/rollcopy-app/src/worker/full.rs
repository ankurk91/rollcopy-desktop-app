//! Full-size photos for the viewer: read from the phone, decoded and
//! shrunk to screen size, a few kept per session.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use rollcopy_device::DeviceError;

use super::{Conn, Event, connect};

pub(super) fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

pub(super) struct FullReq {
    pub(super) udid: String,
    pub(super) key: String,
    pub(super) source: String,
    pub(super) dest: PathBuf,
}

/// Viewer requests kept waiting: the photo on screen and its neighbours.
/// Also how many are decoded at once.
const FULL_KEEP: usize = 3;

/// Serves viewer requests over one connection. Holding ← or → asks for many
/// photos; only the newest [`FULL_KEEP`] are kept, so the phone isn't
/// flooded with sessions and memory isn't flooded with decodes (audit
/// PERF-01). Files are copied one at a time, but up to [`FULL_KEEP`] are
/// decoded at once, so the neighbours are ready about when the photo on
/// screen is (a HEIC takes ~1 s to decode, ~0.2 s to copy).
pub(super) async fn serve_full(
    rx: async_channel::Receiver<FullReq>,
    tx: async_channel::Sender<Event>,
) {
    let mut wanted: VecDeque<FullReq> = VecDeque::new();
    let mut conn: Option<Conn> = None;
    let decoders = std::sync::Arc::new(tokio::sync::Semaphore::new(FULL_KEEP));
    loop {
        if wanted.is_empty() {
            match rx.recv().await {
                Ok(r) => wanted.push_back(r),
                Err(_) => return,
            }
        }
        // Wait for a free decoder first, so the pick below is up to date.
        let Ok(decoder) = decoders.clone().acquire_owned().await else {
            return;
        };
        while let Ok(r) = rx.try_recv() {
            wanted.push_back(r);
        }
        while wanted.len() > FULL_KEEP {
            if let Some(old) = wanted.pop_front() {
                let _ = tx.send(Event::FullImageDropped { key: old.key }).await;
            }
        }
        let Some(req) = wanted.pop_front() else {
            continue;
        };
        let raw = match fetch_raw(&mut conn, &req.udid, &req.source, &req.dest).await {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                let event = Event::FullImage {
                    key: req.key,
                    result: Ok(req.dest),
                };
                let _ = tx.send(event).await;
                continue;
            }
            Err(e) => {
                conn = None;
                let event = Event::FullImage {
                    key: req.key,
                    result: Err(e.to_string()),
                };
                let _ = tx.send(event).await;
                continue;
            }
        };
        let tx = tx.clone();
        tokio::task::spawn_blocking(move || {
            // A decoder that panics must still answer, or the viewer keeps
            // loading forever.
            let result = std::panic::catch_unwind(|| finish_full(&raw, &req.dest))
                .unwrap_or_else(|_| {
                    crate::applog!("viewer: decoding a photo panicked");
                    let _ = std::fs::remove_file(&raw);
                    let _ = std::fs::remove_file(part_path(&req.dest));
                    Err("this photo couldn't be decoded".to_owned())
                })
                .map(|()| req.dest);
            drop(decoder);
            let _ = tx.send_blocking(Event::FullImage {
                key: req.key,
                result,
            });
        });
    }
}

/// Longest side of viewer images: sharp on a 4K screen, a fraction of a
/// 48 MP photo's memory (audit PERF-01).
const VIEW_MAX_SIDE: u32 = 3000;

/// Copies a photo from the phone for the viewer, next to where its viewer
/// copy goes. `None` when that copy already exists.
async fn fetch_raw(
    conn: &mut Option<Conn>,
    udid: &str,
    source: &str,
    dest: &Path,
) -> Result<Option<PathBuf>, DeviceError> {
    if tokio::fs::try_exists(dest).await.unwrap_or(false) {
        return Ok(None);
    }
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let fs = connect(conn, udid).await?;
    // Keep the source's extension: the decoder goes by it for HEIC.
    let ext = source.rsplit_once('.').map_or("", |(_, e)| e);
    let raw = dest.with_extension(format!("raw.{ext}"));
    if let Err(e) = fs.copy_to_local(source, &raw, |_| {}).await {
        let _ = tokio::fs::remove_file(&raw).await;
        return Err(e);
    }
    Ok(Some(raw))
}

/// Turns a copied photo into the viewer's upright JPEG at `dest` (HEIC
/// decoded, EXIF rotation applied, at most [`VIEW_MAX_SIDE`]). Formats that
/// can't be read are shown as they are. Blocking; the copy is removed.
fn finish_full(raw: &Path, dest: &Path) -> Result<(), String> {
    let part = part_path(dest);
    let heic = raw
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"));
    let converted = rollcopy_convert::display_jpeg(raw, &part, VIEW_MAX_SIDE);
    let result = match converted {
        Ok(_) => std::fs::rename(&part, dest),
        // Not a format we decode (GIF, …): show the original.
        Err(_) if !heic => std::fs::rename(raw, dest),
        Err(e) => Err(std::io::Error::other(e.to_string())),
    };
    let _ = std::fs::remove_file(raw);
    let _ = std::fs::remove_file(&part);
    result.map_err(|e| e.to_string())
}
