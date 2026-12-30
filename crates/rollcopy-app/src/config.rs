//! Saved preferences (PLAN §8a) and window state.
//!
//! - `~/.config/rollcopy/config.toml`: preferences. Every field has a default,
//!   so older files still load; unknown keys are ignored. Writes go to a temp
//!   file that is renamed into place. A file that doesn't parse is renamed to
//!   `config.toml.bad` and defaults are used, with a one-line notice.
//! - `~/.local/state/rollcopy/ui.toml`: window size and position, preview
//!   width, queue panel state, last update check. Same rules, no notice.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutPref {
    #[default]
    ByDate,
    Flat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictPref {
    #[default]
    Ask,
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VideoPref {
    /// Lossless MP4 remux (decided 2026-11-12).
    #[default]
    Lossless,
    H264,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Destination {
    /// Base folder; `~/Pictures/Rollcopy` by default.
    pub base_folder: PathBuf,
    /// Put each phone in `<base>/<device name>/`.
    pub subfolder_per_device: bool,
    pub layout: LayoutPref,
    pub on_conflict: ConflictPref,
    /// Folder picked with the toolbar's 📁, per phone (UDID). Overrides the
    /// base + device-name default.
    pub devices: BTreeMap<String, PathBuf>,
}

impl Default for Destination {
    fn default() -> Self {
        Self {
            base_folder: default_base_folder(),
            subfolder_per_device: true,
            layout: LayoutPref::ByDate,
            on_conflict: ConflictPref::Ask,
            devices: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversion {
    pub jpeg_quality: u8,
    pub video: VideoPref,
    /// Also copy each Live Photo's motion part as a video.
    pub live_motion: bool,
    /// Files copied at once; 0 = automatic (see [`workers_for`]).
    pub copy_at_once: u8,
}

impl Default for Conversion {
    fn default() -> Self {
        Self {
            jpeg_quality: 92,
            video: VideoPref::Lossless,
            live_motion: false,
            copy_at_once: 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryPrefs {
    /// List Recently Deleted in the tree (greyed, never copied). Off by
    /// default: iOS locks that album too (PLAN §3).
    pub show_recently_deleted: bool,
    /// List the phone's Hidden album, under its own node (audit SEC-01).
    pub show_hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    pub theme: ThemePref,
    /// At most once a day (PLAN §8c); off by default.
    pub check_updates_on_startup: bool,
    /// Closing the window while copying keeps Rollcopy in the tray (PLAN §6).
    pub keep_in_tray: bool,
    /// Desktop notification when a batch of copies finishes.
    pub notify_when_done: bool,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            check_updates_on_startup: false,
            keep_in_tray: true,
            notify_when_done: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub destination: Destination,
    pub conversion: Conversion,
    pub library: LibraryPrefs,
    pub app: AppPrefs,
}

impl Config {
    /// Where a phone's files go: the folder picked for it, else
    /// `<base>/<device name>` (or `<base>` without per-device subfolders).
    pub fn destination_for(&self, udid: &str, device_name: &str) -> PathBuf {
        if let Some(p) = self.destination.devices.get(udid) {
            return p.clone();
        }
        let base = &self.destination.base_folder;
        if self.destination.subfolder_per_device {
            base.join(safe_folder_name(device_name))
        } else {
            base.clone()
        }
    }

    pub fn copy_settings(&self, dest: PathBuf) -> rollcopy_queue::Settings {
        let mut s = rollcopy_queue::Settings::new(dest);
        s.layout = match self.destination.layout {
            LayoutPref::ByDate => rollcopy_queue::Layout::ByDate,
            LayoutPref::Flat => rollcopy_queue::Layout::Flat,
        };
        s.on_conflict = match self.destination.on_conflict {
            ConflictPref::Ask => rollcopy_queue::ConflictPolicy::Ask,
            ConflictPref::Skip => rollcopy_queue::ConflictPolicy::Skip,
            ConflictPref::Overwrite => rollcopy_queue::ConflictPolicy::Overwrite,
        };
        s.jpeg_quality = self.conversion.jpeg_quality.clamp(50, 100);
        s.video_mode = match self.conversion.video {
            VideoPref::Lossless => rollcopy_convert::VideoMode::Remux,
            VideoPref::H264 => rollcopy_convert::VideoMode::H264,
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        s.workers = workers_for(self.conversion.copy_at_once, threads);
        s
    }
}

/// Files copied at once for the "Copy at once" preference. Automatic (0)
/// picks the most on a machine with 8+ CPU threads, where HEIC conversion
/// is no longer the bottleneck and 4 fill a USB 2 cable (NOTES), else the
/// queue's default.
fn workers_for(pref: u8, cpu_threads: usize) -> usize {
    match usize::from(pref) {
        0 if cpu_threads >= 8 => rollcopy_queue::MAX_WORKERS,
        0 => rollcopy_queue::DEFAULT_WORKERS,
        n => n.min(rollcopy_queue::MAX_WORKERS),
    }
}

pub fn default_base_folder() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.picture_dir().map(Path::to_path_buf))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Rollcopy")
}

/// Whether `folder` is inside OneDrive, which uploads everything put there
/// (audit #9: with folder backup on, Pictures is in OneDrive). Windows only.
pub fn in_onedrive(folder: &Path) -> bool {
    static ROOTS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    let roots = ROOTS.get_or_init(|| {
        if !cfg!(windows) {
            return Vec::new();
        }
        ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
            .iter()
            .filter_map(std::env::var_os)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .collect()
    });
    in_any(folder, roots)
}

/// Whether `folder` is one of `roots` or inside one, ignoring case as
/// Windows does.
fn in_any(folder: &Path, roots: &[PathBuf]) -> bool {
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let folder = lower(folder);
    roots.iter().any(|r| folder.starts_with(lower(r)))
}

/// A device name usable as a folder name on this system.
pub fn safe_folder_name(name: &str) -> String {
    safe_folder_name_for(name, cfg!(windows))
}

/// [`safe_folder_name`] with Windows' rules or not. Linux's rules must not
/// change: the folder of copies made before would no longer be found.
fn safe_folder_name_for(name: &str, windows: bool) -> String {
    let banned = |c: char| {
        c == '/'
            || c == '\\'
            || c.is_control()
            || (windows && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    };
    let mut s: String = name
        .chars()
        .map(|c| if banned(c) { '_' } else { c })
        .collect();
    if windows {
        // Windows drops trailing dots and spaces, so the folder would get
        // another name than the one asked for.
        s.truncate(s.trim_end_matches(['.', ' ']).len());
        // Reserved with any extension: mark the part before the first dot.
        let stem_end = s.find('.').unwrap_or(s.len());
        if rollcopy_library::is_windows_reserved(&s[..stem_end]) {
            s.insert(stem_end, '_');
        }
    }
    // "." or ".." would point at the base folder or its parent.
    if s.trim().is_empty() || s.trim().chars().all(|c| c == '.') {
        "iPhone".to_owned()
    } else {
        s
    }
}

/// Window geometry in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    pub window: Option<SavedBounds>,
    pub preview_width: f32,
    pub transfers_expanded: bool,
    /// The library is shown as a list (no thumbnails) instead of a grid.
    pub list_view: bool,
    /// List column widths in pixels.
    pub list_columns: Vec<f32>,
    /// Grid thumbnail size (zoom) in pixels; 0 = the default.
    pub tile_size: f32,
    /// Transfers panel column widths in pixels.
    pub transfer_columns: Vec<f32>,
    /// Height of the transfer list in pixels.
    pub transfers_height: f32,
    /// Unix seconds of the last update check (for the once-a-day limit).
    pub last_update_check: Option<i64>,
    /// The first-run guide was seen.
    pub welcomed: bool,
    /// The "ffmpeg isn't installed" banner was closed.
    pub ffmpeg_notice_closed: bool,
    /// The "folder is in OneDrive" banner was closed.
    pub onedrive_notice_closed: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            window: None,
            preview_width: 300.,
            transfers_expanded: true,
            list_view: false,
            list_columns: Vec::new(),
            tile_size: 0.,
            transfer_columns: Vec::new(),
            transfers_height: crate::transfers::PANEL_H,
            last_update_check: None,
            welcomed: false,
            ffmpeg_notice_closed: false,
            onedrive_notice_closed: false,
        }
    }
}

/// Loads a TOML file. Missing file → defaults. Broken file → renamed to
/// `<name>.bad`, defaults, and a notice to show the user.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> (T, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (T::default(), None),
        Err(e) => {
            return (
                T::default(),
                Some(format!("Couldn't read {}: {e}", path.display())),
            );
        }
    };
    match toml::from_str(&text) {
        Ok(v) => (v, None),
        Err(e) => {
            let mut bad = path.as_os_str().to_owned();
            bad.push(".bad");
            let _ = std::fs::rename(path, &bad);
            let first = e.to_string().lines().next().unwrap_or_default().to_owned();
            (
                T::default(),
                Some(format!(
                    "Settings file was broken ({first}); saved it as {} and started with defaults",
                    PathBuf::from(bad).display()
                )),
            )
        }
    }
}

/// Creates `dir` (and missing parents) readable by this user only, and
/// tightens it if it already exists. Rollcopy's cache and state hold
/// thumbnails, photo copies and the phone's library database.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        b.mode(0o700);
        b.create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    b.create(dir)
}

/// Saves as TOML via a temp file + rename, so a crash never leaves a
/// half-written file.
pub fn save<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string_pretty(value).map_err(std::io::Error::other)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    // Flushed through the handle that wrote it: Windows refuses to flush
    // a file opened read-only.
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_in_onedrive() {
        let roots = [PathBuf::from("C:/Users/Me/OneDrive")];
        assert!(in_any(Path::new("C:/Users/Me/OneDrive"), &roots));
        assert!(in_any(
            Path::new("c:/users/me/onedrive/Pictures/Rollcopy"),
            &roots
        ));
        assert!(!in_any(Path::new("C:/Users/Me/OneDrive2/Rollcopy"), &roots));
        assert!(!in_any(Path::new("C:/Users/Me/Pictures/Rollcopy"), &roots));
        assert!(!in_any(Path::new("C:/Users/Me/Pictures"), &[]));
    }

    #[cfg(unix)]
    #[test]
    fn private_dirs_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a/b");
        create_private_dir(&dir).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        // An existing, looser folder is tightened.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn round_trips_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollcopy/config.toml");
        let mut c = Config::default();
        c.conversion.jpeg_quality = 85;
        c.conversion.video = VideoPref::H264;
        c.app.theme = ThemePref::Dark;
        c.destination
            .devices
            .insert("UDID1".into(), "/mnt/photos".into());
        save(&path, &c).unwrap();
        let (back, notice): (Config, _) = load(&path);
        assert_eq!(back, c);
        assert!(notice.is_none());
        assert!(!dir.path().join("rollcopy/config.toml.tmp").exists());
    }

    #[test]
    fn old_file_with_missing_and_unknown_keys_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[conversion]\njpeg_quality = 80\nfuture_option = true\n[something_new]\nx = 1\n",
        )
        .unwrap();
        let (c, notice): (Config, _) = load(&path);
        assert!(notice.is_none());
        assert_eq!(c.conversion.jpeg_quality, 80);
        assert_eq!(c.conversion.video, VideoPref::Lossless);
        assert!(c.destination.subfolder_per_device);
        assert_eq!(c.conversion.copy_at_once, 0);
    }

    #[test]
    fn copy_at_once() {
        assert_eq!(workers_for(0, 14), 4);
        assert_eq!(workers_for(0, 4), 2);
        assert_eq!(workers_for(1, 14), 1);
        assert_eq!(workers_for(3, 2), 3);
        assert_eq!(workers_for(9, 14), 4);
    }

    #[test]
    fn broken_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "this is = = not toml [").unwrap();
        let (c, notice): (Config, _) = load(&path);
        assert_eq!(c, Config::default());
        assert!(notice.unwrap().contains("config.toml.bad"));
        assert!(dir.path().join("config.toml.bad").exists());
        assert!(!path.exists());
    }

    #[test]
    fn destination_rules() {
        let mut c = Config::default();
        c.destination.base_folder = "/p/Rollcopy".into();
        assert_eq!(
            c.destination_for("U", "My iPhone"),
            PathBuf::from("/p/Rollcopy/My iPhone")
        );
        c.destination.subfolder_per_device = false;
        assert_eq!(c.destination_for("U", "x"), PathBuf::from("/p/Rollcopy"));
        c.destination
            .devices
            .insert("U".into(), "/elsewhere".into());
        assert_eq!(c.destination_for("U", "x"), PathBuf::from("/elsewhere"));
        assert_eq!(safe_folder_name("a/b"), "a_b");
        assert_eq!(safe_folder_name(" "), "iPhone");
        assert_eq!(safe_folder_name(".."), "iPhone");
        assert_eq!(safe_folder_name("My\tiPhone\\x"), "My_iPhone_x");
    }

    #[test]
    fn folder_names_follow_each_systems_rules() {
        // Linux keeps what it always kept.
        assert_eq!(safe_folder_name_for("My: iPhone?", false), "My: iPhone?");
        assert_eq!(safe_folder_name_for("CON", false), "CON");
        assert_eq!(safe_folder_name_for("Phone. ", false), "Phone. ");
        // Windows.
        let w = |n| safe_folder_name_for(n, true);
        assert_eq!(w("My: iPhone?"), "My_ iPhone_");
        assert_eq!(w(r#"a<b>c"d|e*f"#), "a_b_c_d_e_f");
        assert_eq!(w("Phone. "), "Phone");
        assert_eq!(w("con"), "con_");
        assert_eq!(w("LPT1.txt"), "LPT1_.txt");
        assert_eq!(w("Console"), "Console");
        assert_eq!(w("My iPhone"), "My iPhone");
        assert_eq!(w("..."), "iPhone");
        assert_eq!(w(" . "), "iPhone");
    }

    #[test]
    fn values_are_written_in_kebab_case() {
        let mut c = Config::default();
        c.destination.layout = LayoutPref::ByDate;
        let text = toml::to_string_pretty(&c).unwrap();
        assert!(text.contains("layout = \"by-date\""), "{text}");
        assert!(text.contains("video = \"lossless\""));
    }
}
