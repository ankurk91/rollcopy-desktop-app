//! The cache and state folders the worker writes to, and where on the
//! phone a thumbnail is.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rollcopy_library::Asset;

/// The worker's folders: the cache root and the state folder (for the
/// failure history); see [`crate::paths::AppDirs`] for where they are.
#[derive(Debug, Clone)]
pub struct CachePaths {
    pub root: PathBuf,
    pub state: PathBuf,
}

impl CachePaths {
    pub fn staging(&self) -> PathBuf {
        self.root.join("staging")
    }

    pub fn history(&self) -> PathBuf {
        self.state.join("history.sqlite")
    }

    pub fn db(&self, udid: &str) -> PathBuf {
        self.root.join("db").join(udid)
    }

    /// Local thumbnail for an asset: `thumbs/<udid>/<dir>/<file>.jpg`, or
    /// `<file>.e<edit time>.jpg` for edited items, so editing a photo on the
    /// phone after it was cached gives it a fresh thumbnail.
    pub fn thumb(&self, udid: &str, a: &Asset) -> PathBuf {
        let name = if a.is_edited() {
            format!("{}.e{}.jpg", a.filename, a.edited_at.unwrap_or(0))
        } else {
            format!("{}.jpg", a.filename)
        };
        self.root
            .join("thumbs")
            .join(udid)
            .join(&a.directory)
            .join(name)
    }

    /// Blurred copy of a Hidden-album item's thumbnail, shown until the user
    /// chooses to see it: `thumbs/<udid>/<dir>/<file>.veil.jpg`.
    pub fn veil(&self, udid: &str, a: &Asset) -> PathBuf {
        let thumb = self.thumb(udid, a);
        thumb.with_extension("veil.jpg")
    }

    /// Screen-sized image for the viewer: `view/<udid>/<dir>/<file>[.e<edit>].jpg`
    /// (other formats keep their extension and are shown as they are).
    /// Cleared at startup and quit.
    pub fn view(&self, udid: &str, a: &Asset) -> PathBuf {
        let plan = a.save_plan();
        let ext = match plan.from_ext.as_str() {
            "HEIC" | "HEIF" | "JPG" | "JPEG" | "PNG" => "jpg".to_owned(),
            other => other.to_ascii_lowercase(),
        };
        let name = match (a.is_edited(), a.edited_at) {
            (true, t) => format!("{}.e{}.{ext}", a.stem(), t.unwrap_or(0)),
            (false, _) => format!("{}.{ext}", a.stem()),
        };
        self.root
            .join("view")
            .join(udid)
            .join(&a.directory)
            .join(name)
    }

    pub fn open_dir(&self) -> PathBuf {
        self.root.join("open")
    }

    /// Deletes cached thumbnails under `thumbs/<udid>/` that aren't in
    /// `keep`: items gone from the phone, and the old copy left each time
    /// an item is edited again (review P7). Files still being written
    /// (`.part`) are left alone. Blocking; run it off the UI thread.
    pub fn prune_thumbs(&self, udid: &str, keep: &HashSet<PathBuf>) -> usize {
        fn walk(dir: &Path, keep: &HashSet<PathBuf>, removed: &mut usize) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for e in entries.flatten() {
                let path = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => {
                        walk(&path, keep, removed);
                        // Gone if now empty; kept otherwise.
                        let _ = std::fs::remove_dir(&path);
                    }
                    Ok(t) if t.is_file() => {
                        let busy = path.extension().is_some_and(|x| x == "part");
                        if !busy && !keep.contains(&path) && std::fs::remove_file(&path).is_ok() {
                            *removed += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut removed = 0;
        walk(&self.root.join("thumbs").join(udid), keep, &mut removed);
        removed
    }

    /// Folder for one item's files opened with *Open*:
    /// `open/<udid>/<dir>/<file>[.e<edited_at>]/`. iOS reuses `IMG_0001`
    /// in each `DCIM/1xxAPPLE` folder, and an edit on the phone changes
    /// the file, so a cache keyed by name alone showed the wrong photo
    /// (review C3). The file keeps its own name inside, for the viewer's
    /// title.
    pub fn open_for(&self, udid: &str, a: &Asset) -> PathBuf {
        let name = match (a.is_edited(), a.edited_at) {
            (true, t) => format!("{}.e{}", a.filename, t.unwrap_or(0)),
            (false, _) => a.filename.clone(),
        };
        let mut dir = self.open_dir().join(udid);
        // Part by part: the phone's `DCIM/100APPLE` kept its `/` on
        // Windows, which Explorer misreads (it showed an empty folder).
        dir.extend(a.directory.split('/').filter(|p| !p.is_empty()));
        dir.join(name)
    }
}

/// Phone path of iOS's thumbnail for an asset. Present for every item on
/// iOS 27 (checked 2026-11-12: every item had one); 480×360 for photos, 640×360 for videos.
pub fn phone_thumb_path(a: &Asset) -> String {
    format!(
        "/PhotoData/Thumbnails/V2/{}/{}/5005.JPG",
        a.directory, a.filename
    )
}

impl CachePaths {
    /// Makes the cache and state folders private, and clears what is only
    /// kept for one session: viewer images, opened files, and a database
    /// copy or staging files left by a crash (audit SEC-02, REL-09). Called
    /// at startup, under the single-instance lock, and at quit.
    pub fn tidy(&self) {
        let _ = crate::config::create_private_dir(&self.root);
        let _ = crate::config::create_private_dir(&self.state);
        for dir in [
            self.root.join("view"),
            self.open_dir(),
            self.staging(),
            self.root.join("db"),
        ] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CachePaths;
    use rollcopy_library::{Asset, MediaKind};
    use std::path::PathBuf;

    /// Review C3: two `IMG_0001.HEIC` in different DCIM folders, and the
    /// same item before and after an edit, never share an Open folder.
    /// Only thumbnails of current items (and their blurred copies) stay;
    /// a thumbnail being written stays too (review P7).
    #[test]
    fn prune_keeps_current_thumbnails() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = CachePaths {
            root: tmp.path().to_path_buf(),
            state: tmp.path().join("state"),
        };
        let mut a = Asset::new("DCIM/100APPLE", "IMG_0001.HEIC", MediaKind::Photo);
        a.edited_render = Some("/x/FullSizeRender.heic".into());
        a.edited_at = Some(2);
        let mut old_edit = a.clone();
        old_edit.edited_at = Some(1);
        let gone = Asset::new("DCIM/101APPLE", "IMG_0009.JPG", MediaKind::Photo);
        let keep_thumb = paths.thumb("u", &a);
        let keep_veil = paths.veil("u", &a);
        let stale = [paths.thumb("u", &old_edit), paths.thumb("u", &gone)];
        let busy = keep_thumb.with_extension("part");
        for f in stale.iter().chain([&keep_thumb, &keep_veil, &busy]) {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let keep: std::collections::HashSet<_> = [keep_thumb.clone(), keep_veil.clone()].into();
        assert_eq!(paths.prune_thumbs("u", &keep), 2);
        assert!(keep_thumb.exists() && keep_veil.exists() && busy.exists());
        assert!(stale.iter().all(|f| !f.exists()));
        // The emptied folder of the removed item is gone too.
        assert!(!stale[1].parent().unwrap().exists());
    }

    #[test]
    fn open_cache_is_per_item_and_edit() {
        let paths = CachePaths {
            root: PathBuf::from("/c"),
            state: PathBuf::from("/s"),
        };
        let a = Asset::new("DCIM/100APPLE", "IMG_0001.HEIC", MediaKind::Photo);
        let b = Asset::new("DCIM/101APPLE", "IMG_0001.HEIC", MediaKind::Photo);
        assert_eq!(
            paths.open_for("u", &a),
            PathBuf::from("/c/open/u/DCIM/100APPLE/IMG_0001.HEIC")
        );
        assert_ne!(paths.open_for("u", &a), paths.open_for("u", &b));
        // The phone's folder is split into parts, so no part keeps a `/`
        // (Explorer misreads one on Windows).
        let parts: Vec<_> = paths
            .open_for("u", &a)
            .iter()
            .map(|c| c.to_string_lossy().into_owned())
            .collect();
        assert!(parts.contains(&"100APPLE".to_owned()), "{parts:?}");
        assert!(
            !parts.iter().any(|p| p.len() > 1 && p.contains('/')),
            "{parts:?}"
        );

        let mut edited = a.clone();
        edited.edited_render = Some(
            "/PhotoData/Mutations/DCIM/100APPLE/IMG_0001/Adjustments/FullSizeRender.heic".into(),
        );
        edited.edited_at = Some(1_700_000_000);
        let mut edited_again = edited.clone();
        edited_again.edited_at = Some(1_700_000_500);
        assert_ne!(paths.open_for("u", &edited), paths.open_for("u", &a));
        assert_ne!(
            paths.open_for("u", &edited),
            paths.open_for("u", &edited_again)
        );
        // Everything stays under `open/`, which is cleared at start and quit.
        assert!(paths.open_for("u", &edited).starts_with(paths.open_dir()));
    }
}
