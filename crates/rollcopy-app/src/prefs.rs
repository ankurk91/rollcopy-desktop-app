//! App-wide preferences as a gpui global (PLAN §8a). Changing a preference
//! saves `config.toml` at once (no OK/Apply) and notifies every window that
//! observes `Prefs`, so changes apply immediately.

use std::path::{Path, PathBuf};

use gpui_kit::*;

use crate::config::{self, Config, ThemePref, UiState};
use crate::theme::ThemeChoice;

pub struct Prefs {
    pub config: Config,
    pub ui: UiState,
    config_path: PathBuf,
    ui_path: PathBuf,
    /// One-line notice for the user (e.g. a broken config file was reset).
    pub notice: Option<String>,
    /// A reset is under way: don't write anything back before the restart.
    resetting: bool,
    /// `ui` changed since it was last saved; bumped on every change so
    /// only the last of a burst saves (see `update_ui`).
    ui_changes: u64,
    ui_saved: u64,
}

/// Quiet time before window state is saved after a change.
const UI_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

impl Global for Prefs {}

impl Prefs {
    /// Loads `~/.config/rollcopy/config.toml` and `~/.local/state/rollcopy/ui.toml`.
    pub fn load() -> Self {
        let dirs = crate::paths::app_dirs();
        let config_path = dirs.config_file();
        let ui_path = dirs.ui_file();
        let (config, notice) = config::load::<Config>(&config_path);
        let (ui, _) = config::load::<UiState>(&ui_path);
        Self {
            config,
            ui,
            config_path,
            ui_path,
            notice,
            resetting: false,
            ui_changes: 0,
            ui_saved: 0,
        }
    }

    /// Resets preferences, window state, the error history and the cache
    /// (thumbnails, Photos database copies, temporary files) to a fresh start,
    /// then restarts the app. Copied files and the phone are not touched.
    ///
    /// Only marks the reset here: [`reset_if_asked`] deletes at the next
    /// start, before anything opens those files. Windows can't delete a file
    /// that is open, and the failure history is open in the queue.
    pub fn reset_all_and_restart(cx: &mut App) {
        cx.global_mut::<Prefs>().resetting = true;
        let marker = crate::paths::app_dirs().reset_marker();
        if let Err(e) = std::fs::write(&marker, b"") {
            crate::applog!("reset: couldn't ask for a reset: {e}");
        }
        cx.restart();
    }

    pub fn get(cx: &App) -> &Prefs {
        cx.global::<Prefs>()
    }

    /// Changes preferences, saves them, and notifies observers.
    pub fn update_config(cx: &mut App, f: impl FnOnce(&mut Config)) {
        cx.update_global::<Prefs, _>(|p, _| {
            if p.resetting {
                return;
            }
            f(&mut p.config);
            if let Err(e) = config::save(&p.config_path, &p.config) {
                p.notice = Some(format!("Couldn't save settings: {e}"));
            }
        });
    }

    /// Changes window state (no need to notify: nothing renders it) and
    /// saves it once nothing has changed for [`UI_SAVE_DELAY`]. Zooming
    /// with Ctrl+scroll changes it many times a second, and each save is a
    /// write and an fsync on the UI thread (review P6).
    pub fn update_ui(cx: &mut App, f: impl FnOnce(&mut UiState)) {
        let p = cx.global_mut::<Prefs>();
        if p.resetting {
            return;
        }
        f(&mut p.ui);
        p.ui_changes += 1;
        let change = p.ui_changes;
        cx.spawn(async move |cx| {
            cx.background_executor().timer(UI_SAVE_DELAY).await;
            cx.update(|cx| {
                if cx.global::<Prefs>().ui_changes == change {
                    Prefs::flush_ui(cx);
                }
            });
        })
        .detach();
    }

    /// Saves window state now if it changed (closing the window, quitting).
    pub fn flush_ui(cx: &mut App) {
        let p = cx.global_mut::<Prefs>();
        if p.resetting || p.ui_saved == p.ui_changes {
            return;
        }
        p.ui_saved = p.ui_changes;
        let _ = config::save(&p.ui_path, &p.ui);
    }

    pub fn config_path(&self) -> &std::path::Path {
        &self.config_path
    }
}

impl From<ThemePref> for ThemeChoice {
    fn from(t: ThemePref) -> Self {
        match t {
            ThemePref::System => ThemeChoice::System,
            ThemePref::Light => ThemeChoice::Light,
            ThemePref::Dark => ThemeChoice::Dark,
        }
    }
}

impl From<ThemeChoice> for ThemePref {
    fn from(t: ThemeChoice) -> Self {
        match t {
            ThemeChoice::System => ThemePref::System,
            ThemeChoice::Light => ThemePref::Light,
            ThemeChoice::Dark => ThemePref::Dark,
        }
    }
}

/// Deletes `~/.cache/rollcopy` (everything in it is rebuilt on demand). Only
/// removes a directory named `rollcopy` inside the user's cache directory.
/// Does the reset [`Prefs::reset_all_and_restart`] asked for, if it did.
/// Call at startup after taking the instance lock and before loading
/// preferences or starting the worker (which opens the history).
pub fn reset_if_asked(dirs: &crate::paths::AppDirs) {
    let marker = dirs.reset_marker();
    if !marker.exists() {
        return;
    }
    crate::applog!("reset: clearing settings, history and cache");
    clear_cache(dirs);
    let history = dirs.history();
    let mut files = vec![dirs.config_file(), dirs.ui_file(), history.clone()];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut f = history.as_os_str().to_owned();
        f.push(suffix);
        files.push(PathBuf::from(f));
    }
    // The marker last: if something above fails, the next start tries again.
    files.push(marker);
    for f in files {
        if let Err(e) = std::fs::remove_file(&f)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            // The name only: the full path holds the computer's user name.
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            crate::applog!("reset: couldn't remove {name}: {e}");
        }
    }
}

/// Where the cache must be for a reset to delete it: a misconfigured path
/// must never send `remove_dir_all` elsewhere. `base` is the system's cache
/// folder; Rollcopy's is `<base>/rollcopy` (Linux) or
/// `<base>\ankurk91\rollcopy\cache` (Windows, as `directories` lays it out).
fn expected_cache(base: &Path, windows: bool) -> PathBuf {
    if windows {
        base.join("ankurk91").join("rollcopy").join("cache")
    } else {
        base.join("rollcopy")
    }
}

fn clear_cache(dirs: &crate::paths::AppDirs) {
    let cache = dirs.cache.as_path();
    let base = directories::BaseDirs::new().map(|b| b.cache_dir().to_path_buf());
    let safe = base.is_some_and(|b| cache == expected_cache(&b, cfg!(windows)));
    if !safe {
        crate::applog!("reset: not clearing the cache, its folder isn't where it should be");
        return;
    }
    if let Err(e) = std::fs::remove_dir_all(cache)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        crate::applog!("reset: couldn't clear the cache: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::{expected_cache, reset_if_asked};
    use crate::paths::AppDirs;
    use std::path::Path;

    #[test]
    fn a_requested_reset_removes_settings_history_and_the_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs {
            config: tmp.path().join("config"),
            state: tmp.path().join("state"),
            // Not where the system keeps caches: left alone, never deleted.
            cache: tmp.path().join("cache"),
        };
        for d in [&dirs.config, &dirs.state, &dirs.cache] {
            std::fs::create_dir_all(d).unwrap();
        }
        let files = [dirs.config_file(), dirs.ui_file(), dirs.history()];
        for f in &files {
            std::fs::write(f, b"x").unwrap();
        }
        let log = dirs.state.join("rollcopy.log");
        std::fs::write(&log, b"x").unwrap();

        // Nothing asked: nothing goes.
        reset_if_asked(&dirs);
        assert!(files.iter().all(|f| f.exists()));

        std::fs::write(dirs.reset_marker(), b"").unwrap();
        reset_if_asked(&dirs);
        assert!(files.iter().all(|f| !f.exists()));
        assert!(!dirs.reset_marker().exists());
        assert!(log.exists() && dirs.cache.exists());
    }

    #[test]
    fn reset_clears_the_cache_where_each_system_keeps_it() {
        let base = Path::new("/base");
        assert_eq!(expected_cache(base, false), Path::new("/base/rollcopy"));
        assert_eq!(
            expected_cache(base, true),
            base.join("ankurk91").join("rollcopy").join("cache")
        );
    }

    /// The Windows layout is the one `directories` gives Rollcopy there.
    #[cfg(windows)]
    #[test]
    fn windows_cache_is_where_directories_puts_it() {
        let dirs = directories::ProjectDirs::from("io.github", "ankurk91", "rollcopy").unwrap();
        let base = directories::BaseDirs::new().unwrap();
        assert_eq!(dirs.cache_dir(), expected_cache(base.cache_dir(), true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_cache_is_where_directories_puts_it() {
        let dirs = directories::ProjectDirs::from("io.github", "ankurk91", "rollcopy").unwrap();
        let base = directories::BaseDirs::new().unwrap();
        assert_eq!(dirs.cache_dir(), expected_cache(base.cache_dir(), false));
    }
}
