//! The transfer queue (PLAN §6 bottom panel, §7, §8): schedules copy jobs on
//! a tokio runtime, asks about conflicts, pauses on disconnects, retries
//! once, and records failures.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rollcopy_device::{DeviceError, MediaFs, MediaRead, Session};
use rollcopy_library::Asset;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::AbortHandle;

use crate::history::{FailureRecord, History};
use crate::job::{self, JobError, JobSpec};
use crate::layout::{ConflictPolicy, Settings, Target, output_name, resolve_dest};

pub type JobId = u64;

/// Automatic retries for a real per-file failure before it is left to the user.
const AUTO_RETRIES: u32 = 1;
/// After a read fails while the phone is still listed, try to reconnect this
/// often (audit REL-04).
const PROBE_EVERY: Duration = Duration::from_secs(2);

/// Runs a device call the queue waits on (opening a phone, a job's first
/// stat) with a backstop deadline; a timeout counts as the phone being
/// gone. The device layer has its own, shorter deadlines; this keeps a
/// stuck [`Opener`] or [`MediaRead`] from holding a worker or the
/// reconnect probe forever (audit NEW-02).
pub(crate) async fn within<T>(
    limit: Duration,
    what: &str,
    fut: impl Future<Output = Result<T, DeviceError>>,
) -> Result<T, DeviceError> {
    match tokio::time::timeout(limit, fut).await {
        Ok(r) => r,
        Err(_) => Err(DeviceError::Disconnected(format!(
            "{what} timed out after {} s",
            limit.as_secs_f32()
        ))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Read,
    Convert,
    Write,
    Verify,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Read => "read",
            Stage::Convert => "convert",
            Stage::Write => "write",
            Stage::Verify => "verify",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    Queued,
    Reading,
    Converting,
    Verifying,
    Done,
    /// Done, replacing a file that was already there.
    Overwritten,
    Skipped,
    /// Removed from the queue by the user before it finished.
    Cancelled,
    Failed {
        stage: Stage,
        error: String,
    },
    /// Waiting for the user to choose Skip or Overwrite.
    Conflict,
}

impl JobState {
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            JobState::Done
                | JobState::Overwritten
                | JobState::Skipped
                | JobState::Cancelled
                | JobState::Failed { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub enum QueueCommand {
    /// Queue these items from this phone. Recently Deleted items and items
    /// already queued are ignored.
    Add {
        udid: String,
        assets: Vec<Asset>,
    },
    /// Settings for jobs added from now on.
    SetSettings(Settings),
    /// Answer for a conflict; `apply_to_all` answers the rest the same way.
    Resolve {
        id: JobId,
        overwrite: bool,
        apply_to_all: bool,
    },
    Retry(JobId),
    RetryAllFailed,
    /// Stop a queued or running job; its temporary files are removed.
    Cancel(JobId),
    /// Cancel every job that hasn't finished.
    CancelAll,
    Pause,
    /// Continue after a pause of any kind. If the phone or disk still has a
    /// problem, the queue simply pauses again.
    Resume,
    /// The phone with this UDID is connected and trusted.
    DeviceReady(String),
    DeviceGone,
    /// Forget finished jobs (Done/Skipped/Overwritten/Cancelled).
    ClearFinished,
    /// The app is quitting (review N4): start nothing more, stop the running
    /// jobs (shown as Cancelled, never written to the failure history), then
    /// send on `done`. The app waits for that before removing this
    /// session's temporary files, so no job creates one afterwards.
    Shutdown {
        done: std::sync::mpsc::Sender<()>,
    },
}

#[derive(Debug, Clone)]
pub enum QueueEvent {
    Added {
        id: JobId,
        name: String,
        source: String,
        dest: PathBuf,
        /// Size of the original on the phone, if the library knows it.
        size: Option<u64>,
    },
    State {
        id: JobId,
        state: JobState,
    },
    Progress {
        id: JobId,
        done: u64,
        total: u64,
    },
    /// `Some(reason)`: paused; `None`: running again.
    Paused {
        reason: Option<String>,
    },
    /// A job's destination changed: the name it had was taken by the time it
    /// started, so it goes to `IMG_0057 (2).JPG` or similar instead.
    Retarget {
        id: JobId,
        dest: PathBuf,
    },
    /// The first unanswered conflict (PLAN §7.5 dialog).
    Conflict {
        id: JobId,
        name: String,
        dest: PathBuf,
        existing_size: u64,
        existing_modified: Option<SystemTime>,
        new_size: Option<u64>,
        /// Further queued items whose destination also exists.
        others: usize,
    },
    /// No conflict is waiting any more.
    ConflictCleared,
    /// Jobs were removed by `ClearFinished`.
    Cleared {
        ids: Vec<JobId>,
    },
}

#[derive(Clone)]
pub struct QueueHandle {
    tx: UnboundedSender<QueueCommand>,
}

impl QueueHandle {
    pub fn send(&self, cmd: QueueCommand) {
        let _ = self.tx.send(cmd);
    }
}

/// Opens a read-only connection to a phone's media. The real one goes through
/// usbmuxd; tests use a fake phone.
pub trait Opener: Send + Sync + 'static {
    type Media: MediaRead + 'static;
    fn open(&self, udid: &str) -> impl Future<Output = Result<Self::Media, DeviceError>> + Send;

    /// Backstop for each device call the queue waits on.
    fn timeout(&self) -> Duration {
        Duration::from_secs(45)
    }
}

/// Opens AFC on a USB-connected phone.
pub struct DeviceOpener;

impl Opener for DeviceOpener {
    type Media = MediaFs;
    async fn open(&self, udid: &str) -> Result<MediaFs, DeviceError> {
        Session::open_media(udid).await
    }
}

/// Starts the queue manager on the current tokio runtime.
pub fn spawn(
    settings: Settings,
    staging_dir: PathBuf,
    history: Option<History>,
    events: UnboundedSender<QueueEvent>,
) -> QueueHandle {
    spawn_with(DeviceOpener, settings, staging_dir, history, events)
}

/// [`spawn`] with another way to reach the phone.
pub fn spawn_with<O: Opener>(
    opener: O,
    settings: Settings,
    staging_dir: PathBuf,
    history: Option<History>,
    events: UnboundedSender<QueueEvent>,
) -> QueueHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let manager = Manager {
        opener: Arc::new(opener),
        reserved: HashMap::new(),
        probe: None,
        space_paused: None,
        settings,
        staging_dir,
        history,
        events,
        jobs: HashMap::new(),
        pending: VecDeque::new(),
        running: HashMap::new(),
        conflicts: VecDeque::new(),
        shown_conflict: None,
        conflict_default: None,
        pending_conflicts: None,
        conns: Vec::new(),
        user_paused: false,
        device_paused: None,
        ready_udid: None,
        next_id: 1,
        stopping: false,
    };
    tokio::spawn(manager.run(rx));
    QueueHandle { tx }
}

struct Job {
    udid: String,
    asset: Asset,
    dest: PathBuf,
    settings: Settings,
    state: JobState,
    attempts: u32,
    overwrite: bool,
}

struct Done<M> {
    id: JobId,
    result: Result<bool, JobError>,
    conn: Option<(String, M)>,
}

struct Manager<O: Opener> {
    opener: Arc<O>,
    /// Destinations of unfinished jobs, so two items never get the same file
    /// (audit REL-01/02).
    reserved: HashMap<PathBuf, JobId>,
    /// Reconnect attempts after a failed read (audit REL-04).
    probe: Option<AbortHandle>,
    /// Not enough free space (audit REL-06).
    space_paused: Option<String>,
    settings: Settings,
    staging_dir: PathBuf,
    history: Option<History>,
    events: UnboundedSender<QueueEvent>,
    jobs: HashMap<JobId, Job>,
    pending: VecDeque<JobId>,
    /// Running jobs: the task's handle, the flag that stops its conversion
    /// work (which runs on a blocking thread and can't be aborted), and the
    /// space it may still need.
    running: HashMap<JobId, Running>,
    conflicts: VecDeque<JobId>,
    shown_conflict: Option<JobId>,
    /// "Do this for all": answer for further conflicts until the queue idles.
    conflict_default: Option<bool>,
    /// Pending jobs found to hold an earlier copy, worked out once per run
    /// of conflicts for the "N more" count (review P2).
    pending_conflicts: Option<HashSet<JobId>>,
    /// Idle AFC connections, reused by the next job for the same phone.
    conns: Vec<(String, O::Media)>,
    user_paused: bool,
    device_paused: Option<String>,
    ready_udid: Option<String>,
    next_id: JobId,
    /// Set by [`QueueCommand::Shutdown`]: nothing more is started.
    stopping: bool,
}

impl<O: Opener> Manager<O> {
    async fn run(mut self, mut rx: UnboundedReceiver<QueueCommand>) {
        let (done_tx, mut done_rx) = mpsc::unbounded_channel::<Done<O::Media>>();
        let (probe_tx, mut probe_rx) = mpsc::unbounded_channel::<(String, O::Media)>();
        loop {
            self.dispatch(&done_tx);
            self.show_conflict();
            if self.idle() {
                self.conflict_default = None;
            }
            if self.device_paused.is_some() && self.probe.is_none() {
                self.start_probe(&probe_tx);
            }
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(cmd) => self.command(cmd),
                    None => return,
                },
                Some(done) = done_rx.recv() => self.finished(done),
                Some((udid, media)) = probe_rx.recv() => self.probe_succeeded(udid, media),
            }
        }
    }

    /// While the phone is listed but reads fail, keeps trying to open it, so
    /// the queue resumes without a re-plug (audit REL-04). Only runs when
    /// the paused jobs' phone is the ready one; otherwise `DeviceReady` will
    /// come when it's back.
    fn start_probe(&mut self, tx: &UnboundedSender<(String, O::Media)>) {
        let Some(udid) = self.ready_udid.clone() else {
            return;
        };
        let wanted = self
            .pending
            .front()
            .and_then(|id| self.jobs.get(id))
            .is_some_and(|j| j.udid == udid);
        if !wanted {
            return;
        }
        let (opener, tx) = (self.opener.clone(), tx.clone());
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(PROBE_EVERY).await;
                if let Ok(media) = within(opener.timeout(), "connect", opener.open(&udid)).await {
                    let _ = tx.send((udid, media));
                    return;
                }
            }
        });
        self.probe = Some(task.abort_handle());
    }

    fn stop_probe(&mut self) {
        if let Some(p) = self.probe.take() {
            p.abort();
        }
    }

    fn probe_succeeded(&mut self, udid: String, media: O::Media) {
        self.probe = None;
        if self.ready_udid.as_deref() != Some(&udid) {
            return;
        }
        self.conns.push((udid, media));
        if self.device_paused.take().is_some() {
            self.emit(QueueEvent::Paused {
                reason: self.pause_reason(),
            });
        }
    }

    fn emit(&self, ev: QueueEvent) {
        let _ = self.events.send(ev);
    }

    fn set_state(&mut self, id: JobId, state: JobState) {
        if let Some(j) = self.jobs.get_mut(&id) {
            j.state = state.clone();
            if state.is_finished() && self.reserved.get(&j.dest) == Some(&id) {
                self.reserved.remove(&j.dest);
            }
        }
        self.emit(QueueEvent::State { id, state });
    }

    fn idle(&self) -> bool {
        self.pending.is_empty() && self.running.is_empty() && self.conflicts.is_empty()
    }

    fn pause_reason(&self) -> Option<String> {
        self.device_paused
            .clone()
            .or_else(|| self.space_paused.clone())
            .or_else(|| self.user_paused.then(|| "Paused".to_owned()))
    }

    fn cancel(&mut self, id: JobId) {
        let Some(job) = self.jobs.get(&id) else {
            return;
        };
        if job.state.is_finished() {
            return;
        }
        // Stop ffmpeg / the HEIC encoder first, then drop the task, which
        // removes its temporary files (audit NEW-03).
        if let Some(r) = self.running.remove(&id) {
            r.cancel.cancel();
            r.abort.abort();
        }
        self.pending.retain(|p| *p != id);
        self.conflicts.retain(|c| *c != id);
        if self.shown_conflict == Some(id) {
            self.shown_conflict = None;
        }
        self.set_state(id, JobState::Cancelled);
    }

    fn command(&mut self, cmd: QueueCommand) {
        match cmd {
            QueueCommand::Add { udid, assets } => self.add(udid, assets),
            QueueCommand::SetSettings(s) => self.settings = s,
            QueueCommand::Resolve {
                id,
                overwrite,
                apply_to_all,
            } => {
                self.resolve(id, overwrite);
                if apply_to_all {
                    self.conflict_default = Some(overwrite);
                    while let Some(other) = self.conflicts.front().copied() {
                        self.resolve(other, overwrite);
                    }
                }
            }
            QueueCommand::Retry(id) => self.retry(id),
            QueueCommand::RetryAllFailed => {
                let failed: Vec<JobId> = self
                    .jobs
                    .iter()
                    .filter(|(_, j)| matches!(j.state, JobState::Failed { .. }))
                    .map(|(id, _)| *id)
                    .collect();
                let mut failed = failed;
                failed.sort_unstable();
                for id in failed {
                    self.retry(id);
                }
            }
            QueueCommand::Pause => {
                self.user_paused = true;
                self.emit(QueueEvent::Paused {
                    reason: self.pause_reason(),
                });
            }
            QueueCommand::Cancel(id) => self.cancel(id),
            QueueCommand::CancelAll => {
                let mut ids: Vec<JobId> = self
                    .jobs
                    .iter()
                    .filter(|(_, j)| !j.state.is_finished())
                    .map(|(id, _)| *id)
                    .collect();
                ids.sort_unstable();
                for id in ids {
                    self.cancel(id);
                }
            }
            QueueCommand::Resume => {
                self.user_paused = false;
                self.space_paused = None;
                if self.device_paused.take().is_some() {
                    // Start afresh: reconnect instead of reusing old links.
                    self.conns.clear();
                    self.stop_probe();
                }
                self.emit(QueueEvent::Paused {
                    reason: self.pause_reason(),
                });
            }
            QueueCommand::DeviceReady(udid) => {
                self.stop_probe();
                self.ready_udid = Some(udid);
                if self.device_paused.take().is_some() {
                    self.emit(QueueEvent::Paused {
                        reason: self.pause_reason(),
                    });
                }
            }
            QueueCommand::DeviceGone => {
                self.stop_probe();
                self.ready_udid = None;
                self.conns.clear();
            }
            QueueCommand::Shutdown { done } => {
                self.stopping = true;
                self.stop_probe();
                let mut running: Vec<JobId> = self.running.keys().copied().collect();
                running.sort_unstable();
                for id in running {
                    self.cancel(id);
                }
                self.pending.clear();
                let _ = done.send(());
            }
            QueueCommand::ClearFinished => {
                let ids: Vec<JobId> = self
                    .jobs
                    .iter()
                    .filter(|(_, j)| {
                        matches!(
                            j.state,
                            JobState::Done
                                | JobState::Overwritten
                                | JobState::Skipped
                                | JobState::Cancelled
                        )
                    })
                    .map(|(id, _)| *id)
                    .collect();
                for id in &ids {
                    self.jobs.remove(id);
                }
                self.emit(QueueEvent::Cleared { ids });
            }
        }
    }

    fn add(&mut self, udid: String, assets: Vec<Asset>) {
        // New items may conflict too; count again for the next conflict.
        self.pending_conflicts = None;
        let active: HashSet<String> = self
            .jobs
            .values()
            .filter(|j| !j.state.is_finished())
            .map(|j| j.asset.device_path())
            .collect();
        for asset in assets {
            if asset.trashed || active.contains(&asset.device_path()) {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            let reserved = &self.reserved;
            // The first name no other queued item has. No disk access here:
            // adding thousands of items to a network folder stalled the
            // queue (review P2). `dispatch` checks the folder when the job
            // starts and picks another name if needed.
            let base = crate::layout::dest_path(&self.settings, &asset);
            let dest = (1..)
                .map(|n| crate::layout::candidate(&base, n))
                .find(|p| !reserved.contains_key(p))
                .unwrap_or(base);
            self.reserved.insert(dest.clone(), id);
            let name = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| output_name(&asset));
            self.emit(QueueEvent::Added {
                id,
                name,
                source: asset.device_path(),
                dest: dest.clone(),
                size: asset.original_size,
            });
            self.jobs.insert(
                id,
                Job {
                    udid: udid.clone(),
                    asset,
                    dest,
                    settings: self.settings.clone(),
                    state: JobState::Queued,
                    attempts: 0,
                    overwrite: false,
                },
            );
            self.emit(QueueEvent::State {
                id,
                state: JobState::Queued,
            });
            self.pending.push_back(id);
        }
    }

    fn resolve(&mut self, id: JobId, overwrite: bool) {
        self.conflicts.retain(|c| *c != id);
        if self.shown_conflict == Some(id) {
            self.shown_conflict = None;
        }
        if overwrite {
            if let Some(j) = self.jobs.get_mut(&id) {
                j.overwrite = true;
            }
            self.set_state(id, JobState::Queued);
            self.pending.push_front(id);
        } else {
            self.set_state(id, JobState::Skipped);
        }
    }

    fn retry(&mut self, id: JobId) {
        let Some(j) = self.jobs.get_mut(&id) else {
            return;
        };
        if matches!(j.state, JobState::Failed { .. }) {
            j.attempts = 0;
            self.set_state(id, JobState::Queued);
            self.pending.push_back(id);
        }
    }

    /// Starts jobs while there is a free worker and nothing is paused.
    fn dispatch(&mut self, done_tx: &UnboundedSender<Done<O::Media>>) {
        // Jobs that run at once. Each holds one AFC connection and does its
        // own conversion, so this also caps ffmpeg processes (PLAN §7.6).
        let workers = self.settings.workers.clamp(1, crate::layout::MAX_WORKERS);
        while !self.stopping && self.running.len() < workers && self.pause_reason().is_none() {
            let Some(id) = self.pending.pop_front() else {
                break;
            };
            let Some(job) = self.jobs.get_mut(&id) else {
                continue;
            };
            if self.ready_udid.as_deref() != Some(job.udid.as_str()) {
                self.pending.push_front(id);
                self.device_paused = Some("Connect and unlock your iPhone to continue".into());
                self.emit(QueueEvent::Paused {
                    reason: self.pause_reason(),
                });
                break;
            }

            // Look again: files may have come or gone since the job was added.
            // Only this item's own earlier copy is a conflict (PLAN §7.5);
            // anything else there makes it pick the next free name.
            let reserved = &self.reserved;
            let target = match resolve_dest(&job.settings, &job.asset, |p| {
                reserved.get(p).is_some_and(|other| *other != id)
            }) {
                Ok(t) => t,
                Err(e) => {
                    // Not reachable or not a folder: retrying won't help.
                    self.record_failure(id, Stage::Write, e.to_string());
                    continue;
                }
            };
            if target.path() != job.dest {
                if self.reserved.get(&job.dest) == Some(&id) {
                    self.reserved.remove(&job.dest);
                }
                job.dest = target.path().to_path_buf();
                let _ = self.events.send(QueueEvent::Retarget {
                    id,
                    dest: job.dest.clone(),
                });
            }
            self.reserved.insert(job.dest.clone(), id);
            if matches!(target, Target::Free(_)) {
                job.overwrite = false;
            } else if !job.overwrite {
                let policy = match (self.conflict_default, job.settings.on_conflict) {
                    (Some(true), _) | (None, ConflictPolicy::Overwrite) => {
                        ConflictPolicy::Overwrite
                    }
                    (Some(false), _) | (None, ConflictPolicy::Skip) => ConflictPolicy::Skip,
                    (None, ConflictPolicy::Ask) => ConflictPolicy::Ask,
                };
                match policy {
                    ConflictPolicy::Overwrite => job.overwrite = true,
                    ConflictPolicy::Skip => {
                        self.set_state(id, JobState::Skipped);
                        continue;
                    }
                    ConflictPolicy::Ask => {
                        self.conflicts.push_back(id);
                        self.set_state(id, JobState::Conflict);
                        continue;
                    }
                }
            }

            // Enough room for this item, next to what the running ones
            // still need? (audit REL-06, review C7)
            let need = Need::of(&job.asset);
            let running: Vec<(&Path, Need)> = self
                .running
                .values()
                .map(|r| (r.dest.as_path(), r.need))
                .collect();
            match space_check(
                (&job.dest, &self.staging_dir),
                need,
                &running,
                crate::space::available,
                crate::space::device,
            ) {
                Space::Enough => {}
                // Fits once the running copies are done; dispatch runs
                // again when one finishes.
                Space::AfterRunning => {
                    self.pending.push_front(id);
                    break;
                }
                Space::Short(problem) => {
                    self.pending.push_front(id);
                    self.space_paused = Some(problem);
                    self.emit(QueueEvent::Paused {
                        reason: self.pause_reason(),
                    });
                    break;
                }
            }
            let dest = job.dest.clone();

            let cancel = rollcopy_convert::Cancel::new();
            let spec = JobSpec {
                cancel: cancel.clone(),
                id,
                asset: job.asset.clone(),
                dest: job.dest.clone(),
                overwrite: job.overwrite,
                settings: job.settings.clone(),
                staging_dir: self.staging_dir.clone(),
                device_timeout: self.opener.timeout(),
            };
            let udid = job.udid.clone();
            let conn = self
                .conns
                .iter()
                .position(|(u, _)| *u == udid)
                .map(|i| self.conns.swap_remove(i).1);
            let (events, done_tx) = (self.events.clone(), done_tx.clone());
            let opener = self.opener.clone();
            let task = tokio::spawn(async move {
                let mut fs = match conn {
                    Some(fs) => fs,
                    None => match within(opener.timeout(), "connect", opener.open(&udid)).await {
                        Ok(fs) => fs,
                        Err(e) => {
                            let result = Err(if e.is_connection_problem() {
                                JobError::Connection(e.to_string())
                            } else {
                                JobError::Failed {
                                    stage: Stage::Read,
                                    error: e.to_string(),
                                }
                            });
                            let _ = done_tx.send(Done {
                                id,
                                result,
                                conn: None,
                            });
                            return;
                        }
                    },
                };
                let result = job::run(&spec, &mut fs, &events).await;
                // Keep the connection only after a clean run.
                let conn = result.is_ok().then_some((udid, fs));
                let _ = done_tx.send(Done { id, result, conn });
            });
            self.running.insert(
                id,
                Running {
                    abort: task.abort_handle(),
                    cancel,
                    dest,
                    need,
                },
            );
        }
    }

    fn finished(&mut self, done: Done<O::Media>) {
        if self.running.remove(&done.id).is_none() {
            // Cancelled while it was finishing.
            return;
        }
        if let Some(conn) = done.conn {
            self.conns.push(conn);
        }
        let id = done.id;
        match done.result {
            Ok(replaced) => self.set_state(
                id,
                if replaced {
                    JobState::Overwritten
                } else {
                    JobState::Done
                },
            ),
            // Stopped on purpose; also when the app's quitting stopped its
            // conversion before the queue heard of it (review N4).
            Err(JobError::Cancelled) => self.set_state(id, JobState::Cancelled),
            Err(JobError::Connection(msg)) => {
                // Back to the front of the queue; resume when the phone is back.
                self.conns.clear();
                self.set_state(id, JobState::Queued);
                self.pending.push_front(id);
                if self.device_paused.is_none() {
                    self.device_paused = Some(format!(
                        "Reconnect and unlock your iPhone to continue ({msg})"
                    ));
                    self.emit(QueueEvent::Paused {
                        reason: self.pause_reason(),
                    });
                }
            }
            Err(JobError::Failed { stage, error }) => {
                let Some(job) = self.jobs.get_mut(&id) else {
                    return;
                };
                // A full disk fails every item the same way: pause instead,
                // and keep the item first in line (audit REL-06).
                if let Some(problem) = space_problem(&job.dest, &self.staging_dir, &job.asset) {
                    self.set_state(id, JobState::Queued);
                    self.pending.push_front(id);
                    self.space_paused = Some(problem);
                    self.emit(QueueEvent::Paused {
                        reason: self.pause_reason(),
                    });
                    return;
                }
                job.attempts += 1;
                if job.attempts <= AUTO_RETRIES {
                    self.set_state(id, JobState::Queued);
                    self.pending.push_back(id);
                    return;
                }
                self.record_failure(id, stage, error);
            }
        }
    }

    /// Saves the failure in the history and marks the job failed.
    fn record_failure(&mut self, id: JobId, stage: Stage, error: String) {
        let Some(job) = self.jobs.get(&id) else {
            return;
        };
        let record = FailureRecord {
            time: chrono::Local::now().to_rfc3339(),
            udid: job.udid.clone(),
            source: job.asset.save_plan().source,
            dest: job.dest.display().to_string(),
            stage: stage.as_str().to_owned(),
            error: error.clone(),
            retries: job.attempts.saturating_sub(1),
        };
        if let Some(h) = &self.history {
            let _ = h.record(&record);
        }
        self.set_state(id, JobState::Failed { stage, error });
    }

    /// Emits the first waiting conflict once, so the UI shows one dialog at a time.
    fn show_conflict(&mut self) {
        let front = self.conflicts.front().copied();
        if front == self.shown_conflict {
            return;
        }
        self.shown_conflict = front;
        let Some(id) = front else {
            self.pending_conflicts = None;
            self.emit(QueueEvent::ConflictCleared);
            return;
        };
        let Some(job) = self.jobs.get(&id) else {
            return;
        };
        let meta = std::fs::metadata(&job.dest).ok();
        // Checked on disk once per run of conflicts, not each time the
        // shown one changes (that stat'ed every pending job per answer).
        let (jobs, pending) = (&self.jobs, &self.pending);
        let found = self.pending_conflicts.get_or_insert_with(|| {
            pending
                .iter()
                .filter(|p| {
                    jobs.get(p).is_some_and(|j| {
                        !j.overwrite
                            && std::fs::metadata(&j.dest).is_ok_and(|m| {
                                crate::layout::holds_copy(
                                    &m,
                                    &j.asset,
                                    crate::space::precise_times(&j.dest),
                                )
                            })
                    })
                })
                .copied()
                .collect()
        });
        let others =
            self.conflicts.len() - 1 + self.pending.iter().filter(|p| found.contains(p)).count();
        self.emit(QueueEvent::Conflict {
            id,
            name: output_name(&job.asset),
            dest: job.dest.clone(),
            existing_size: meta.as_ref().map_or(0, |m| m.len()),
            existing_modified: meta.and_then(|m| m.modified().ok()),
            new_size: job.asset.original_size,
            others,
        });
    }
}

/// Space kept free on any disk Rollcopy writes to.
const SPACE_MARGIN: u64 = 64 * 1024 * 1024;

/// A running job (see `Manager::running`).
struct Running {
    abort: AbortHandle,
    cancel: rollcopy_convert::Cancel,
    dest: PathBuf,
    need: Need,
}

/// Bytes a job writes: next to its destination (the output, plus the
/// original's size again while converting) and in staging (the original,
/// when converting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Need {
    dest: u64,
    staging: u64,
}

impl Need {
    fn of(asset: &Asset) -> Self {
        let size = asset.original_size.unwrap_or(0);
        let converts = asset.save_plan().converts();
        Need {
            dest: size.saturating_mul(if converts { 2 } else { 1 }),
            staging: if converts { size } else { 0 },
        }
    }
}

#[derive(Debug, PartialEq)]
enum Space {
    Enough,
    /// Fits on its own, but not next to what running jobs may still write.
    AfterRunning,
    /// Doesn't fit even alone: pause with this message.
    Short(String),
}

/// One disk's share in [`space_check`].
struct Disk<'a> {
    dev: Option<u64>,
    dir: &'a Path,
    own: u64,
    theirs: u64,
    is_dest: bool,
}

/// Whether a job writing to `(dest, staging)` fits now. Staging and the
/// destination count against one budget when they're on the same disk, and
/// the running jobs' needs (`running`: their destinations; their staging
/// is the same `staging`) are set aside first (review C7). Those are
/// counted in full, though they're partly written already, so a job that
/// would only fit by that slack waits for them instead of pausing the
/// queue as "disk full". `available` and `device` are passed in for tests.
fn space_check(
    (dest, staging): (&Path, &Path),
    need: Need,
    running: &[(&Path, Need)],
    available: impl Fn(&Path) -> Option<u64>,
    device: impl Fn(&Path) -> Option<u64>,
) -> Space {
    let mut disks: Vec<Disk<'_>> = Vec::new();
    let mut add = |dir, own, theirs, is_dest| {
        let dev = device(dir);
        match disks.iter_mut().find(|d| dev.is_some() && d.dev == dev) {
            Some(d) => {
                d.own += own;
                d.theirs += theirs;
                d.is_dest |= is_dest;
            }
            None => disks.push(Disk {
                dev,
                dir,
                own,
                theirs,
                is_dest,
            }),
        }
    };
    add(dest, need.dest, 0, true);
    add(staging, need.staging, 0, false);
    for (d, n) in running {
        add(d, 0, n.dest, false);
        add(staging, 0, n.staging, false);
    }
    let mut wait = false;
    for d in disks {
        if d.own == 0 {
            continue;
        }
        let Some(free) = available(d.dir) else {
            continue;
        };
        let alone = d.own + SPACE_MARGIN;
        if free < alone {
            return Space::Short(if d.is_dest {
                format!(
                    "The destination disk is full. Free up {} or choose another folder, then Resume",
                    crate::space::human(alone)
                )
            } else {
                format!(
                    "Not enough space in Rollcopy's cache ({}). Free up {}, then Resume",
                    d.dir.display(),
                    crate::space::human(alone)
                )
            });
        }
        if free < alone + d.theirs {
            wait = true;
        }
    }
    if wait {
        Space::AfterRunning
    } else {
        Space::Enough
    }
}

/// Why `asset` can't be written now for lack of space, if so. The
/// destination needs room for the output plus its temporary file; staging
/// needs room for the original when converting.
fn space_problem(dest: &Path, staging: &Path, asset: &Asset) -> Option<String> {
    let size = asset.original_size.unwrap_or(0);
    let converts = asset.save_plan().converts();
    let dest_need = size.saturating_mul(if converts { 2 } else { 1 }) + SPACE_MARGIN;
    let short =
        |dir: &Path, need: u64| crate::space::available(dir).is_some_and(|free| free < need);
    if short(dest, dest_need) {
        return Some(format!(
            "The destination disk is full. Free up {} or choose another folder, then Resume",
            crate::space::human(dest_need)
        ));
    }
    if converts && short(staging, size + SPACE_MARGIN) {
        return Some(format!(
            "Not enough space in Rollcopy's cache ({}). Free up {}, then Resume",
            staging.display(),
            crate::space::human(size + SPACE_MARGIN)
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Need, SPACE_MARGIN, Space, space_check};
    use std::path::Path;

    const GB: u64 = 1_000_000_000;

    fn copy(bytes: u64) -> Need {
        Need {
            dest: bytes,
            staging: 0,
        }
    }

    /// Converting needs room at the destination and in staging; on one
    /// disk that's one budget (review C7).
    #[test]
    fn staging_and_destination_share_one_disk() {
        let need = Need {
            dest: 3 * GB,
            staging: 3 * GB / 2,
        };
        let dirs = (Path::new("/d"), Path::new("/s"));
        let free = |_: &Path| Some(4 * GB);
        let one_disk = space_check(dirs, need, &[], free, |_| Some(1));
        assert!(
            matches!(one_disk, Space::Short(ref m) if m.contains("destination")),
            "{one_disk:?}"
        );
        let two_disks = space_check(dirs, need, &[], free, |p| {
            Some(if p == Path::new("/d") { 1 } else { 2 })
        });
        assert_eq!(two_disks, Space::Enough);
    }

    /// Two big copies on one disk: the second waits for the first instead
    /// of both starting, and a real shortage still pauses (review C7).
    #[test]
    fn running_jobs_are_counted() {
        let dirs = (Path::new("/d/2026/11/videos"), Path::new("/s"));
        let running = [(Path::new("/d/2026/10/videos"), copy(3 * GB))];
        let check =
            |free: u64| space_check(dirs, copy(3 * GB), &running, |_| Some(free), |_| Some(1));
        assert_eq!(check(7 * GB), Space::Enough);
        assert_eq!(check(5 * GB), Space::AfterRunning);
        assert!(matches!(check(3 * GB + SPACE_MARGIN - 1), Space::Short(_)));
        // Nothing running: just the job's own need.
        assert_eq!(
            space_check(dirs, copy(3 * GB), &[], |_| Some(5 * GB), |_| Some(1)),
            Space::Enough
        );
    }
}
