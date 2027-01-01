//! What happens when Rollcopy panics. Without this, a panic's message goes
//! to stderr, which is nowhere when Rollcopy is started from the app menu
//! or on Windows, so a crash left no trace.
//!
//! - Every panic is logged, as one line: the thread, where in the code, and
//!   the message with home paths, absolute paths, media file names and
//!   device ids taken out (see AGENTS.md on logging).
//! - A panic on the main thread ends Rollcopy, so it also leaves a marker;
//!   the next start takes it and offers to report it.
//! - Panics elsewhere are either handled where they happen (a conversion
//!   fails that one file) or reported by the phone thread's watchers as
//!   [`crate::worker::Event::WorkerStopped`].
//!
//! No crash-report window (gpui can't reliably draw one after the main
//! thread panicked) and nothing is sent anywhere: reporting is the user's
//! choice, through the issue form they see before sending.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Longest message kept from a panic.
const MAX_MESSAGE: usize = 300;

/// File extensions of photos and videos, for [`redact`].
const MEDIA_EXTENSIONS: &[&str] = &[
    "heic", "heif", "jpg", "jpeg", "png", "gif", "tif", "tiff", "dng", "webp", "mov", "mp4", "m4v",
    "aae",
];

/// The latest panic's summary, for an issue report.
static LAST: Mutex<Option<String>> = Mutex::new(None);
/// The previous run's crash, taken from its marker at startup.
static PREVIOUS: Mutex<Option<String>> = Mutex::new(None);
/// Set at quit: background tasks ending then isn't a failure.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// Sets the panic hook. `marker` is written when the main thread panics;
/// `home` is hidden in messages. The default hook still runs after it.
pub fn install(marker: PathBuf, home: Option<PathBuf>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let location = info.location().map(|l| (l.file(), l.line()));
        let text = summary(location, info.payload_as_str(), home.as_deref());
        crate::log::write_in_panic(format_args!("panic in thread '{name}': {text}"));
        // try_lock: this may be a panic while the lock is held.
        if let Ok(mut last) = LAST.try_lock() {
            *last = Some(text.clone());
        }
        if name == "main" {
            let _ = std::fs::write(&marker, &text);
        }
        previous(info);
    }));
}

/// Takes the marker a crashed previous run left, if any; read it later with
/// [`previous_crash`].
pub fn take_marker(marker: &Path) {
    let Ok(text) = std::fs::read_to_string(marker) else {
        return;
    };
    let _ = std::fs::remove_file(marker);
    let text: String = text.trim().chars().take(MAX_MESSAGE).collect();
    crate::applog!("the previous run ended with a panic");
    *PREVIOUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
}

/// The previous run's crash summary, once: the banner takes it.
pub fn previous_crash() -> Option<String> {
    PREVIOUS.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The latest panic's summary in this run.
pub fn last_panic() -> Option<String> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Debug builds: `ROLLCOPY_DEBUG_PANIC=main`, `thread` or `task` makes
/// Rollcopy panic there a few seconds after starting, to try the above.
pub fn debug_panic_in(place: &str) -> bool {
    cfg!(debug_assertions) && std::env::var("ROLLCOPY_DEBUG_PANIC").is_ok_and(|v| v == place)
}

/// The test panic's message: a path and a file name, to see them redacted.
pub const DEBUG_PANIC: &str = "test panic reading /tmp/Rollcopy/IMG_0001.HEIC";

pub fn set_quitting() {
    QUITTING.store(true, Ordering::Relaxed);
}

pub fn quitting() -> bool {
    QUITTING.load(Ordering::Relaxed)
}

/// Why the crash banner shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The previous run ended with this panic.
    PreviousRun(String),
    /// The phone thread stopped in this run.
    WorkerStopped,
}

impl Note {
    /// For the issue form's "What happened?" field.
    pub fn what_happened(&self) -> String {
        match self {
            Note::PreviousRun(panic) => format!("Rollcopy closed unexpectedly.\n\nPanic: {panic}"),
            Note::WorkerStopped => format!(
                "Rollcopy stopped talking to the phone.\n\nPanic: {}",
                last_panic().unwrap_or_else(|| "not recorded".into())
            ),
        }
    }
}

/// `where: message`, or the message alone, redacted and cut to
/// [`MAX_MESSAGE`] characters, on one line.
fn summary(location: Option<(&str, u32)>, message: Option<&str>, home: Option<&Path>) -> String {
    let message = redact(message.unwrap_or("(no message)"), home);
    let text = match location {
        Some((file, line)) => format!("{}:{line}: {message}", short_location(file)),
        None => message,
    };
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(MAX_MESSAGE).collect()
}

/// A source path without the build machine's folders: dependencies from
/// `…/.cargo/registry/src/<index>/` and git checkouts start at the crate,
/// the standard library at `library/`. Workspace paths are already relative.
fn short_location(file: &str) -> String {
    let file = file.replace('\\', "/");
    let skip = |after: &str, parts: usize| {
        file.find(after).map(|i| {
            file[i + after.len()..]
                .splitn(parts + 1, '/')
                .last()
                .unwrap_or_default()
                .to_owned()
        })
    };
    skip("/registry/src/", 1)
        .or_else(|| skip("/git/checkouts/", 2))
        .or_else(|| {
            file.starts_with("/rustc/")
                .then(|| skip("/rustc/", 1))
                .flatten()
        })
        .unwrap_or(file)
}

/// `text` without what could identify the user: the home folder becomes
/// `~`, then absolute paths become `<path>`, media file names `<file>` and
/// long hex ids (a UDID) `<id>`.
fn redact(text: &str, home: Option<&Path>) -> String {
    let mut text = text.to_owned();
    if let Some(home) = home.map(|h| h.to_string_lossy().into_owned())
        && home.len() > 1
    {
        text = text.replace(&home, "~");
    }
    text.split(' ')
        .map(redact_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn redact_word(word: &str) -> String {
    let trim = |c: char| "\"'`()[]{}<>,;:".contains(c);
    let core = word.trim_matches(trim);
    if core.is_empty() {
        return word.to_owned();
    }
    let replacement = if is_absolute_path(core) {
        "<path>"
    } else if is_media_name(core) {
        "<file>"
    } else if is_device_id(core) {
        "<id>"
    } else {
        return word.to_owned();
    };
    word.replacen(core, replacement, 1)
}

fn is_absolute_path(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/')
        || s.starts_with('~')
        || s.starts_with("\\\\")
        || (b.len() > 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'))
}

fn is_media_name(s: &str) -> bool {
    s.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && MEDIA_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    })
}

/// A UDID: `00008120-001A2B3C4D5E6F70` or 40 hex digits.
fn is_device_id(s: &str) -> bool {
    s.len() >= 20
        && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && s.chars().filter(char::is_ascii_digit).count() >= 8
}

#[cfg(test)]
mod tests {
    use super::{redact, short_location, summary};
    use std::path::Path;

    #[test]
    fn dependencies_start_at_the_crate() {
        assert_eq!(
            short_location(
                "/home/runner/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-0.2.2/src/app.rs"
            ),
            "gpui-0.2.2/src/app.rs"
        );
        assert_eq!(
            short_location(
                r"C:\Users\runneradmin\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\heifer-1.12.1\src\lib.rs"
            ),
            "heifer-1.12.1/src/lib.rs"
        );
        assert_eq!(
            short_location(
                "/home/runner/.cargo/git/checkouts/zed-a1b2c3/4d5e6f7/crates/gpui/src/window.rs"
            ),
            "crates/gpui/src/window.rs"
        );
        assert_eq!(
            short_location("/rustc/20ddd0171/library/core/src/option.rs"),
            "library/core/src/option.rs"
        );
        assert_eq!(
            short_location("crates/rollcopy-app/src/view.rs"),
            "crates/rollcopy-app/src/view.rs"
        );
    }

    #[test]
    fn nothing_personal_is_kept() {
        let home = Path::new("/home/some one");
        assert_eq!(
            redact(
                "can't read \"/home/some one/Pictures/Rollcopy/My iPhone/IMG_0001.JPG\": denied",
                Some(home)
            ),
            "can't read \"<path> <file>\": denied"
        );
        assert_eq!(
            redact(r"open C:\Users\x\a.txt failed", None),
            "open <path> failed"
        );
        assert_eq!(
            redact("decoding IMG_0001.HEIC failed", None),
            "decoding <file> failed"
        );
        assert_eq!(
            redact("device 00008120-001A2B3C4D5E6F70 gone", None),
            "device <id> gone"
        );
        // Ordinary words, numbers and code stay.
        assert_eq!(
            redact("index out of bounds: the len is 3 but the index is 7", None),
            "index out of bounds: the len is 3 but the index is 7"
        );
        assert_eq!(
            redact("already being updated", None),
            "already being updated"
        );
    }

    #[test]
    fn summary_is_one_short_line() {
        let s = summary(
            Some(("crates/rollcopy-app/src/view.rs", 42)),
            Some("first\nsecond"),
            None,
        );
        assert_eq!(s, "crates/rollcopy-app/src/view.rs:42: first second");
        let long = summary(None, Some(&"x".repeat(1000)), None);
        assert_eq!(long.chars().count(), super::MAX_MESSAGE);
        assert_eq!(summary(None, None, None), "(no message)");
    }

    #[test]
    fn marker_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("crashed");
        super::take_marker(&marker);
        assert_eq!(super::previous_crash(), None);
        std::fs::write(&marker, "crates/rollcopy-app/src/view.rs:42: boom\n").unwrap();
        super::take_marker(&marker);
        assert!(!marker.exists());
        assert_eq!(
            super::previous_crash().as_deref(),
            Some("crates/rollcopy-app/src/view.rs:42: boom")
        );
        assert_eq!(super::previous_crash(), None);
    }
}
