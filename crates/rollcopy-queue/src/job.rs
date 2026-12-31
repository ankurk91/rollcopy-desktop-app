//! One copy job: read → convert → verify → rename (PLAN §7).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rollcopy_device::{DeviceError, MediaRead};
use rollcopy_library::Asset;
use tempfile::TempPath;
use tokio::sync::mpsc::UnboundedSender;

use crate::layout::Settings;
use crate::queue::{JobId, JobState, QueueEvent, Stage};

/// Emit progress at most this often (audit PERF-04); the last byte count is
/// always sent.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) enum JobError {
    /// Phone gone, locked out, or the link dropped: pause, don't fail.
    Connection(String),
    /// Stopped on purpose (Cancel, or the app quitting): not a failure, so
    /// never retried or written to the failure history (review N4).
    Cancelled,
    Failed {
        stage: Stage,
        error: String,
    },
}

fn failed(stage: Stage, e: impl ToString) -> JobError {
    JobError::Failed {
        stage,
        error: e.to_string(),
    }
}

fn device(stage: Stage, e: DeviceError) -> JobError {
    if e.is_connection_problem() {
        JobError::Connection(e.to_string())
    } else {
        failed(stage, e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    Copy,
    HeicToJpg,
    VideoToMp4,
}

fn work_for(from: &str, to: &str) -> Work {
    match (from, to) {
        ("HEIC" | "HEIF", "JPG") => Work::HeicToJpg,
        ("MOV", "MP4") => Work::VideoToMp4,
        // Same bytes, at most a renamed extension (JPEG → JPG).
        _ => Work::Copy,
    }
}

pub(crate) struct JobSpec {
    pub id: JobId,
    pub asset: Asset,
    pub dest: PathBuf,
    /// Replace a file at `dest`. Otherwise the job fails rather than touch it.
    pub overwrite: bool,
    pub settings: Settings,
    pub staging_dir: PathBuf,
    /// Backstop for the first stat (see `queue::within`).
    pub device_timeout: std::time::Duration,
    /// Set when the job is cancelled; stops conversion work.
    pub cancel: rollcopy_convert::Cancel,
}

/// `<pid>-<n>`, unique across jobs, queues and Rollcopy processes.
fn unique_tag() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{n}", std::process::id())
}

/// A staging file name no other job uses: `<pid>-<n>.<ext>` (audit REL-03).
fn staging_path(dir: &Path, ext: &str) -> PathBuf {
    dir.join(format!("{}.{ext}", unique_tag()))
}

/// Folders this process has written `.part` files in.
static PART_DIRS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

fn note_part_dir(dir: &Path) {
    let mut dirs = PART_DIRS.lock().unwrap_or_else(|e| e.into_inner());
    if !dirs.iter().any(|d| d == dir) {
        dirs.push(dir.to_path_buf());
    }
}

/// Deletes this process's unfinished `.rollcopy-<pid>-…part` files, for
/// quitting (review C4). The process exits without running destructors,
/// so the jobs' own clean-up never happens then. Call after
/// `rollcopy_convert::shutdown` so no ffmpeg is still writing.
pub fn remove_own_parts() {
    let dirs = PART_DIRS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    remove_parts_of(&dirs, std::process::id());
}

/// Deletes `.rollcopy-<pid>-…part` files of process `pid` in `dirs`.
fn remove_parts_of(dirs: &[PathBuf], pid: u32) {
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            if orphan_pid(&e.file_name().to_string_lossy()) == Some(pid) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Deletes `.rollcopy-<pid>-…part` files in `dir` left by a Rollcopy that
/// crashed or was killed (audit REL-09). Files of a process that is still
/// running are kept. Each folder is checked once per session.
///
/// Only Linux can look a process up by its id (`/proc`). Elsewhere a file
/// nobody wrote to for [`ABANDONED_AFTER`] counts as left behind: a job
/// writes its `.part` until it's done (audit #5).
pub(crate) fn sweep_orphans(dir: &Path) {
    static SWEPT: FolderSet = FolderSet::new();
    if !SWEPT.first_time(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if let Some(pid) = orphan_pid(&name)
            && pid != std::process::id()
            && left_behind(pid, &e.path())
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The process id in a `.rollcopy-<pid>-<n>-<name>.part` file name.
fn orphan_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(".rollcopy-")?;
    if !name.ends_with(".part") {
        return None;
    }
    rest.split('-').next()?.parse().ok()
}

/// See [`sweep_orphans`].
const ABANDONED_AFTER: std::time::Duration = std::time::Duration::from_secs(3600);

fn left_behind(pid: u32, path: &Path) -> bool {
    if cfg!(target_os = "linux") {
        !Path::new(&format!("/proc/{pid}")).exists()
    } else {
        untouched_for(path, ABANDONED_AFTER)
    }
}

fn untouched_for(path: &Path, age: std::time::Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|e| e > age))
}

/// The temporary file a job writes next to its destination:
/// `.rollcopy-<pid>-<n>-<name>.part`. Never shared with another job, even one
/// with the same destination (audit REL-02).
pub(crate) fn part_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!(".rollcopy-{}-{name}.part", unique_tag()))
}

/// Runs a job. On success returns whether an existing file was replaced.
/// Temporary files are removed however the job ends, even when its task is
/// aborted; the destination is only touched by the final rename, so a failed
/// copy never damages an existing file.
pub(crate) async fn run(
    spec: &JobSpec,
    fs: &mut impl MediaRead,
    events: &UnboundedSender<QueueEvent>,
) -> Result<bool, JobError> {
    let plan = spec.asset.save_plan();
    let ext = plan.from_ext.to_ascii_lowercase();
    // Deleted on drop unless persisted; at quit by `remove_own_parts`.
    let part_file = part_path(&spec.dest);
    if let Some(dir) = part_file.parent() {
        note_part_dir(dir);
    }
    let part = TempPath::try_from_path(part_file).map_err(|e| failed(Stage::Write, e))?;
    let staging = TempPath::try_from_path(staging_path(&spec.staging_dir, &ext))
        .map_err(|e| failed(Stage::Write, e))?;
    run_inner(spec, fs, events, part, &staging).await
}

async fn run_inner(
    spec: &JobSpec,
    fs: &mut impl MediaRead,
    events: &UnboundedSender<QueueEvent>,
    part_guard: TempPath,
    staging: &Path,
) -> Result<bool, JobError> {
    let part: &Path = &part_guard;
    let id = spec.id;
    let state = |s: JobState| {
        let _ = events.send(QueueEvent::State { id, state: s });
    };
    let plan = spec.asset.save_plan();
    let work = work_for(&plan.from_ext, &plan.to_ext);

    // ---- read
    state(JobState::Reading);
    let total = crate::queue::within(spec.device_timeout, "stat", fs.stat(&plan.source))
        .await
        .map_err(|e| device(Stage::Read, e))?
        .size;
    if let Some(dir) = spec.dest.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| failed(Stage::Write, e))?;
        let dir = dir.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || sweep_orphans(&dir)).await;
    }
    tokio::fs::create_dir_all(&spec.staging_dir)
        .await
        .map_err(|e| failed(Stage::Write, e))?;

    let read_to = if work == Work::Copy { part } else { staging };
    let mut last = std::time::Instant::now();
    let copied = fs
        .copy_to_local(&plan.source, read_to, |done| {
            if last.elapsed() >= PROGRESS_EVERY || done == total {
                last = std::time::Instant::now();
                let _ = events.send(QueueEvent::Progress { id, done, total });
            }
        })
        .await
        .map_err(|e| match e {
            DeviceError::LocalIo(io) => failed(Stage::Write, io),
            other => device(Stage::Read, other),
        })?;
    if copied != total {
        return Err(failed(
            Stage::Verify,
            format!("read {copied} bytes, expected {total}"),
        ));
    }

    // ---- convert + verify
    match work {
        Work::Copy => {
            state(JobState::Verifying);
            let len = tokio::fs::metadata(part)
                .await
                .map_err(|e| failed(Stage::Verify, e))?
                .len();
            if len != total {
                return Err(failed(
                    Stage::Verify,
                    format!("wrote {len} bytes, expected {total}"),
                ));
            }
        }
        Work::HeicToJpg => {
            state(JobState::Converting);
            let (src, dst, q) = (
                staging.to_path_buf(),
                part.to_path_buf(),
                spec.settings.jpeg_quality,
            );
            let cancel = spec.cancel.clone();
            blocking(Stage::Convert, move || {
                rollcopy_convert::heic_to_jpeg_with(&src, &dst, q, &cancel)
            })
            .await?;
            state(JobState::Verifying);
            let dst = part.to_path_buf();
            blocking(Stage::Verify, move || rollcopy_convert::verify_jpeg(&dst)).await?;
        }
        Work::VideoToMp4 => {
            state(JobState::Converting);
            let (src, dst, mode) = (
                staging.to_path_buf(),
                part.to_path_buf(),
                spec.settings.video_mode,
            );
            let cancel = spec.cancel.clone();
            let source_info = blocking(Stage::Convert, move || {
                let info = rollcopy_convert::probe(&src)?;
                rollcopy_convert::to_mp4_with_info(&src, &dst, mode, &info, &cancel)?;
                Ok(info)
            })
            .await?;
            state(JobState::Verifying);
            let dst = part.to_path_buf();
            blocking(Stage::Verify, move || {
                rollcopy_convert::verify_mp4(&dst, source_info.duration_secs)
            })
            .await?;
        }
    }

    // ---- finish: capture date as modified time, then the atomic rename.
    if let Some(when) = spec.asset.captured {
        let t = SystemTime::from(when);
        let p = part.to_path_buf();
        blocking(Stage::Write, move || {
            std::fs::File::options()
                .write(true)
                .open(&p)
                .and_then(|f| f.set_modified(t))
                .map_err(rollcopy_convert::ConvertError::Io)
        })
        .await?;
    }
    let dest = spec.dest.clone();
    let overwrite = spec.overwrite;
    let cancel = spec.cancel.clone();
    tokio::task::spawn_blocking(move || {
        let existed = overwrite && dest.exists();
        let persisted = persist_unless_cancelled(part_guard, &dest, overwrite, &cancel)?;
        match persisted {
            Ok(()) => {
                sync_parent(&dest);
                Ok(existed)
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Err(failed(
                Stage::Write,
                "another file appeared at the destination; left it alone",
            )),
            Err(e) => Err(failed(Stage::Write, e.error)),
        }
    })
    .await
    .map_err(|e| failed(Stage::Write, e))?
}

/// The final rename, unless the job was cancelled meanwhile. Aborting the
/// job's task doesn't stop this blocking step, so without the check a job
/// shown as Cancelled could still put its file in place (review C5). A
/// cancelled job's temporary file is deleted as `part` drops.
fn persist_unless_cancelled(
    part: TempPath,
    dest: &Path,
    overwrite: bool,
    cancel: &rollcopy_convert::Cancel,
) -> Result<Result<(), tempfile::PathPersistError>, JobError> {
    if cancel.is_cancelled() {
        return Err(JobError::Cancelled);
    }
    Ok(persist_into(
        part,
        dest,
        overwrite,
        |p, d| p.persist_noclobber(d),
        |p, d| p.persist(d),
    ))
}

/// Moves the finished temporary file to `dest`.
///
/// Without `overwrite` this is atomic "rename unless something is there"
/// (renameat2 NOREPLACE, or link + unlink), so a file that appeared
/// meanwhile is kept. Some filesystems support neither: GVFS FUSE shares
/// opened in Files (`/run/user/…/gvfs/smb-share:…`), sshfs without hard
/// links, some exFAT/NAS FUSE drivers. There every copy used to fail, so
/// if nothing is at `dest` it falls back to a plain rename (audit NEW-01).
/// That isn't atomic, but the queue's reservation already keeps two
/// Rollcopy jobs off the same file. An existing file is never replaced.
///
/// The two steps are passed in so tests can stand in for a filesystem.
fn persist_into(
    part: TempPath,
    dest: &Path,
    overwrite: bool,
    noclobber: impl FnOnce(TempPath, &Path) -> Result<(), tempfile::PathPersistError>,
    replace: impl FnOnce(TempPath, &Path) -> Result<(), tempfile::PathPersistError>,
) -> Result<(), tempfile::PathPersistError> {
    if overwrite {
        return replace(part, dest);
    }
    match noclobber(part, dest) {
        Err(e) if no_atomic_rename(&e.error) => {
            match std::fs::symlink_metadata(dest) {
                Err(m) if m.kind() == std::io::ErrorKind::NotFound => {
                    note_fallback(dest);
                    replace(e.path, dest)
                }
                // Something is there (or can't be checked): leave it.
                Ok(_) => Err(tempfile::PathPersistError {
                    error: std::io::Error::from(std::io::ErrorKind::AlreadyExists),
                    path: e.path,
                }),
                Err(_) => Err(e),
            }
        }
        other => other,
    }
}

/// The filesystem can't do "rename unless something is there".
fn no_atomic_rename(e: &std::io::Error) -> bool {
    // Linux errno values: EPERM, EXDEV, ENOSYS, EOPNOTSUPP. On Windows the
    // same numbers are other errors; a wrong match there only leads to the
    // plain rename, which the caller does only when nothing is at `dest`.
    matches!(
        e.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
    ) || matches!(e.raw_os_error(), Some(1 | 18 | 38 | 95))
}

/// Logs the plain-rename fallback once per destination folder.
fn note_fallback(dest: &Path) {
    static NOTED: FolderSet = FolderSet::new();
    let Some(dir) = dest.parent() else {
        return;
    };
    if NOTED.first_time(dir) {
        eprintln!(
            "rollcopy: this filesystem can't rename without replacing; \
             using a plain rename for new files"
        );
    }
}

/// Makes a rename in `path`'s folder survive a power cut (audit REL-09).
fn sync_parent(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Runs conversion work on a blocking thread. A cancelled conversion is
/// [`JobError::Cancelled`], anything else a failure at `stage`.
async fn blocking<T: Send + 'static>(
    stage: Stage,
    f: impl FnOnce() -> Result<T, rollcopy_convert::ConvertError> + Send + 'static,
) -> Result<T, JobError> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(rollcopy_convert::ConvertError::Cancelled)) => Err(JobError::Cancelled),
        Ok(Err(e)) => Err(failed(stage, e)),
        Err(join) => Err(failed(stage, join)),
    }
}

/// Folders already handled this session, for "once per folder" work.
struct FolderSet(std::sync::Mutex<Option<std::collections::HashSet<PathBuf>>>);

impl FolderSet {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(None))
    }

    /// Whether `dir` is seen for the first time (and remembers it).
    fn first_time(&self, dir: &Path) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(std::collections::HashSet::new)
            .insert(dir.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    /// Cancelled just before the rename: nothing reaches the destination
    /// and the temporary file goes.
    #[test]
    fn cancelled_job_is_not_renamed_into_place() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join(".rollcopy-1-1-IMG_0001.JPG.part");
        let dest = dir.path().join("IMG_0001.JPG");
        std::fs::write(&part, b"photo").unwrap();
        let cancel = rollcopy_convert::Cancel::new();
        cancel.cancel();
        let r = super::persist_unless_cancelled(
            tempfile::TempPath::try_from_path(&part).unwrap(),
            &dest,
            false,
            &cancel,
        );
        assert!(matches!(r, Err(super::JobError::Cancelled)));
        assert!(!dest.exists() && !part.exists());
    }

    /// At quit only this process's unfinished files go; another running
    /// Rollcopy's and the user's own files stay.
    #[test]
    fn quitting_removes_only_own_parts() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join(".rollcopy-4242-7-IMG_0001.MP4.part");
        let other = dir.path().join(".rollcopy-4343-1-IMG_0002.MP4.part");
        let photo = dir.path().join("IMG_0003.JPG");
        for p in [&mine, &other, &photo] {
            std::fs::write(p, b"x").unwrap();
        }
        super::remove_parts_of(&[dir.path().to_path_buf()], 4242);
        assert!(!mine.exists());
        assert!(other.exists() && photo.exists());
    }

    use super::*;

    fn unsupported(part: TempPath) -> Result<(), tempfile::PathPersistError> {
        Err(tempfile::PathPersistError {
            error: std::io::Error::from(std::io::ErrorKind::Unsupported),
            path: part,
        })
    }

    /// A filesystem without RENAME_NOREPLACE or hard links (GVFS, sshfs).
    #[test]
    fn falls_back_to_a_plain_rename_when_nothing_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("IMG_0001.JPG");
        let part = dir.path().join(".rollcopy-1-1-IMG_0001.JPG.part");
        std::fs::write(&part, b"new").unwrap();
        persist_into(
            TempPath::try_from_path(&part).unwrap(),
            &dest,
            false,
            |p, _| unsupported(p),
            |p, d| p.persist(d),
        )
        .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert!(!part.exists());
    }

    #[test]
    fn fallback_never_touches_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("IMG_0001.JPG");
        let part = dir.path().join(".rollcopy-1-1-IMG_0001.JPG.part");
        std::fs::write(&dest, b"old").unwrap();
        std::fs::write(&part, b"new").unwrap();
        let err = persist_into(
            TempPath::try_from_path(&part).unwrap(),
            &dest,
            false,
            |p, _| unsupported(p),
            |p, d| p.persist(d),
        )
        .unwrap_err();
        assert_eq!(err.error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
        drop(err);
        // The temporary file is cleaned up with the error's TempPath.
        assert!(!part.exists());
    }

    #[test]
    fn work_kinds() {
        assert_eq!(work_for("HEIC", "JPG"), Work::HeicToJpg);
        assert_eq!(work_for("MOV", "MP4"), Work::VideoToMp4);
        assert_eq!(work_for("JPEG", "JPG"), Work::Copy);
        assert_eq!(work_for("PNG", "PNG"), Work::Copy);
        assert_eq!(work_for("MP4", "MP4"), Work::Copy);
    }

    #[test]
    fn staging_paths_are_unique() {
        let dir = Path::new("/staging");
        let a = staging_path(dir, "heic");
        let b = staging_path(dir, "heic");
        assert_ne!(a, b);
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(&format!("{}-", std::process::id())));
        assert!(name.ends_with(".heic"));
    }

    #[test]
    fn orphans_of_dead_processes_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        // A pid that can't be running (above the Linux maximum).
        let dead = dir.path().join(".rollcopy-99999999-1-IMG_1.JPG.part");
        let ours = part_path(&dir.path().join("IMG_2.JPG"));
        let photo = dir.path().join("IMG_3.JPG");
        let lookalike = dir.path().join(".rollcopy-notes.txt");
        for p in [&dead, &ours, &photo, &lookalike] {
            std::fs::write(p, b"x").unwrap();
        }
        // Not written to for two hours.
        let old = dir.path().join(".rollcopy-99999998-1-IMG_4.JPG.part");
        std::fs::write(&old, b"x").unwrap();
        let two_hours_ago = SystemTime::now() - std::time::Duration::from_secs(7200);
        let f = std::fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(two_hours_ago).unwrap();
        drop(f);
        sweep_orphans(dir.path());
        // Linux tells a dead pid (`/proc`); elsewhere only an old file goes.
        assert_eq!(dead.exists(), !cfg!(target_os = "linux"));
        assert!(!old.exists());
        assert!(ours.exists() && photo.exists() && lookalike.exists());
        assert_eq!(orphan_pid(".rollcopy-42-7-IMG_1.JPG.part"), Some(42));
        assert_eq!(orphan_pid("IMG_1.JPG.part"), None);
    }

    #[test]
    fn part_paths_are_hidden_unique_and_beside_the_destination() {
        let dest = Path::new("/d/IMG_1.JPG");
        let (a, b) = (part_path(dest), part_path(dest));
        assert_ne!(a, b);
        assert_eq!(a.parent(), dest.parent());
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".rollcopy-") && name.ends_with("-IMG_1.JPG.part"));
    }
}
