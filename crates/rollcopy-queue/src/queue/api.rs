//! What the queue takes and reports: commands, events and job states.

use std::path::PathBuf;
use std::time::SystemTime;

use rollcopy_library::Asset;
use tokio::sync::mpsc::UnboundedSender;

use crate::layout::Settings;

pub type JobId = u64;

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
    /// Not copied: the file on the phone is empty because its original is
    /// only in iCloud ("Optimize iPhone Storage"). No file was written.
    /// Retry works once the phone has downloaded it.
    OnlyInIcloud,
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
                | JobState::OnlyInIcloud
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
    /// Retries every failed job and every one whose original was only in
    /// iCloud.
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
    pub(super) tx: UnboundedSender<QueueCommand>,
}

impl QueueHandle {
    pub fn send(&self, cmd: QueueCommand) {
        let _ = self.tx.send(cmd);
    }
}
