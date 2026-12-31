//! Default apps from `xdg-mime` and desktop files, and whether GStreamer
//! can decode iPhone video.

use std::path::{Path, PathBuf};

use super::{Check, has_own_decoders, mime_for};

/// The desktop file id (`org.gnome.Showtime.desktop`) of the default app
/// for a MIME type, if one is set.
fn default_app(mime: &str) -> Option<String> {
    let out = std::process::Command::new("xdg-mime")
        .args(["query", "default", mime])
        .output()
        .ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!id.is_empty()).then_some(id)
}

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
fn app_name(desktop_id: &str) -> Option<String> {
    data_dirs().into_iter().find_map(|d| {
        let text = std::fs::read_to_string(d.join("applications").join(desktop_id)).ok()?;
        name_from_desktop_file(&text)
    })
}

/// `Name=` of the `[Desktop Entry]` group (the untranslated one).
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
fn gstreamer_has_libav() -> bool {
    gstreamer_has_libav_in(&gst_plugin_dirs())
}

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

fn gstreamer_has_libav_in(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| d.join("libgstlibav.so").exists())
}

/// What to tell the user after asking the system to open `name`, on
/// Linux: an error if no app is set for the file, a hint if the default
/// video player lacks the decoders.
pub(crate) fn check(name: &str) -> Check {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_file_name() {
        let text = "[Desktop Entry]\nName[de]=Videos\nName=Videos\nExec=x\n[Desktop Action new]\nName=New\n";
        assert_eq!(name_from_desktop_file(text), Some("Videos".to_owned()));
        assert_eq!(name_from_desktop_file("[Other]\nName=X\n"), None);
    }

    #[test]
    fn libav_plugin_detection() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        assert!(!gstreamer_has_libav_in(&dirs));
        std::fs::write(dir.path().join("libgstlibav.so"), b"").unwrap();
        assert!(gstreamer_has_libav_in(&dirs));
    }
}
