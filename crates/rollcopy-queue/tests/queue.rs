//! Queue behaviour against a fake phone (no device needed).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chrono::{TimeZone, Utc};
use rollcopy_device::{DeviceError, EntryKind, MediaRead, Stat};
use rollcopy_library::{Asset, MediaKind};
use rollcopy_queue::{
    ConflictPolicy, JobId, JobState, Layout, Opener, QueueCommand, QueueEvent, QueueHandle,
    Settings, Stage,
};
use tokio::sync::mpsc;

const UDID: &str = "00000000-0000000000000000";

/// A phone holding files in memory. Read-only, like the real thing.
#[derive(Clone, Default)]
struct FakePhone {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// Reads that fail as if the cable dropped, while the phone stays listed.
    fail_reads: Arc<Mutex<usize>>,
    /// Reads hang (a wedged phone).
    hang: Arc<AtomicBool>,
    /// Connecting hangs (stuck in the lockdown handshake).
    hang_open: Arc<AtomicBool>,
    /// Stat hangs.
    hang_stat: Arc<AtomicBool>,
    /// Reads in progress now, and the most seen at once.
    reading: Arc<AtomicUsize>,
    most_reading: Arc<AtomicUsize>,
}

impl FakePhone {
    fn with(files: &[(&str, &[u8])]) -> Self {
        let p = Self::default();
        for (path, data) in files {
            p.files
                .lock()
                .unwrap()
                .insert((*path).to_owned(), data.to_vec());
        }
        p
    }
}

struct FakeMedia(FakePhone);

impl MediaRead for FakeMedia {
    async fn stat(&mut self, path: &str) -> Result<Stat, DeviceError> {
        if self.0.hang_stat.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let files = self.0.files.lock().unwrap();
        let data = files
            .get(path)
            .ok_or_else(|| DeviceError::NotFound(path.to_owned()))?;
        Ok(Stat {
            kind: EntryKind::File,
            size: data.len() as u64,
            modified: SystemTime::UNIX_EPOCH,
        })
    }

    async fn copy_to_local(
        &mut self,
        path: &str,
        dest: &Path,
        mut progress: impl FnMut(u64) + Send,
    ) -> Result<u64, DeviceError> {
        let data = self
            .0
            .files
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| DeviceError::NotFound(path.to_owned()))?;
        {
            let mut fails = self.0.fail_reads.lock().unwrap();
            if *fails > 0 {
                *fails -= 1;
                return Err(DeviceError::Disconnected("cable wiggled".into()));
            }
        }
        if self.0.hang.load(Ordering::SeqCst) {
            // Partly written, then nothing.
            tokio::fs::write(dest, b"half").await?;
            std::future::pending::<()>().await;
        }
        // Slow enough that jobs overlap.
        let now = self.0.reading.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.most_reading.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.0.reading.fetch_sub(1, Ordering::SeqCst);
        tokio::fs::write(dest, &data).await?;
        progress(data.len() as u64);
        Ok(data.len() as u64)
    }
}

impl Opener for FakePhone {
    type Media = FakeMedia;
    async fn open(&self, _udid: &str) -> Result<FakeMedia, DeviceError> {
        if self.hang_open.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(FakeMedia(self.clone()))
    }

    /// Short, so hung calls are given up on quickly in tests.
    fn timeout(&self) -> Duration {
        Duration::from_millis(500)
    }
}

fn photo(dir: &str, name: &str, secs: i64) -> Asset {
    let mut a = Asset::new(dir, name, MediaKind::Photo);
    a.captured = Some(Utc.timestamp_opt(secs, 0).unwrap());
    a
}

struct Harness {
    queue: QueueHandle,
    events: mpsc::UnboundedReceiver<QueueEvent>,
    _staging: tempfile::TempDir,
}

impl Harness {
    fn start(phone: FakePhone, settings: Settings) -> Self {
        let staging = tempfile::tempdir().unwrap();
        let (tx, events) = mpsc::unbounded_channel();
        let queue =
            rollcopy_queue::spawn_with(phone, settings, staging.path().to_path_buf(), None, tx);
        queue.send(QueueCommand::DeviceReady(UDID.to_owned()));
        Self {
            queue,
            events,
            _staging: staging,
        }
    }

    fn add(&self, assets: Vec<Asset>) {
        self.queue.send(QueueCommand::Add {
            udid: UDID.to_owned(),
            assets,
        });
    }

    /// Waits until `n` jobs have finished; returns their final states and
    /// destinations.
    async fn finish(&mut self, n: usize) -> HashMap<JobId, (JobState, PathBuf)> {
        let mut dests = HashMap::new();
        let mut done = HashMap::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while done.len() < n {
                match self.events.recv().await.expect("queue stopped") {
                    QueueEvent::Added { id, dest, .. } | QueueEvent::Retarget { id, dest } => {
                        dests.insert(id, dest);
                    }
                    QueueEvent::State { id, state } if state.is_finished() => {
                        // A retried job was added in an earlier call.
                        let dest = dests.get(&id).cloned().unwrap_or_default();
                        done.insert(id, (state, dest));
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("jobs didn't finish");
        done
    }
}

/// "Copy at once": no more files are read at the same time than asked for,
/// and the limit is reached with enough work queued.
#[tokio::test]
async fn copies_as_many_files_at_once_as_set() {
    for workers in [1, 3, 4] {
        let dest = tempfile::tempdir().unwrap();
        let mut s = Settings::new(dest.path().to_path_buf());
        s.layout = Layout::Flat;
        s.workers = workers;
        let names: Vec<String> = (1..=8).map(|i| format!("IMG_000{i}.JPG")).collect();
        let paths: Vec<String> = names
            .iter()
            .map(|n| format!("/DCIM/100APPLE/{n}"))
            .collect();
        let files: Vec<(&str, &[u8])> = paths.iter().map(|p| (p.as_str(), &b"x"[..])).collect();
        let phone = FakePhone::with(&files);
        let most = phone.most_reading.clone();
        let mut h = Harness::start(phone, s);
        h.add(
            names
                .iter()
                .zip(0..)
                .map(|(n, i)| photo("DCIM/100APPLE", n, 1_700_000_000 + i * 100))
                .collect(),
        );
        let done = h.finish(8).await;
        assert!(done.values().all(|(s, _)| *s == JobState::Done), "{done:?}");
        assert_eq!(most.load(Ordering::SeqCst), workers);
    }
}

/// Audit REL-01/02: `DCIM/100APPLE/IMG_0057.JPG` and `DCIM/110APPLE/IMG_0057.JPG`,
/// taken the same month, copied together.
#[tokio::test]
async fn same_name_photos_are_both_copied() {
    for layout in [Layout::ByDate, Layout::Flat] {
        let dest = tempfile::tempdir().unwrap();
        let phone = FakePhone::with(&[
            ("/DCIM/100APPLE/IMG_0057.JPG", b"first photo"),
            ("/DCIM/110APPLE/IMG_0057.JPG", b"second photo"),
        ]);
        let mut s = Settings::new(dest.path().to_path_buf());
        s.layout = layout;
        s.on_conflict = ConflictPolicy::Overwrite;
        let mut h = Harness::start(phone, s);
        h.add(vec![
            photo("DCIM/100APPLE", "IMG_0057.JPG", 1_700_000_000),
            photo("DCIM/110APPLE", "IMG_0057.JPG", 1_700_500_000),
        ]);
        let done = h.finish(2).await;
        let mut contents: Vec<Vec<u8>> = done
            .values()
            .map(|(state, path)| {
                assert_eq!(*state, JobState::Done, "{layout:?}");
                std::fs::read(path).unwrap()
            })
            .collect();
        contents.sort();
        assert_eq!(
            contents,
            vec![b"first photo".to_vec(), b"second photo".to_vec()],
            "{layout:?}"
        );
        let paths: Vec<_> = done.values().map(|(_, p)| p.clone()).collect();
        assert_ne!(paths[0], paths[1]);
        // No temporary files left behind.
        let leftovers = walk(dest.path())
            .into_iter()
            .filter(|p| p.to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(leftovers, 0);
    }
}

/// A file where a year folder should be (or an unreachable share) fails
/// that item at once instead of hanging the queue; other items still copy.
#[tokio::test]
async fn unusable_destination_folder_fails_the_item() {
    let dest = tempfile::tempdir().unwrap();
    let s = Settings::new(dest.path().to_path_buf());
    // 1_700_000_000 is November 2023; 1_600_000_000 is September 2020.
    std::fs::write(dest.path().join("2023"), b"not a folder").unwrap();
    let phone = FakePhone::with(&[
        ("/DCIM/100APPLE/IMG_0001.JPG", b"blocked"),
        ("/DCIM/100APPLE/IMG_0002.JPG", b"fine"),
    ]);
    let mut h = Harness::start(phone, s);
    h.add(vec![
        photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000),
        photo("DCIM/100APPLE", "IMG_0002.JPG", 1_600_000_000),
    ]);
    let done = h.finish(2).await;
    let (failed, ok): (Vec<_>, Vec<_>) = done
        .into_values()
        .partition(|(state, _)| matches!(state, JobState::Failed { .. }));
    assert_eq!((failed.len(), ok.len()), (1, 1), "{failed:?} {ok:?}");
    let JobState::Failed { stage, error } = &failed[0].0 else {
        unreachable!()
    };
    assert_eq!(*stage, Stage::Write);
    // Windows reports the path as free; making the folder then fails
    // with its own message.
    if !cfg!(windows) {
        assert!(error.contains("can't use the folder"), "{error}");
    }
    assert_eq!(ok[0].0, JobState::Done);
    assert_eq!(std::fs::read(&ok[0].1).unwrap(), b"fine");
}

/// A file from another tool at the target path survives every policy.
#[tokio::test]
async fn foreign_file_is_never_overwritten() {
    for policy in [
        ConflictPolicy::Overwrite,
        ConflictPolicy::Skip,
        ConflictPolicy::Ask,
    ] {
        let dest = tempfile::tempdir().unwrap();
        let mut s = Settings::new(dest.path().to_path_buf());
        s.layout = Layout::Flat;
        s.on_conflict = policy;
        std::fs::write(dest.path().join("IMG_0057.JPG"), b"not from this phone").unwrap();
        let phone = FakePhone::with(&[("/DCIM/100APPLE/IMG_0057.JPG", b"phone photo")]);
        let mut h = Harness::start(phone, s);
        h.add(vec![photo("DCIM/100APPLE", "IMG_0057.JPG", 1_700_000_000)]);
        let done = h.finish(1).await;
        let (state, path) = done.into_values().next().unwrap();
        assert_eq!(state, JobState::Done, "{policy:?}");
        assert_eq!(path, dest.path().join("IMG_0057 (2).JPG"));
        assert_eq!(std::fs::read(&path).unwrap(), b"phone photo");
        assert_eq!(
            std::fs::read(dest.path().join("IMG_0057.JPG")).unwrap(),
            b"not from this phone"
        );
    }
}

/// "Optimize iPhone Storage": the camera folder holds a 0-byte file where
/// the original moved to iCloud. It's never saved as an empty "copy"; the
/// item ends as Only in iCloud, and Retry copies it once the phone has the
/// original again.
#[tokio::test]
async fn original_only_in_icloud_is_never_saved_empty() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[
        ("/DCIM/100APPLE/IMG_0001.JPG", b""),
        ("/DCIM/100APPLE/IMG_0002.JPG", b"here"),
    ]);
    let mut h = Harness::start(phone.clone(), s);
    h.add(vec![
        photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000),
        photo("DCIM/100APPLE", "IMG_0002.JPG", 1_700_000_100),
    ]);
    let done = h.finish(2).await;
    let by_name = |name: &str| {
        done.values()
            .find(|(_, p)| p.file_name().unwrap() == name)
            .map(|(s, _)| s.clone())
            .unwrap()
    };
    assert_eq!(by_name("IMG_0001.JPG"), JobState::OnlyInIcloud);
    assert_eq!(by_name("IMG_0002.JPG"), JobState::Done);
    // Nothing written for it, not even a temporary file.
    assert_eq!(walk(dest.path()), vec![dest.path().join("IMG_0002.JPG")]);

    // The phone downloads the original; Retry copies it.
    phone
        .files
        .lock()
        .unwrap()
        .insert("/DCIM/100APPLE/IMG_0001.JPG".into(), b"original".to_vec());
    let id = *done
        .iter()
        .find(|(_, (s, _))| *s == JobState::OnlyInIcloud)
        .unwrap()
        .0;
    h.queue.send(QueueCommand::Retry(id));
    let (state, _) = h.finish(1).await.into_values().next().unwrap();
    assert_eq!(state, JobState::Done);
    assert_eq!(
        std::fs::read(dest.path().join("IMG_0001.JPG")).unwrap(),
        b"original"
    );
}

/// An empty "copy" saved by an older Rollcopy (same name, the item's time)
/// doesn't count as copied: it's replaced in place without asking, while
/// an empty file with another time is someone else's and left alone.
#[tokio::test]
async fn empty_earlier_copy_is_replaced_without_asking() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    s.on_conflict = ConflictPolicy::Ask;
    let a = photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000);
    let b = photo("DCIM/100APPLE", "IMG_0002.JPG", 1_700_000_000);
    let empty = |name: &str, secs: u64| {
        let f = std::fs::File::create(dest.path().join(name)).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    };
    empty("IMG_0001.JPG", 1_700_000_000);
    empty("IMG_0002.JPG", 1_600_000_000);
    assert_eq!(rollcopy_queue::find_copy(&s, &a), None);

    let phone = FakePhone::with(&[
        ("/DCIM/100APPLE/IMG_0001.JPG", b"one"),
        ("/DCIM/100APPLE/IMG_0002.JPG", b"two"),
    ]);
    let mut h = Harness::start(phone, s);
    h.add(vec![a, b]);
    let done = h.finish(2).await;
    let mut got: Vec<(String, JobState)> = done
        .values()
        .map(|(s, p)| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                s.clone(),
            )
        })
        .collect();
    got.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(
        got,
        [
            ("IMG_0001.JPG".to_owned(), JobState::Overwritten),
            ("IMG_0002 (2).JPG".to_owned(), JobState::Done),
        ]
    );
    assert_eq!(
        std::fs::read(dest.path().join("IMG_0001.JPG")).unwrap(),
        b"one"
    );
    assert_eq!(
        std::fs::read(dest.path().join("IMG_0002.JPG")).unwrap(),
        b""
    );
}

/// Copying the same item again is a real conflict: Skip keeps it,
/// Overwrite replaces it in place.
#[tokio::test]
async fn recopy_follows_the_conflict_policy() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    s.on_conflict = ConflictPolicy::Skip;
    let phone = FakePhone::with(&[("/DCIM/100APPLE/IMG_0057.JPG", b"v1")]);
    let mut h = Harness::start(phone.clone(), s.clone());
    let a = photo("DCIM/100APPLE", "IMG_0057.JPG", 1_700_000_000);
    h.add(vec![a.clone()]);
    assert_eq!(
        h.finish(1).await.into_values().next().unwrap().0,
        JobState::Done
    );

    h.add(vec![a.clone()]);
    let (state, path) = h.finish(1).await.into_values().next().unwrap();
    assert_eq!(state, JobState::Skipped);
    assert_eq!(path, dest.path().join("IMG_0057.JPG"));

    phone
        .files
        .lock()
        .unwrap()
        .insert("/DCIM/100APPLE/IMG_0057.JPG".into(), b"v2".to_vec());
    s.on_conflict = ConflictPolicy::Overwrite;
    h.queue.send(QueueCommand::SetSettings(s));
    h.add(vec![a]);
    let (state, path) = h.finish(1).await.into_values().next().unwrap();
    assert_eq!(state, JobState::Overwritten);
    assert_eq!(path, dest.path().join("IMG_0057.JPG"));
    assert_eq!(std::fs::read(&path).unwrap(), b"v2");
    assert!(!dest.path().join("IMG_0057 (2).JPG").exists());
}

/// Audit REL-04: a read fails while the phone stays listed. The queue
/// pauses, reconnects on its own and finishes, with no new `DeviceReady`.
#[tokio::test]
async fn resumes_after_a_dropped_read_without_a_replug() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[("/DCIM/100APPLE/IMG_0001.JPG", b"photo")]);
    *phone.fail_reads.lock().unwrap() = 1;
    let mut h = Harness::start(phone, s);
    h.add(vec![photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000)]);

    let mut paused = false;
    let mut finished = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        while finished.is_none() {
            match h.events.recv().await.unwrap() {
                QueueEvent::Paused { reason: Some(_) } => paused = true,
                QueueEvent::State { state, .. } if state.is_finished() => finished = Some(state),
                _ => {}
            }
        }
    })
    .await
    .expect("queue stayed paused");
    assert!(paused);
    assert_eq!(finished, Some(JobState::Done));
    assert_eq!(
        std::fs::read(dest.path().join("IMG_0001.JPG")).unwrap(),
        b"photo"
    );
}

/// Audit REL-05: a running job can be cancelled; its temp file goes away.
#[tokio::test]
async fn cancel_stops_a_hung_job_and_cleans_up() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[
        ("/DCIM/100APPLE/IMG_0001.JPG", b"one"),
        ("/DCIM/100APPLE/IMG_0002.JPG", b"two"),
        ("/DCIM/100APPLE/IMG_0003.JPG", b"three"),
    ]);
    phone.hang.store(true, Ordering::SeqCst);
    let mut h = Harness::start(phone, s);
    h.add(vec![
        photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000),
        photo("DCIM/100APPLE", "IMG_0002.JPG", 1_700_000_100),
        photo("DCIM/100APPLE", "IMG_0003.JPG", 1_700_000_200),
    ]);
    // Wait until both workers are stuck mid-read.
    let parts = |d: &Path| {
        walk(d)
            .iter()
            .filter(|p| p.to_string_lossy().ends_with(".part"))
            .count()
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while parts(dest.path()) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("jobs never started");

    h.queue.send(QueueCommand::CancelAll);
    let done = h.finish(3).await;
    assert!(
        done.values().all(|(s, _)| *s == JobState::Cancelled),
        "{done:?}"
    );
    // Temp files go with the cancelled tasks.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(walk(dest.path()), Vec::<PathBuf>::new());
}

/// Cancelling everything while paused ends the pause: nothing is left to
/// resume, and the next copy starts at once.
#[tokio::test]
async fn cancel_all_ends_a_pause() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[
        ("/DCIM/100APPLE/IMG_0001.JPG", b"one"),
        ("/DCIM/100APPLE/IMG_0002.JPG", b"two"),
    ]);
    let mut h = Harness::start(phone, s);
    h.queue.send(QueueCommand::Pause);
    h.add(vec![photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000)]);
    h.queue.send(QueueCommand::CancelAll);
    let mut paused = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match h.events.recv().await.expect("queue stopped") {
                QueueEvent::Paused { reason } => {
                    let now_paused = reason.is_some();
                    if paused == Some(true) && !now_paused {
                        break;
                    }
                    paused = Some(now_paused);
                }
                QueueEvent::State { state, .. } if state.is_finished() => {
                    assert_eq!(state, JobState::Cancelled);
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the pause never ended");

    // Not paused any more: a new copy runs without a Resume.
    h.add(vec![photo("DCIM/100APPLE", "IMG_0002.JPG", 1_700_000_100)]);
    let done = h.finish(1).await;
    assert!(done.values().all(|(s, _)| *s == JobState::Done), "{done:?}");
}

/// Review N4: quitting stops the queue. Nothing more starts, the running
/// jobs end as Cancelled with no failure record, and no temporary file is
/// left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_stops_the_queue_without_recording_failures() {
    let dest = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let db = state.path().join("history.db");
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[
        ("/DCIM/100APPLE/IMG_0001.JPG", b"one"),
        ("/DCIM/100APPLE/IMG_0002.JPG", b"two"),
        ("/DCIM/100APPLE/IMG_0003.JPG", b"three"),
    ]);
    phone.hang.store(true, Ordering::SeqCst);
    let history = rollcopy_queue::History::open(&db).unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let queue =
        rollcopy_queue::spawn_with(phone, s, staging.path().to_path_buf(), Some(history), tx);
    queue.send(QueueCommand::DeviceReady(UDID.to_owned()));
    queue.send(QueueCommand::Add {
        udid: UDID.to_owned(),
        assets: vec![
            photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000),
            photo("DCIM/100APPLE", "IMG_0002.JPG", 1_700_000_100),
            photo("DCIM/100APPLE", "IMG_0003.JPG", 1_700_000_200),
        ],
    });
    // Both workers stuck mid-read; the third item waits for a free one.
    let parts = |d: &Path| {
        walk(d)
            .iter()
            .filter(|p| p.to_string_lossy().ends_with(".part"))
            .count()
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while parts(dest.path()) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("jobs never started");

    let (done, stopped) = std::sync::mpsc::channel();
    queue.send(QueueCommand::Shutdown { done });
    tokio::task::spawn_blocking(move || stopped.recv_timeout(Duration::from_secs(2)))
        .await
        .unwrap()
        .expect("the queue didn't acknowledge the shutdown");
    // Stopping the two jobs frees both workers: the third must still not
    // start. Wait long enough that it would have.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let (mut started, mut finished) = (HashSet::new(), HashMap::new());
    while let Ok(ev) = events.try_recv() {
        if let QueueEvent::State { id, state } = ev {
            if state == JobState::Reading {
                started.insert(id);
            }
            if state.is_finished() {
                finished.insert(id, state);
            }
        }
    }
    assert_eq!(started.len(), 2, "a job started after the shutdown");
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert!(
        finished.values().all(|s| *s == JobState::Cancelled),
        "{finished:?}"
    );
    assert_eq!(walk(dest.path()), Vec::<PathBuf>::new());
    let failures = rollcopy_queue::History::open(&db)
        .unwrap()
        .failures(10)
        .unwrap();
    assert!(failures.is_empty(), "{failures:?}");
}

/// Audit REL-06: not enough space pauses the queue instead of failing items.
#[tokio::test]
async fn full_disk_pauses_instead_of_failing() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[("/DCIM/100APPLE/IMG_0001.JPG", b"photo")]);
    let mut h = Harness::start(phone, s);
    let mut big = photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000);
    // Larger than any disk.
    big.original_size = Some(1 << 60);
    h.add(vec![big]);

    let reason = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match h.events.recv().await.unwrap() {
                QueueEvent::Paused { reason: Some(r) } => return r,
                QueueEvent::State { state, .. } if state.is_finished() => {
                    panic!("job finished: {state:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(reason.contains("disk is full"), "{reason}");
    // Resume tries again, and pauses again while there's still no room.
    h.queue.send(QueueCommand::Resume);
    let again = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let QueueEvent::Paused { reason: Some(r) } = h.events.recv().await.unwrap() {
                return r;
            }
        }
    })
    .await
    .unwrap();
    assert!(again.contains("disk is full"), "{again}");
}

/// Audit NEW-02: device calls that never answer.
#[tokio::test]
async fn hung_device_calls_pause_and_recover() {
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    let phone = FakePhone::with(&[("/DCIM/100APPLE/IMG_0001.JPG", b"photo")]);
    // A stat that never answers pauses the job instead of holding a worker.
    phone.hang_stat.store(true, Ordering::SeqCst);
    let mut h = Harness::start(phone.clone(), s);
    h.add(vec![photo("DCIM/100APPLE", "IMG_0001.JPG", 1_700_000_000)]);
    let paused = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let QueueEvent::Paused { reason: Some(r) } = h.events.recv().await.unwrap() {
                return r;
            }
        }
    })
    .await
    .expect("a hung stat should pause the queue");
    assert!(paused.contains("timed out"), "{paused}");

    // Reconnecting hangs too: the probe must give up and try again rather
    // than wait forever. Once the phone answers, the copy finishes.
    phone.hang_stat.store(false, Ordering::SeqCst);
    phone.hang_open.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(3000)).await;
    phone.hang_open.store(false, Ordering::SeqCst);
    let state = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let QueueEvent::State { state, .. } = h.events.recv().await.unwrap()
                && state.is_finished()
            {
                return state;
            }
        }
    })
    .await
    .expect("the queue should resume once the phone answers");
    assert_eq!(state, JobState::Done);
    assert_eq!(
        std::fs::read(dest.path().join("IMG_0001.JPG")).unwrap(),
        b"photo"
    );
}

/// Audit NEW-03: cancelling a job mid-conversion stops ffmpeg and leaves
/// no temporary file.
#[tokio::test]
async fn cancel_stops_a_running_conversion() {
    // A 60 s generated MOV: long enough that H.264 is still encoding.
    let src_dir = tempfile::tempdir().unwrap();
    let mov = src_dir.path().join("in.mov");
    let made = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=duration=60:size=1280x720:rate=30")
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&mov)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        eprintln!("ffmpeg not available; skipping");
        return;
    }
    let dest = tempfile::tempdir().unwrap();
    let mut s = Settings::new(dest.path().to_path_buf());
    s.layout = Layout::Flat;
    s.video_mode = rollcopy_convert::VideoMode::H264;
    let phone = FakePhone::with(&[("/DCIM/100APPLE/IMG_0001.MOV", &std::fs::read(&mov).unwrap())]);
    let mut h = Harness::start(phone, s);
    let mut video = Asset::new("DCIM/100APPLE", "IMG_0001.MOV", MediaKind::Video);
    video.captured = Some(Utc.timestamp_opt(1_700_000_000, 0).unwrap());
    h.add(vec![video]);

    let id = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let QueueEvent::State {
                id,
                state: JobState::Converting,
            } = h.events.recv().await.unwrap()
            {
                return id;
            }
        }
    })
    .await
    .expect("the job never started converting");
    // Wait until ffmpeg is encoding into the destination (after the
    // one-time GPU trial, which can take a few seconds).
    tokio::time::timeout(Duration::from_secs(20), async {
        while ffmpeg_writing_to(dest.path()) == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("ffmpeg never started encoding");

    h.queue.send(QueueCommand::Cancel(id));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ffmpeg_writing_to(dest.path()), 0, "ffmpeg still running");
    assert_eq!(walk(dest.path()), Vec::<PathBuf>::new());
}

/// ffmpeg processes whose command line mentions `dir`, on any system
/// (Linux has `/proc`, Windows doesn't; there the program is `ffmpeg.exe`).
fn ffmpeg_writing_to(dir: &Path) -> usize {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let needle = dir.to_string_lossy().into_owned();
    let mut sys = System::new().expect("process list");
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    sys.processes()
        .values()
        .filter(|p| {
            let name = p.name().to_string_lossy();
            (name == "ffmpeg" || name == "ffmpeg.exe")
                && p.cmd()
                    .iter()
                    .any(|a| a.to_string_lossy().contains(&needle))
        })
        .count()
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}
