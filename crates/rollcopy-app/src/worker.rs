//! Background thread that owns all device I/O (PLAN §4: never on the UI
//! thread). Runs the connection-guide watcher on a tokio runtime, loads the
//! library whenever a phone becomes ready, and serves thumbnail and "open"
//! requests from the UI. Everything is read-only towards the phone.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use rollcopy_device::{DeviceError, MediaFs, Phase, Session};
use rollcopy_library::{Asset, Library};
use rollcopy_queue::{History, QueueCommand, QueueEvent, QueueHandle, Settings};

#[derive(Debug, Clone)]
pub enum Event {
    Phase(Phase),
    LibraryLoading,
    Library(Result<Library, String>),
    /// A thumbnail is now in the cache. `key` is the asset's device path.
    Thumb {
        key: String,
        path: PathBuf,
    },
    /// The phone has no thumbnail for this item.
    ThumbMissing {
        key: String,
    },
    /// "Open" finished copying and handed the file to the system viewer.
    Opened {
        name: String,
        /// The app it went to ("Videos"), if known.
        app: Option<String>,
        /// Why it may not play (missing decoders), if so.
        hint: Option<String>,
    },
    OpenFailed {
        name: String,
        error: String,
    },
    Queue(QueueEvent),
    /// A full-size image for the viewer is ready (or failed). `key` is the
    /// asset's device path.
    FullImage {
        key: String,
        result: Result<PathBuf, String>,
    },
    /// A full-size request was dropped for newer ones; ask again if needed.
    FullImageDropped {
        key: String,
    },
    /// Whether a tray host accepted the icon.
    TrayAvailable(bool),
    Tray(crate::tray::TrayAction),
}

#[derive(Debug, Clone)]
pub enum Command {
    /// Fetch thumbnails; the newest request is served first.
    Thumbs {
        udid: String,
        items: Vec<ThumbReq>,
    },
    /// Copy one file to a temp folder and open it with its default app.
    Open {
        udid: String,
        device_path: String,
        name: String,
        /// This item's own cache folder (`CachePaths::open_for`).
        dir: PathBuf,
    },
    Queue(QueueCommand),
    /// Read the phone's library again (new photos since it was plugged in).
    Reload {
        udid: String,
    },
    /// Fetch a full-size photo for the viewer into `dest` (HEIC → JPG).
    FullImage {
        udid: String,
        key: String,
        source: String,
        dest: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub struct ThumbReq {
    pub key: String,
    /// Phone path of iOS's own thumbnail (`.../5005.JPG`).
    pub source: String,
    pub dest: PathBuf,
    /// Hidden-album items: also make this blurred copy, and report it as
    /// the thumbnail.
    pub veil: Option<PathBuf>,
}

/// App directories: cache root (`~/.cache/rollcopy`) and state directory
/// (`~/.local/state/rollcopy`, for the failure history).
#[derive(Debug, Clone)]
pub struct CachePaths {
    pub root: PathBuf,
    pub state: PathBuf,
}

impl CachePaths {
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }

    pub fn history(&self) -> PathBuf {
        self.state.join("history.sqlite")
    }

    pub fn db(&self, udid: &str) -> PathBuf {
        self.root.join("db").join(udid)
    }

    /// Local thumbnail for an asset: `thumbs/<udid>/<dir>/<file>.jpg`, or
    /// `<file>.e<edit time>.jpg` for edited items, so editing a photo on the
    /// phone after it was cached gives it a fresh thumbnail.
    pub fn thumb(&self, udid: &str, a: &Asset) -> PathBuf {
        let name = if a.is_edited() {
            format!("{}.e{}.jpg", a.filename, a.edited_at.unwrap_or(0))
        } else {
            format!("{}.jpg", a.filename)
        };
        self.root
            .join("thumbs")
            .join(udid)
            .join(&a.directory)
            .join(name)
    }

    /// Blurred copy of a Hidden-album item's thumbnail, shown until the user
    /// chooses to see it: `thumbs/<udid>/<dir>/<file>.veil.jpg`.
    pub fn veil(&self, udid: &str, a: &Asset) -> PathBuf {
        let thumb = self.thumb(udid, a);
        thumb.with_extension("veil.jpg")
    }

    /// Screen-sized image for the viewer: `view/<udid>/<dir>/<file>[.e<edit>].jpg`
    /// (other formats keep their extension and are shown as they are).
    /// Cleared at startup and quit.
    pub fn view(&self, udid: &str, a: &Asset) -> PathBuf {
        let plan = a.save_plan();
        let ext = match plan.from_ext.as_str() {
            "HEIC" | "HEIF" | "JPG" | "JPEG" | "PNG" => "jpg".to_owned(),
            other => other.to_ascii_lowercase(),
        };
        let name = match (a.is_edited(), a.edited_at) {
            (true, t) => format!("{}.e{}.{ext}", a.stem(), t.unwrap_or(0)),
            (false, _) => format!("{}.{ext}", a.stem()),
        };
        self.root
            .join("view")
            .join(udid)
            .join(&a.directory)
            .join(name)
    }

    pub fn open_dir(&self) -> PathBuf {
        self.root.join("open")
    }

    /// Deletes cached thumbnails under `thumbs/<udid>/` that aren't in
    /// `keep`: items gone from the phone, and the old copy left each time
    /// an item is edited again (review P7). Files still being written
    /// (`.part`) are left alone. Blocking; run it off the UI thread.
    pub fn prune_thumbs(&self, udid: &str, keep: &HashSet<PathBuf>) -> usize {
        fn walk(dir: &Path, keep: &HashSet<PathBuf>, removed: &mut usize) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for e in entries.flatten() {
                let path = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => {
                        walk(&path, keep, removed);
                        // Gone if now empty; kept otherwise.
                        let _ = std::fs::remove_dir(&path);
                    }
                    Ok(t) if t.is_file() => {
                        let busy = path.extension().is_some_and(|x| x == "part");
                        if !busy && !keep.contains(&path) && std::fs::remove_file(&path).is_ok() {
                            *removed += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut removed = 0;
        walk(&self.root.join("thumbs").join(udid), keep, &mut removed);
        removed
    }

    /// Folder for one item's files opened with *Open*:
    /// `open/<udid>/<dir>/<file>[.e<edited_at>]/`. iOS reuses `IMG_0001`
    /// in each `DCIM/1xxAPPLE` folder, and an edit on the phone changes
    /// the file, so a cache keyed by name alone showed the wrong photo
    /// (review C3). The file keeps its own name inside, for the viewer's
    /// title.
    pub fn open_for(&self, udid: &str, a: &Asset) -> PathBuf {
        let name = match (a.is_edited(), a.edited_at) {
            (true, t) => format!("{}.e{}", a.filename, t.unwrap_or(0)),
            (false, _) => a.filename.clone(),
        };
        let mut dir = self.open_dir().join(udid);
        // Part by part: the phone's `DCIM/100APPLE` kept its `/` on
        // Windows, which Explorer misreads (it showed an empty folder).
        dir.extend(a.directory.split('/').filter(|p| !p.is_empty()));
        dir.join(name)
    }
}

/// Phone path of iOS's thumbnail for an asset. Present for every item on
/// iOS 27 (checked 2026-11-12: every item had one); 480×360 for photos, 640×360 for videos.
pub fn phone_thumb_path(a: &Asset) -> String {
    format!(
        "/PhotoData/Thumbnails/V2/{}/{}/5005.JPG",
        a.directory, a.filename
    )
}

pub struct Worker {
    pub events: async_channel::Receiver<Event>,
    pub commands: async_channel::Sender<Command>,
    /// Tray status updates from the UI.
    pub tray: async_channel::Sender<crate::tray::TrayState>,
    /// The transfer queue, once the device thread has started it; quitting
    /// stops it through this (review N4).
    pub queue: std::sync::Arc<std::sync::OnceLock<QueueHandle>>,
    /// Lets the Windows tray, made on the UI thread, send its clicks the
    /// way the worker sends the Linux tray's.
    #[cfg(windows)]
    pub events_tx: async_channel::Sender<Event>,
}

impl CachePaths {
    /// Makes the cache and state folders private, and clears what is only
    /// kept for one session: viewer images, opened files, and a database
    /// copy or staging files left by a crash (audit SEC-02, REL-09). Called
    /// at startup, under the single-instance lock, and at quit.
    pub fn tidy(&self) {
        let _ = crate::config::create_private_dir(&self.root);
        let _ = crate::config::create_private_dir(&self.state);
        for dir in [
            self.root.join("view"),
            self.open_dir(),
            self.staging(),
            self.root.join("db"),
        ] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Starts the worker thread.
pub fn spawn(paths: CachePaths) -> Worker {
    paths.tidy();
    let (ev_tx, ev_rx) = async_channel::unbounded();
    #[cfg(windows)]
    let events_tx = ev_tx.clone();
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (tray_tx, tray_rx) = async_channel::unbounded();
    let queue_slot = std::sync::Arc::new(std::sync::OnceLock::new());
    let queue_for_thread = queue_slot.clone();
    #[expect(
        clippy::expect_used,
        reason = "the app can't work without its device thread"
    )]
    std::thread::Builder::new()
        .name("rollcopy-device".into())
        .spawn(move || {
            #[expect(clippy::expect_used, reason = "the app can't work without a runtime")]
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(async move {
                // Before anything is planned: without ffmpeg (Windows users
                // install it themselves; the AppImage and source builds need
                // it on the system), videos are copied as `.MOV` instead of
                // each one being read from the phone and then failing.
                if !rollcopy_convert::ffmpeg_available() {
                    rollcopy_library::set_mov_to_mp4(false);
                    crate::applog!(
                        "ffmpeg not found: videos are copied as MOV. For MP4, install it \
                         ({}) and restart Rollcopy.",
                        crate::about::INSTALL_FFMPEG
                    );
                }
                crate::notify::start(ev_tx.clone());
                crate::awake::start();
                if cfg!(debug_assertions) && std::env::var_os("ROLLCOPY_DEBUG_NOTIFY").is_some() {
                    crate::notify::send(
                        "Rollcopy notification test",
                        "If you can read this, notifications work.",
                    );
                }
                tokio::spawn(crate::instance::serve(paths.state.clone(), ev_tx.clone()));
                #[cfg(unix)]
                start_tray(tray_rx, ev_tx.clone());
                // Windows' tray lives on the UI thread (`tray_windows.rs`).
                #[cfg(windows)]
                drop(tray_rx);
                let queue = start_queue(&paths, ev_tx.clone());
                let _ = queue_for_thread.set(queue.clone());
                let loads = Loader::default();
                let (rest_tx, rest_rx) = async_channel::unbounded();
                tokio::spawn(route_commands(cmd_rx, queue.clone(), rest_tx));
                tokio::spawn(serve_commands(
                    rest_rx,
                    ev_tx.clone(),
                    paths.clone(),
                    loads.clone(),
                ));
                run_watch(ev_tx, paths, queue, loads).await;
            });
        })
        .expect("spawn device thread");
    Worker {
        events: ev_rx,
        commands: cmd_tx,
        tray: tray_tx,
        queue: queue_slot,
        #[cfg(windows)]
        events_tx,
    }
}

/// Starts the tray icon and forwards its menu actions to the UI.
#[cfg(unix)]
fn start_tray(
    updates: async_channel::Receiver<crate::tray::TrayState>,
    tx: async_channel::Sender<Event>,
) {
    let (act_tx, act_rx) = async_channel::unbounded();
    let tx2 = tx.clone();
    tokio::spawn(async move {
        let ok = crate::tray::run(updates, act_tx).await;
        let _ = tx2.send(Event::TrayAvailable(ok)).await;
    });
    tokio::spawn(async move {
        while let Ok(a) = act_rx.recv().await {
            if tx.send(Event::Tray(a)).await.is_err() {
                break;
            }
        }
    });
}

/// Starts the transfer queue and forwards its events to the UI. The UI sends
/// the real destination with `SetSettings` once it knows the phone's name.
fn start_queue(paths: &CachePaths, tx: async_channel::Sender<Event>) -> QueueHandle {
    let (qtx, mut qrx) = tokio::sync::mpsc::unbounded_channel();
    let history = match History::open(&paths.history()) {
        Ok(h) => Some(h),
        Err(e) => {
            crate::applog!("history disabled: {e}");
            None
        }
    };
    let handle = rollcopy_queue::spawn(
        Settings::new(paths.root.join("unset-destination")),
        paths.staging(),
        history,
        qtx,
    );
    tokio::spawn(async move {
        while let Some(ev) = qrx.recv().await {
            if tx.send(Event::Queue(ev)).await.is_err() {
                break;
            }
        }
    });
    handle
}

/// The library load in progress, shared by the watcher (phone became
/// ready) and the Reload command, so a new load always replaces the old one.
#[derive(Clone, Default)]
struct Loader(std::sync::Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>);

impl Loader {
    fn cancel(&self) {
        if let Some(task) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            task.abort();
        }
    }

    fn start(&self, tx: async_channel::Sender<Event>, udid: String, dir: PathBuf) {
        let task = tokio::spawn(async move {
            let _ = tx.send(Event::LibraryLoading).await;
            let result = load_library(&udid, dir).await;
            let _ = tx.send(Event::Library(result)).await;
        });
        if let Some(old) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(task)
        {
            old.abort();
        }
    }
}

async fn run_watch(
    tx: async_channel::Sender<Event>,
    paths: CachePaths,
    queue: QueueHandle,
    loads: Loader,
) {
    rollcopy_device::watch(move |phase| {
        // Any change of phase invalidates a library load in progress.
        loads.cancel();
        let ready_udid = match &phase {
            Phase::Ready { info } => Some(info.udid.clone()),
            _ => None,
        };
        // The queue pauses on its own when a read fails; this tells it when
        // it may continue.
        queue.send(match &ready_udid {
            Some(u) => QueueCommand::DeviceReady(u.clone()),
            None => QueueCommand::DeviceGone,
        });
        // Phase first, so the UI never sees library events for a phone it
        // doesn't know is ready. The UI may have quit; nothing to do then.
        let _ = tx.try_send(Event::Phase(phase));
        if let Some(udid) = ready_udid {
            let dir = paths.db(&udid);
            loads.start(tx.clone(), udid, dir);
        }
    })
    .await;
}

async fn load_library(udid: &str, dir: PathBuf) -> Result<Library, String> {
    let session = Session::open(udid).await.map_err(|e| e.to_string())?;
    rollcopy_library::load(&session, &dir)
        .await
        .map_err(|e| e.to_string())
}

/// One open AFC connection, reopened after errors or a device change.
struct Conn {
    udid: String,
    fs: MediaFs,
}

/// The open connection to `udid`, opening one if needed.
async fn connect<'a>(
    conn: &'a mut Option<Conn>,
    udid: &str,
) -> Result<&'a mut MediaFs, DeviceError> {
    if !conn.as_ref().is_some_and(|c| c.udid == udid) {
        let fs = Session::open_media(udid).await?;
        *conn = Some(Conn {
            udid: udid.to_owned(),
            fs,
        });
    }
    match conn {
        Some(c) => Ok(&mut c.fs),
        None => Err(DeviceError::NotConnected),
    }
}

/// Hands queue commands (Pause, Cancel, …) to the queue at once and
/// passes the rest on. They used to wait in `serve_commands` behind a
/// thumbnail fetch, which on a stalled phone takes up to 45 s (review P1).
async fn route_commands(
    rx: async_channel::Receiver<Command>,
    transfers: QueueHandle,
    rest: async_channel::Sender<Command>,
) {
    while let Ok(cmd) = rx.recv().await {
        match cmd {
            Command::Queue(cmd) => transfers.send(cmd),
            other => {
                if rest.send(other).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn serve_commands(
    rx: async_channel::Receiver<Command>,
    tx: async_channel::Sender<Event>,
    paths: CachePaths,
    loads: Loader,
) {
    // Thumbnail queue, newest first; `queued` de-duplicates keys.
    let mut queue: VecDeque<(String, ThumbReq)> = VecDeque::new();
    let mut queued: HashSet<String> = HashSet::new();
    let mut conn: Option<Conn> = None;
    let (full_tx, full_rx) = async_channel::unbounded::<FullReq>();
    tokio::spawn(serve_full(full_rx, tx.clone()));

    loop {
        // Take everything that arrived; block only when idle.
        let mut incoming = Vec::new();
        if queue.is_empty() {
            match rx.recv().await {
                Ok(c) => incoming.push(c),
                Err(_) => return,
            }
        }
        while let Ok(c) = rx.try_recv() {
            incoming.push(c);
        }

        for cmd in incoming {
            match cmd {
                // Handled by `route_commands`.
                Command::Queue(_) => {}
                Command::Reload { udid } => {
                    // Thumbnails of the old list may be gone; the UI asks
                    // again for what is on screen.
                    queue.clear();
                    queued.clear();
                    let dir = paths.db(&udid);
                    loads.start(tx.clone(), udid, dir);
                }
                Command::Thumbs { udid, items } => {
                    for item in items.into_iter().rev() {
                        if queued.insert(item.key.clone()) {
                            queue.push_front((udid.clone(), item));
                        }
                    }
                }
                Command::FullImage {
                    udid,
                    key,
                    source,
                    dest,
                } => {
                    let _ = full_tx.try_send(FullReq {
                        udid,
                        key,
                        source,
                        dest,
                    });
                }
                Command::Open {
                    udid,
                    device_path,
                    name,
                    dir,
                } => {
                    // Own task and connection: a large video must not hold
                    // up thumbnails while it copies.
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        let mut own = None;
                        let ev = match open_file(&mut own, &udid, &device_path, &name, &dir).await {
                            Ok((app, hint)) => Event::Opened { name, app, hint },
                            Err(e) => Event::OpenFailed {
                                name,
                                error: e.to_string(),
                            },
                        };
                        let _ = tx.send(ev).await;
                    });
                }
            }
        }

        let Some((udid, req)) = queue.pop_front() else {
            continue;
        };
        queued.remove(&req.key);
        let ev = match fetch_thumb(&mut conn, &udid, &req).await {
            Ok(()) => Event::Thumb {
                key: req.key,
                path: req.veil.unwrap_or(req.dest),
            },
            Err(DeviceError::NotFound(_)) => Event::ThumbMissing { key: req.key },
            Err(e) if e.is_connection_problem() => {
                // Phone gone or locked out: drop the queue; the UI asks again
                // for whatever is on screen once the phone is back.
                conn = None;
                queue.clear();
                queued.clear();
                continue;
            }
            Err(_) => {
                conn = None;
                Event::ThumbMissing { key: req.key }
            }
        };
        let _ = tx.send(ev).await;
    }
}

async fn fetch_thumb(
    conn: &mut Option<Conn>,
    udid: &str,
    req: &ThumbReq,
) -> Result<(), DeviceError> {
    if !req.dest.exists() {
        let fs = connect(conn, udid).await?;
        if let Some(dir) = req.dest.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let part = part_path(&req.dest);
        fs.copy_to_local(&req.source, &part, |_| {}).await?;
        tokio::fs::rename(&part, &req.dest).await?;
    }
    if let Some(veil) = req.veil.clone()
        && !veil.exists()
    {
        let src = req.dest.clone();
        tokio::task::spawn_blocking(move || rollcopy_convert::veil_jpeg(&src, &veil))
            .await
            .map_err(|e| DeviceError::Other(e.to_string()))?
            .map_err(|e| DeviceError::Other(e.to_string()))?;
    }
    Ok(())
}

fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

struct FullReq {
    udid: String,
    key: String,
    source: String,
    dest: PathBuf,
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
async fn serve_full(rx: async_channel::Receiver<FullReq>, tx: async_channel::Sender<Event>) {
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

async fn open_file(
    conn: &mut Option<Conn>,
    udid: &str,
    device_path: &str,
    name: &str,
    dir: &Path,
) -> Result<(Option<String>, Option<String>), DeviceError> {
    // HEIC is shown as a JPG: many image viewers (Mint's Xviewer among
    // them) can't read HEIC at all.
    let is_heic = name
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"));
    let shown_name = if is_heic {
        format!("{}.jpg", name.rsplit_once('.').map_or(name, |(s, _)| s))
    } else {
        name.to_owned()
    };
    // Find out first whether anything can open it (no point copying a
    // large video otherwise), and whether it can likely play it.
    let file_name = shown_name.clone();
    let check = tokio::task::spawn_blocking(move || crate::players::check(&file_name))
        .await
        .map_err(|e| DeviceError::Other(e.to_string()))?;
    let (app, hint) = match check {
        crate::players::Check::NoApp { error } => return Err(DeviceError::Other(error)),
        crate::players::Check::Fine { app } => (app, None),
        crate::players::Check::MayNotPlay { app, hint } => (app, Some(hint)),
    };
    tokio::fs::create_dir_all(dir).await?;
    let dest = dir.join(name);
    let fs = connect(conn, udid).await?;
    let size = fs.stat(device_path).await?.size;
    let have = tokio::fs::metadata(&dest).await.map(|m| m.len()).ok();
    if have != Some(size) {
        let part = part_path(&dest);
        fs.copy_to_local(device_path, &part, |_| {}).await?;
        tokio::fs::rename(&part, &dest).await?;
    }
    let shown = if is_heic {
        let jpg = dir.join(&shown_name);
        if !tokio::fs::try_exists(&jpg).await.unwrap_or(false) {
            let (src, out) = (dest.clone(), part_path(&jpg));
            let converted = tokio::task::spawn_blocking(move || {
                rollcopy_convert::heic_to_jpeg(&src, &out, rollcopy_convert::DEFAULT_JPEG_QUALITY)
            })
            .await
            .map_err(|e| DeviceError::Other(e.to_string()))?;
            converted.map_err(|e| DeviceError::Other(e.to_string()))?;
            tokio::fs::rename(part_path(&jpg), &jpg).await?;
        }
        jpg
    } else {
        dest
    };
    let status = tokio::process::Command::new(crate::desktop::OPENER)
        .arg(crate::desktop::opener_arg(&shown))
        .status()
        .await?;
    if crate::desktop::OPENER_EXIT_CODE_MEANS_SOMETHING && !status.success() {
        return Err(DeviceError::Other(crate::players::xdg_open_error(
            name,
            status.code(),
        )));
    }
    Ok((app, hint))
}

#[cfg(test)]
mod tests {
    use super::CachePaths;
    use rollcopy_library::{Asset, MediaKind};
    use std::path::PathBuf;

    /// Review C3: two `IMG_0001.HEIC` in different DCIM folders, and the
    /// same item before and after an edit, never share an Open folder.
    /// Only thumbnails of current items (and their blurred copies) stay;
    /// a thumbnail being written stays too (review P7).
    #[test]
    fn prune_keeps_current_thumbnails() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = CachePaths {
            root: tmp.path().to_path_buf(),
            state: tmp.path().join("state"),
        };
        let mut a = Asset::new("DCIM/100APPLE", "IMG_0001.HEIC", MediaKind::Photo);
        a.edited_render = Some("/x/FullSizeRender.heic".into());
        a.edited_at = Some(2);
        let mut old_edit = a.clone();
        old_edit.edited_at = Some(1);
        let gone = Asset::new("DCIM/101APPLE", "IMG_0009.JPG", MediaKind::Photo);
        let keep_thumb = paths.thumb("u", &a);
        let keep_veil = paths.veil("u", &a);
        let stale = [paths.thumb("u", &old_edit), paths.thumb("u", &gone)];
        let busy = keep_thumb.with_extension("part");
        for f in stale.iter().chain([&keep_thumb, &keep_veil, &busy]) {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let keep: std::collections::HashSet<_> = [keep_thumb.clone(), keep_veil.clone()].into();
        assert_eq!(paths.prune_thumbs("u", &keep), 2);
        assert!(keep_thumb.exists() && keep_veil.exists() && busy.exists());
        assert!(stale.iter().all(|f| !f.exists()));
        // The emptied folder of the removed item is gone too.
        assert!(!stale[1].parent().unwrap().exists());
    }

    #[test]
    fn open_cache_is_per_item_and_edit() {
        let paths = CachePaths {
            root: PathBuf::from("/c"),
            state: PathBuf::from("/s"),
        };
        let a = Asset::new("DCIM/100APPLE", "IMG_0001.HEIC", MediaKind::Photo);
        let b = Asset::new("DCIM/101APPLE", "IMG_0001.HEIC", MediaKind::Photo);
        assert_eq!(
            paths.open_for("u", &a),
            PathBuf::from("/c/open/u/DCIM/100APPLE/IMG_0001.HEIC")
        );
        assert_ne!(paths.open_for("u", &a), paths.open_for("u", &b));
        // The phone's folder is split into parts, so no part keeps a `/`
        // (Explorer misreads one on Windows).
        let parts: Vec<_> = paths
            .open_for("u", &a)
            .iter()
            .map(|c| c.to_string_lossy().into_owned())
            .collect();
        assert!(parts.contains(&"100APPLE".to_owned()), "{parts:?}");
        assert!(
            !parts.iter().any(|p| p.len() > 1 && p.contains('/')),
            "{parts:?}"
        );

        let mut edited = a.clone();
        edited.edited_render = Some(
            "/PhotoData/Mutations/DCIM/100APPLE/IMG_0001/Adjustments/FullSizeRender.heic".into(),
        );
        edited.edited_at = Some(1_700_000_000);
        let mut edited_again = edited.clone();
        edited_again.edited_at = Some(1_700_000_500);
        assert_ne!(paths.open_for("u", &edited), paths.open_for("u", &a));
        assert_ne!(
            paths.open_for("u", &edited),
            paths.open_for("u", &edited_again)
        );
        // Everything stays under `open/`, which is cleared at start and quit.
        assert!(paths.open_for("u", &edited).starts_with(paths.open_dir()));
    }
}
