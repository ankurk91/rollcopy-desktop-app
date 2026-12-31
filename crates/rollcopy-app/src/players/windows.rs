//! The HEVC extension and default apps, from the registry. Windows has
//! Photos and Media Player, and asks which app to use when none is set;
//! only HEVC may be missing.

use windows_registry::CURRENT_USER;

use super::Check;

/// Store apps installed for this user, one subkey per package
/// (`Microsoft.HEVCVideoExtension_2.1…_x64__8wekyb3d8bbwe`). The paid
/// extension and the free one PC makers ship differ by a final `s`.
const PACKAGES: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

fn hevc_extension_installed() -> bool {
    CURRENT_USER.open(PACKAGES).ok().is_some_and(|key| {
        key.keys()
            .is_ok_and(|mut names| names.any(|n| n.starts_with("Microsoft.HEVCVideoExtension")))
    })
}

/// The default app the user picked for this file's extension.
fn default_prog_id(name: &str) -> Option<String> {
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

/// What to tell the user after asking the system to open `name`, on Windows.
pub(crate) fn check(name: &str) -> Check {
    super::windows_check(
        name,
        hevc_extension_installed(),
        default_prog_id(name).as_deref(),
    )
}
