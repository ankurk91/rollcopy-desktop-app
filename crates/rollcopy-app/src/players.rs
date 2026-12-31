//! Which app "Open" hands a file to, and whether it can likely play it.
//!
//! iPhone videos are HEVC (often 10-bit HDR) with AAC sound; videos saved
//! by other apps (Snapchat, WhatsApp) are usually H.264 + AAC. A fresh
//! Ubuntu has a video player, but its GStreamer decodes none of these until
//! `gstreamer1.0-libav` (or `ubuntu-restricted-extras`) is installed, so
//! the player opens and plays nothing while `xdg-open` reports success.
//! Found in an Ubuntu 26.04 VM, 2026-11-13, with both kinds of video.
//! Players that bring their own decoders (VLC, mpv, …) are fine.
//!
//! Windows plays H.264 out of the box, but HEVC needs the *HEVC Video
//! Extensions* from the Microsoft Store, which many PCs lack (audit #8).

#[cfg(not(windows))]
use std::path::{Path, PathBuf};

/// MIME type of a file name, for the types Rollcopy opens (as `xdg-mime`
/// names them; Windows uses it to tell videos from photos).
pub(crate) fn mime_for(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mov" => "video/quicktime",
        "mp4" | "m4v" => "video/mp4",
        "heic" | "heif" => "image/heic",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        _ => return None,
    })
}

/// Players that decode video themselves, whatever the system has
/// (GStreamer on Linux, the HEVC extension on Windows).
pub(crate) fn has_own_decoders(desktop_id: &str) -> bool {
    let id = desktop_id.to_ascii_lowercase();
    [
        "vlc",
        "mpv",
        "celluloid",
        "haruna",
        "smplayer",
        "mplayer",
        "kodi",
    ]
    .iter()
    .any(|p| id.contains(p))
}

/// The desktop file id (`org.gnome.Showtime.desktop`) of the default app
/// for a MIME type, if one is set.
#[cfg(not(windows))]
pub(crate) fn default_app(mime: &str) -> Option<String> {
    let out = std::process::Command::new("xdg-mime")
        .args(["query", "default", mime])
        .output()
        .ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!id.is_empty()).then_some(id)
}

#[cfg(not(windows))]
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    {
        dirs.push(home);
    }
    let system =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_owned());
    dirs.extend(
        system
            .split(':')
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
    );
    dirs
}

/// The app's display name (`Videos`), from its desktop file.
#[cfg(not(windows))]
pub(crate) fn app_name(desktop_id: &str) -> Option<String> {
    data_dirs().into_iter().find_map(|d| {
        let text = std::fs::read_to_string(d.join("applications").join(desktop_id)).ok()?;
        name_from_desktop_file(&text)
    })
}

/// `Name=` of the `[Desktop Entry]` group (the untranslated one).
#[cfg(not(windows))]
fn name_from_desktop_file(text: &str) -> Option<String> {
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry && let Some(name) = line.strip_prefix("Name=") {
            return Some(name.trim().to_owned());
        }
    }
    None
}

/// Whether GStreamer has the libav plugin, which decodes H.264, HEVC and
/// AAC. Checked by plugin file, since `gst-inspect-1.0` isn't always
/// installed.
#[cfg(not(windows))]
pub(crate) fn gstreamer_has_libav() -> bool {
    gstreamer_has_libav_in(&gst_plugin_dirs())
}

#[cfg(not(windows))]
fn gst_plugin_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("GST_PLUGIN_SYSTEM_PATH_1_0")
        .ok()
        .map(|p| p.split(':').map(PathBuf::from).collect())
        .unwrap_or_default();
    for lib in ["/usr/lib", "/usr/lib64", "/usr/local/lib"] {
        dirs.push(Path::new(lib).join("gstreamer-1.0"));
        if let Ok(entries) = std::fs::read_dir(lib) {
            for e in entries.flatten() {
                dirs.push(e.path().join("gstreamer-1.0"));
            }
        }
    }
    dirs
}

#[cfg(not(windows))]
fn gstreamer_has_libav_in(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| d.join("libgstlibav.so").exists())
}

/// What to tell the user after asking the system to open `name`: an
/// error if no app is set for it, or a hint if the app probably can't
/// play iPhone video.
// `NoApp` is Linux-only: Windows asks which app to use.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) enum Check {
    Fine { app: Option<String> },
    MayNotPlay { app: Option<String>, hint: String },
    NoApp { error: String },
}

pub(crate) fn check(name: &str) -> Check {
    // Windows has Photos and Media Player, and asks which app to use when
    // none is set; only HEVC may be missing.
    #[cfg(windows)]
    {
        windows_check(
            name,
            win::hevc_extension_installed(),
            win::default_prog_id(name).as_deref(),
        )
    }
    #[cfg(not(windows))]
    linux_check(name)
}

#[cfg(not(windows))]
fn linux_check(name: &str) -> Check {
    // Inside Flatpak the host's apps and codecs can't be seen; the portal
    // asks the desktop which app to use.
    if crate::flatpak::active() {
        return Check::Fine { app: None };
    }
    let Some(mime) = mime_for(name) else {
        return Check::Fine { app: None };
    };
    let Some(id) = default_app(mime) else {
        let what = if mime.starts_with("video/") {
            "videos"
        } else {
            "photos"
        };
        let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
        return Check::NoApp {
            error: format!(
                "no app is set to open .{ext} {what}. Install one, for example VLC: sudo apt install vlc"
            ),
        };
    };
    let app = app_name(&id);
    if mime.starts_with("video/") && !has_own_decoders(&id) && !gstreamer_has_libav() {
        return Check::MayNotPlay {
            app,
            hint: "this player is missing the video decoders iPhone and app videos need. \
                   Install them with sudo apt install gstreamer1.0-libav, or use VLC."
                .to_owned(),
        };
    }
    Check::Fine { app }
}

/// [`check`] on Windows: a hint for videos when neither the HEVC
/// extension nor a player with its own decoders is there. `prog_id` is
/// the default app for the file's extension (`VLC.mp4`), if one is set.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_check(name: &str, hevc_installed: bool, prog_id: Option<&str>) -> Check {
    let is_video = mime_for(name).is_some_and(|m| m.starts_with("video/"));
    let own_decoders = prog_id.is_some_and(|id| {
        let id = id.to_ascii_lowercase();
        has_own_decoders(&id)
            || ["potplayer", "mpc-hc", "mpc-be"]
                .iter()
                .any(|p| id.contains(p))
    });
    if !is_video || hevc_installed || own_decoders {
        return Check::Fine { app: None };
    }
    Check::MayNotPlay {
        app: None,
        hint: "most iPhone videos are HEVC, which this computer may not play yet. Install \
               HEVC Video Extensions from the Microsoft Store, or VLC: \
               winget install -e --id VideoLAN.VLC"
            .to_owned(),
    }
}

#[cfg(windows)]
mod win {
    use windows_registry::CURRENT_USER;

    /// Store apps installed for this user, one subkey per package
    /// (`Microsoft.HEVCVideoExtension_2.1…_x64__8wekyb3d8bbwe`). The paid
    /// extension and the free one PC makers ship differ by a final `s`.
    const PACKAGES: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

    pub(super) fn hevc_extension_installed() -> bool {
        CURRENT_USER.open(PACKAGES).ok().is_some_and(|key| {
            key.keys()
                .is_ok_and(|mut names| names.any(|n| n.starts_with("Microsoft.HEVCVideoExtension")))
        })
    }

    /// The default app the user picked for this file's extension.
    pub(super) fn default_prog_id(name: &str) -> Option<String> {
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        let base = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}");
        // Newer Windows 11 builds keep the choice under `UserChoiceLatest`.
        ["UserChoiceLatest", "UserChoice"].iter().find_map(|sub| {
            CURRENT_USER
                .open(format!(r"{base}\{sub}"))
                .ok()?
                .get_string("ProgId")
                .ok()
        })
    }
}

/// A plain message for a failed `xdg-open` (its exit codes: 2 file not
/// found, 3 a required tool missing, 4 the action failed, which is what
/// "no app for this kind of file" looks like).
pub(crate) fn xdg_open_error(name: &str, code: Option<i32>) -> String {
    let is_video = mime_for(name).is_some_and(|m| m.starts_with("video/"));
    let install = if is_video {
        "Install a video player, for example VLC: sudo apt install vlc"
    } else {
        "Install an image viewer that opens this kind of file"
    };
    match code {
        Some(3) => "xdg-open is missing a tool it needs (is xdg-utils installed?)".to_owned(),
        Some(4) => format!("no app could open {name}. {install}"),
        Some(c) => format!("the system couldn't open {name} (xdg-open exit code {c}). {install}"),
        None => format!("the system couldn't open {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_open_failures_read_plainly() {
        let msg = xdg_open_error("IMG_0001.MOV", Some(4));
        assert!(msg.starts_with("no app could open IMG_0001.MOV"), "{msg}");
        assert!(msg.contains("sudo apt install vlc"));
        assert!(xdg_open_error("IMG_0001.HEIC", Some(4)).contains("image viewer"));
    }

    #[test]
    fn hevc_hint_only_for_videos_without_a_decoder() {
        let hint =
            |name, hevc, id| matches!(windows_check(name, hevc, id), Check::MayNotPlay { .. });
        assert!(hint("IMG_0001.MOV", false, None));
        assert!(hint(
            "IMG_0001.MP4",
            false,
            Some("AppX6eg8h5sxqq90pv53845wmnbewywdqq5h")
        ));
        assert!(!hint("IMG_0001.MOV", true, None));
        assert!(!hint("IMG_0001.MOV", false, Some("VLC.mov")));
        assert!(!hint("IMG_0001.HEIC", false, None));
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_for("IMG_0001.MOV"), Some("video/quicktime"));
        assert_eq!(mime_for("IMG_0001-edited.mp4"), Some("video/mp4"));
        assert_eq!(mime_for("IMG_0001.HEIC"), Some("image/heic"));
        assert_eq!(mime_for("README"), None);
    }

    #[test]
    fn players_with_their_own_decoders() {
        assert!(has_own_decoders("vlc.desktop"));
        assert!(has_own_decoders("org.videolan.VLC.desktop"));
        assert!(has_own_decoders(
            "io.github.celluloid_player.Celluloid.desktop"
        ));
        assert!(!has_own_decoders("org.gnome.Showtime.desktop"));
        assert!(!has_own_decoders("org.gnome.Totem.desktop"));
    }

    #[cfg(not(windows))]
    #[test]
    fn desktop_file_name() {
        let text = "[Desktop Entry]\nName[de]=Videos\nName=Videos\nExec=x\n[Desktop Action new]\nName=New\n";
        assert_eq!(name_from_desktop_file(text), Some("Videos".to_owned()));
        assert_eq!(name_from_desktop_file("[Other]\nName=X\n"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn libav_plugin_detection() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        assert!(!gstreamer_has_libav_in(&dirs));
        std::fs::write(dir.path().join("libgstlibav.so"), b"").unwrap();
        assert!(gstreamer_has_libav_in(&dirs));
    }
}
