//! "Open": a copy of the item in a session folder, handed to the system's
//! app.

use std::path::Path;

use rollcopy_device::DeviceError;

use super::full::part_path;
use super::{Conn, connect};

pub(super) async fn open_file(
    conn: &mut Option<Conn>,
    udid: &str,
    device_path: &str,
    name: &str,
    dir: &Path,
) -> Result<(Option<String>, Option<String>), DeviceError> {
    // HEIC is shown as a JPG: many image viewers (Mint's Xviewer among
    // them) can't read HEIC at all.
    let is_heic = name
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif"));
    let shown_name = if is_heic {
        format!("{}.jpg", name.rsplit_once('.').map_or(name, |(s, _)| s))
    } else {
        name.to_owned()
    };
    // Find out first whether anything can open it (no point copying a
    // large video otherwise), and whether it can likely play it.
    let file_name = shown_name.clone();
    let check = tokio::task::spawn_blocking(move || crate::players::check(&file_name))
        .await
        .map_err(|e| DeviceError::Other(e.to_string()))?;
    let (app, hint) = match check {
        crate::players::Check::NoApp { error } => return Err(DeviceError::Other(error)),
        crate::players::Check::Fine { app } => (app, None),
        crate::players::Check::MayNotPlay { app, hint } => (app, Some(hint)),
    };
    tokio::fs::create_dir_all(dir).await?;
    let dest = dir.join(name);
    let fs = connect(conn, udid).await?;
    let size = fs.stat(device_path).await?.size;
    let have = tokio::fs::metadata(&dest).await.map(|m| m.len()).ok();
    if have != Some(size) {
        let part = part_path(&dest);
        fs.copy_to_local(device_path, &part, |_| {}).await?;
        tokio::fs::rename(&part, &dest).await?;
    }
    let shown = if is_heic {
        let jpg = dir.join(&shown_name);
        if !tokio::fs::try_exists(&jpg).await.unwrap_or(false) {
            let (src, out) = (dest.clone(), part_path(&jpg));
            let converted = tokio::task::spawn_blocking(move || {
                rollcopy_convert::heic_to_jpeg(&src, &out, rollcopy_convert::DEFAULT_JPEG_QUALITY)
            })
            .await
            .map_err(|e| DeviceError::Other(e.to_string()))?;
            converted.map_err(|e| DeviceError::Other(e.to_string()))?;
            tokio::fs::rename(part_path(&jpg), &jpg).await?;
        }
        jpg
    } else {
        dest
    };
    let status = tokio::process::Command::new(crate::desktop::OPENER)
        .arg(crate::desktop::opener_arg(&shown))
        .status()
        .await?;
    if crate::desktop::OPENER_EXIT_CODE_MEANS_SOMETHING && !status.success() {
        return Err(DeviceError::Other(crate::players::xdg_open_error(
            name,
            status.code(),
        )));
    }
    Ok((app, hint))
}
