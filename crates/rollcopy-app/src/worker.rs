//! Background thread that owns all device I/O (PLAN §4: never on the UI
//! thread). Runs the connection-guide watcher on a tokio runtime, loads the
//! library whenever a phone becomes ready, and serves thumbnail and "open"
//! requests from the UI. Everything is read-only towards the phone.

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;

use futures_lite::FutureExt as _;

use rollcopy_device::{DeviceError, MediaFs, Phase, Session};
use rollcopy_library::Library;
use rollcopy_queue::{History, QueueCommand, QueueEvent, QueueHandle, Settings};

mod full;
mod open;
mod paths;

use full::{FullReq, part_path, serve_full};
use open::open_file;
pub use paths::{CachePaths, phone_thumb_path};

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
    /// The phone thread, or one of its main tasks, stopped after a panic:
    /// nothing more comes from the phone until Rollcopy restarts.
    WorkerStopped,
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
            let stopped_tx = ev_tx.clone();
            let run = std::panic::catch_unwind(AssertUnwindSafe(|| {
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
                    if cfg!(debug_assertions) && std::env::var_os("ROLLCOPY_DEBUG_NOTIFY").is_some()
                    {
                        crate::notify::send(
                            "Rollcopy notification test",
                            "If you can read this, notifications work.",
                        );
                    }
                    tokio::spawn(crate::instance::serve(paths.state.clone(), ev_tx.clone()));
                    #[cfg(unix)]
                    start_tray(tray_rx, ev_tx.clone());
                    // Windows' tray lives on the UI thread (`tray::windows`).
                    #[cfg(windows)]
                    drop(tray_rx);
                    let queue = start_queue(&paths, ev_tx.clone());
                    let _ = queue_for_thread.set(queue.clone());
                    let loads = Loader::default();
                    let (rest_tx, rest_rx) = async_channel::unbounded();
                    spawn_watched(
                        "the command router",
                        route_commands(cmd_rx, queue.clone(), rest_tx),
                        ev_tx.clone(),
                    );
                    spawn_watched(
                        "the command server",
                        serve_commands(rest_rx, ev_tx.clone(), paths.clone(), loads.clone()),
                        ev_tx.clone(),
                    );
                    if crate::crash::debug_panic_in("task") {
                        spawn_watched(
                            "the test task",
                            async {
                                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                                panic!("{}", crate::crash::DEBUG_PANIC);
                            },
                            ev_tx.clone(),
                        );
                    }
                    if crate::crash::debug_panic_in("thread") {
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        panic!("{}", crate::crash::DEBUG_PANIC);
                    }
                    run_watch(ev_tx, paths, queue, loads).await;
                })
            }));
            if run.is_err() {
                crate::applog!("the phone thread stopped after a panic");
                let _ = stopped_tx.try_send(Event::WorkerStopped);
            }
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

/// Spawns one of the phone thread's main tasks; if it panics, the UI hears
/// [`Event::WorkerStopped`] instead of waiting for it forever.
fn spawn_watched(
    what: &'static str,
    task: impl Future<Output = ()> + Send + 'static,
    tx: async_channel::Sender<Event>,
) {
    tokio::spawn(async move {
        if AssertUnwindSafe(task).catch_unwind().await.is_err() {
            crate::applog!("{what} stopped after a panic");
            let _ = tx.send(Event::WorkerStopped).await;
        }
    });
}

/// Starts the tray icon; its clicks and menu choices go to the UI as
/// [`Event::Tray`].
#[cfg(unix)]
fn start_tray(
    updates: async_channel::Receiver<crate::tray::TrayState>,
    tx: async_channel::Sender<Event>,
) {
    tokio::spawn(async move {
        let ok = crate::tray::run(updates, tx.clone()).await;
        let _ = tx.send(Event::TrayAvailable(ok)).await;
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
                return;
            }
        }
        // The queue only ends at quit; before that, it panicked.
        if !crate::crash::quitting() {
            crate::applog!("the copy queue stopped after a panic");
            let _ = tx.send(Event::WorkerStopped).await;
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
            // A panic here would leave the library loading forever.
            let result = AssertUnwindSafe(load_library(&udid, dir))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Err("reading the library stopped unexpectedly".into()));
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
