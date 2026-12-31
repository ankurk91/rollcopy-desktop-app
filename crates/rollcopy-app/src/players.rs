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

#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod windows;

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

#[cfg(unix)]
pub(crate) use linux::check;
#[cfg(windows)]
pub(crate) use windows::check;

/// The check on Windows: a hint for videos when neither the HEVC
/// extension nor a player with its own decoders is there. `prog_id` is
/// the default app for the file's extension (`VLC.mp4`), if one is set.
// Pure, so its test runs on Linux too.
#[cfg_attr(unix, allow(dead_code))]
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
}
