//! Details for bug reports: shown in About ("Copy debug info") and filled
//! into the GitHub issue form by *Report an Issue*. Nothing personal: no
//! device name, serial, UDID, paths or file names.

use crate::update;

/// Longest issue link built. Browsers and GitHub cope with more, but some
/// launchers and proxies cut URLs near 2,000 characters.
const MAX_URL: usize = 2000;
/// Longest single value put in the link.
const MAX_VALUE: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugInfo {
    pub version: String,
    pub os: String,
    pub desktop: String,
    /// usbmuxd's version (Linux) or Apple Mobile Device Service's state
    /// (Windows).
    pub phone_service: String,
    pub ffmpeg: String,
    /// Model and iOS version, or "not connected".
    pub phone: String,
}

/// usbmuxd's version (Linux), or whether Apple Mobile Device Service is
/// there (Windows).
fn phone_service() -> String {
    if cfg!(windows) {
        let state = if rollcopy_device::phone_service_installed() {
            "running"
        } else {
            "not found"
        };
        format!("Apple Mobile Device Service {state}")
    } else {
        tool_version("usbmuxd", "--version", |l| l.to_owned())
    }
}

/// The distribution's name, e.g. "Ubuntu 24.04.1 LTS".
#[cfg(unix)]
fn os_name() -> Option<String> {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim_matches('"').to_owned())
        })
}

/// E.g. "Windows 11 24H2 (build 26100)". The registry's `ProductName` still
/// says "Windows 10" on Windows 11, so the build number decides.
#[cfg(windows)]
fn os_name() -> Option<String> {
    let key = windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .ok()?;
    let build: u32 = key.get_string("CurrentBuildNumber").ok()?.parse().ok()?;
    let name = if build >= 22000 {
        "Windows 11"
    } else {
        "Windows 10"
    };
    Some(match key.get_string("DisplayVersion") {
        Ok(v) if !v.is_empty() => format!("{name} {v} (build {build})"),
        _ => format!("{name} (build {build})"),
    })
}

/// The desktop and session type, e.g. "X-Cinnamon (x11)" (Linux only; the
/// form's field says so).
fn desktop_session() -> String {
    if cfg!(unix) {
        format!(
            "{} ({})",
            std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into()),
            std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into())
        )
    } else {
        "n/a".to_owned()
    }
}

impl DebugInfo {
    /// Collects the details. Runs `usbmuxd --version` and `ffmpeg -version`,
    /// so call it off the UI thread when it matters.
    pub fn collect(phone: Option<String>) -> Self {
        let os = os_name().unwrap_or_else(|| "unknown".into());
        Self {
            version: format!("{} ({})", update::current_version(), crate::about::GIT_HASH),
            os,
            desktop: desktop_session(),
            phone_service: phone_service(),
            ffmpeg: tool_version("ffmpeg", "-version", |l| {
                // "ffmpeg version 6.1.1-3ubuntu5 Copyright …" → "6.1.1-3ubuntu5"
                l.split_whitespace().nth(2).unwrap_or(l).to_owned()
            }),
            phone: phone.unwrap_or_else(|| "not connected".into()),
        }
    }

    pub fn text(&self) -> String {
        format!(
            "Rollcopy {}\nOS: {}\nDesktop: {}\nPhone service: {}\nffmpeg: {}\nPhone: {}\nLog: {}",
            self.version,
            self.os,
            self.desktop,
            self.phone_service,
            self.ffmpeg,
            self.phone,
            home_relative(
                &crate::paths::app_dirs().log(),
                crate::paths::home_dir().as_deref()
            )
        )
    }

    /// A "new issue" link that opens the bug-report form with these details
    /// filled in (GitHub fills issue-form fields from query parameters named
    /// after their ids), and `what` in "What happened?". Kept under
    /// [`MAX_URL`] characters.
    pub fn issue_url(&self, what: Option<&str>) -> String {
        let mut url = format!("{}?template=bug_report.yml", update::ISSUES_URL);
        let what = what.map(str::to_owned).unwrap_or_default();
        for (id, value) in [
            ("what-happened", &what),
            ("version", &self.version),
            ("os", &self.os),
            ("desktop", &self.desktop),
            ("phone", &self.phone),
            // The form's field id predates Windows; renaming it would break
            // links from older versions.
            ("usbmuxd", &self.phone_service),
            ("ffmpeg", &self.ffmpeg),
        ] {
            if value.is_empty() {
                continue;
            }
            let value: String = value.chars().take(MAX_VALUE).collect();
            let param = format!("&{id}={}", encode(&value));
            if url.len() + param.len() > MAX_URL {
                break;
            }
            url.push_str(&param);
        }
        url
    }
}

fn tool_version(cmd: &str, arg: &str, pick: impl Fn(&str) -> String) -> String {
    // The bundled ffmpeg when there is one, as the app itself runs it.
    let program = if cmd == "ffmpeg" {
        rollcopy_convert::tool_path(cmd)
    } else {
        cmd.into()
    };
    let mut command = std::process::Command::new(program);
    rollcopy_convert::no_console_window(&mut command);
    command
        .arg(arg)
        .output()
        .ok()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout).to_string()
                + &String::from_utf8_lossy(&o.stderr);
            let line = text.lines().next()?.trim().to_owned();
            (!line.is_empty()).then(|| pick(&line))
        })
        .unwrap_or_else(|| "not found".into())
}

/// Percent-encodes a query value (RFC 3986 unreserved characters kept).
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `path` with the home folder shown as `~`, so the user name isn't in the
/// report (review S7).
fn home_relative(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{DebugInfo, MAX_URL, encode, home_relative};
    use std::path::Path;

    #[test]
    fn log_path_hides_the_user_name() {
        let log = Path::new("/home/someone/.local/state/rollcopy/rollcopy.log");
        // `~` and the system's separator, then the rest as it was.
        assert_eq!(
            home_relative(log, Some(Path::new("/home/someone"))),
            format!(
                "~{}.local/state/rollcopy/rollcopy.log",
                std::path::MAIN_SEPARATOR
            )
        );
        assert_eq!(
            home_relative(
                Path::new("/var/log/x.log"),
                Some(Path::new("/home/someone"))
            ),
            "/var/log/x.log"
        );
    }

    fn info() -> DebugInfo {
        DebugInfo {
            version: "0.1.0 (abc1234)".into(),
            os: "Ubuntu 24.04.1 LTS".into(),
            desktop: "GNOME (wayland)".into(),
            phone_service: "usbmuxd 1.1.1".into(),
            ffmpeg: "6.1.1-3ubuntu5".into(),
            phone: "iPhone 15 on iOS 26.1 (23B85)".into(),
        }
    }

    #[test]
    fn link_fills_the_form() {
        let url = info().issue_url(None);
        assert!(url.starts_with(
            "https://github.com/ankurk91/rollcopy-desktop-app/issues/new?template=bug_report.yml&"
        ));
        assert!(url.contains("&version=0.1.0%20%28abc1234%29"));
        assert!(url.contains("&os=Ubuntu%2024.04.1%20LTS"));
        assert!(url.contains("&phone=iPhone%2015%20on%20iOS%2026.1%20%2823B85%29"));
    }

    #[test]
    fn link_says_what_happened() {
        let url = info().issue_url(Some("Rollcopy closed unexpectedly."));
        assert!(url.contains("&what-happened=Rollcopy%20closed%20unexpectedly."));
        assert!(!info().issue_url(None).contains("what-happened"));
    }

    #[test]
    fn link_stays_short() {
        let mut i = info();
        let long = "é".repeat(5000);
        i.os = long.clone();
        i.desktop = long.clone();
        i.phone = long.clone();
        i.phone_service = long.clone();
        i.ffmpeg = long;
        let url = i.issue_url(None);
        assert!(url.len() <= MAX_URL, "{}", url.len());
        assert!(url.contains("&version="));
    }

    #[test]
    fn encoding() {
        assert_eq!(encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }
}
