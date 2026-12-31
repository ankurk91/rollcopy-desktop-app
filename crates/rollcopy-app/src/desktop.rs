//! Handing things to the desktop.

use std::path::Path;

/// Opens a file with its default app, or a folder in the file manager:
/// `xdg-open`, or Explorer on Windows (which also asks which app to use
/// when none is set).
pub(crate) const OPENER: &str = if cfg!(windows) {
    "explorer"
} else {
    "xdg-open"
};

/// `path` as [`OPENER`] needs it. Explorer misreads `/` (it opens an empty
/// default folder), which Windows' file functions accept.
pub(crate) fn opener_arg(path: &Path) -> std::ffi::OsString {
    if cfg!(windows) {
        path.to_string_lossy().replace('/', "\\").into()
    } else {
        path.as_os_str().to_owned()
    }
}

/// Whether [`OPENER`]'s exit code tells success from failure. Explorer's
/// doesn't: it often returns 1 after opening the file fine.
pub(crate) const OPENER_EXIT_CODE_MEANS_SOMETHING: bool = !cfg!(windows);

/// Opens the file manager at `file`'s folder, with the file selected where
/// that works well. Windows: Explorer `/select`. Linux:
/// `org.freedesktop.FileManager1.ShowItems` (Nautilus, Dolphin…); Nemo
/// (Linux Mint) answers ShowItems by starting `nemo <file>`, which took a
/// long time to show a window, so with Nemo the folder is simply opened.
/// Doesn't block.
pub fn show_in_folder(file: &Path) {
    let file = file.to_path_buf();
    std::thread::spawn(move || show_in_folder_now(&file));
}

/// Explorer with the file selected. Explorer reads its own command line,
/// so the path is quoted by hand.
#[cfg(windows)]
fn show_in_folder_now(file: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer")
        .raw_arg(format!(
            "/select,\"{}\"",
            opener_arg(file).to_string_lossy()
        ))
        .status();
}

#[cfg(unix)]
fn show_in_folder_now(file: &Path) {
    if crate::flatpak::active() {
        // The sandbox can't reach the file manager directly; the
        // portal opens the folder with the file selected.
        if let Err(e) = portal_open_directory(file) {
            crate::applog!("show in folder: portal failed ({e}); opening the folder");
            if let Some(dir) = file.parent() {
                open_now(dir);
            }
        }
        return;
    }
    let selected = !file_manager_is_nemo() && show_items(file);
    if !selected && let Some(dir) = file.parent() {
        open_now(dir);
    }
}

/// Asks the desktop portal to show `file` in its folder
/// (`org.freedesktop.portal.OpenURI.OpenDirectory`). The file is passed as
/// an open file descriptor, so the portal sees the host's real file, not
/// the sandbox's view of it.
#[cfg(unix)]
fn portal_open_directory(file: &Path) -> Result<(), String> {
    use std::collections::HashMap;
    use zbus::zvariant::{Fd, Value};
    let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| e.to_string())?;
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.OpenURI"),
            "OpenDirectory",
            &("", Fd::from(&f), options),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    })
}

/// Whether the FileManager1 service belongs to Nemo (or nemo-desktop).
#[cfg(unix)]
fn file_manager_is_nemo() -> bool {
    let out = std::process::Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus.GetConnectionUnixProcessID",
            "string:org.freedesktop.FileManager1",
        ])
        .output();
    let Ok(out) = out else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let pid = text
        .split_whitespace()
        .skip_while(|w| *w != "uint32")
        .nth(1)
        .and_then(|p| p.parse::<u32>().ok());
    pid.and_then(|p| std::fs::read_to_string(format!("/proc/{p}/comm")).ok())
        .is_some_and(|comm| comm.trim().starts_with("nemo"))
}

/// Opens a file with its default app, or a folder in the file manager.
/// Doesn't block: the opener is waited for on a thread, so it doesn't linger
/// as a zombie.
pub fn open(path: &Path) {
    let path = path.to_path_buf();
    std::thread::spawn(move || open_now(&path));
}

/// [`open`], waiting for [`OPENER`] to exit.
fn open_now(path: &Path) {
    let _ = std::process::Command::new(OPENER)
        .arg(opener_arg(path))
        .status();
}

#[cfg(unix)]
fn show_items(file: &Path) -> bool {
    let uri = file_uri(file);
    std::process::Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!("array:string:{uri}"))
        .arg("string:")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `file://` URI for an absolute path, percent-encoding what URIs don't
/// allow (spaces, `#`, `%`, non-ASCII…). Commas would end a dbus-send
/// array item, so they're encoded too.
#[cfg(unix)]
fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::file_uri;
    use std::path::Path;

    #[test]
    fn uris_are_encoded() {
        assert_eq!(
            file_uri(Path::new(
                "/home/me/Pictures/My iPhone/2026/11/IMG_0001 (2).JPG"
            )),
            "file:///home/me/Pictures/My%20iPhone/2026/11/IMG_0001%20%282%29.JPG"
        );
        assert_eq!(file_uri(Path::new("/a,b/é")), "file:///a%2Cb/%C3%A9");
    }
}
