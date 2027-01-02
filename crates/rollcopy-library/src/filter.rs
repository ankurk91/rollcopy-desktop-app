//! What the grid shows: the kinds (the sidebar's Photos, Videos… rows,
//! PLAN §6), the copied-state chips and the search box.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::{Asset, MediaKind};

/// Kinds of item, shown as places in the sidebar under All Media (PLAN §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Photos,
    Videos,
    Favorites,
    Live,
    Portraits,
    Selfies,
    SlowMo,
    Cinematic,
    Screenshots,
}

impl Filter {
    pub const ALL: [Filter; 10] = [
        Filter::All,
        Filter::Photos,
        Filter::Videos,
        Filter::Favorites,
        Filter::Live,
        Filter::Portraits,
        Filter::Selfies,
        Filter::SlowMo,
        Filter::Cinematic,
        Filter::Screenshots,
    ];

    pub fn count_index(self) -> usize {
        self as usize
    }

    pub fn matches(self, a: &Asset) -> bool {
        match self {
            Filter::All => true,
            Filter::Photos => a.kind == MediaKind::Photo,
            Filter::Videos => a.kind == MediaKind::Video,
            Filter::Favorites => a.favorite,
            Filter::Live => a.live_photo,
            Filter::Portraits => a.portrait,
            Filter::SlowMo => a.slow_mo,
            Filter::Cinematic => a.cinematic,
            Filter::Screenshots => a.screenshot,
            Filter::Selfies => a.is_selfie(),
        }
    }

    /// Name shown in the chip's tooltip and the empty state.
    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Photos => "Photos",
            Filter::Videos => "Videos",
            Filter::Favorites => "Favourites",
            Filter::Live => "Live Photos",
            Filter::Portraits => "Portraits",
            Filter::SlowMo => "Slo-mo",
            Filter::Cinematic => "Cinematic",
            Filter::Screenshots => "Screenshots",
            Filter::Selfies => "Selfies",
        }
    }
}

/// Copied-state chips: is the item already in the Save-to folder?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncFilter {
    #[default]
    All,
    Copied,
    NotCopied,
}

impl SyncFilter {
    /// Its count's position in a `[usize; 3]` of counts.
    pub fn count_index(self) -> usize {
        self as usize
    }

    pub fn matches(self, copied: bool) -> bool {
        match self {
            SyncFilter::All => true,
            SyncFilter::Copied => copied,
            SyncFilter::NotCopied => !copied,
        }
    }
}

/// Not copied yet, and allowed in "Copy new": no Hidden or Recently Deleted
/// items, and only once the copied-state scan has an answer for it.
pub fn is_new(a: &Asset, in_dest: &HashMap<String, Option<PathBuf>>) -> bool {
    !a.trashed && !a.hidden && matches!(in_dest.get(&a.device_path()), Some(None))
}

/// The search box: every word must appear (case-insensitive) in the file
/// name, caption, a keyword, place, an album, the app that saved it or the
/// camera, or start one of the words the phone's own search knows the item
/// by ("dog", "beach", text in the photo). Empty matches everything.
pub struct Query(Vec<String>);

impl Query {
    pub fn new(text: &str) -> Self {
        Self(text.split_whitespace().map(str::to_lowercase).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, a: &Asset) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let mut hay = a.filename.to_lowercase();
        let extras = [&a.caption, &a.place, &a.source_app, &a.camera];
        for extra in extras
            .into_iter()
            .flatten()
            .chain(&a.keywords)
            .chain(&a.albums)
        {
            hay.push('\n');
            hay.push_str(&extra.to_lowercase());
        }
        self.0
            .iter()
            .all(|w| hay.contains(w.as_str()) || starts_a_word(&a.phone_labels, w))
    }
}

/// Whether a word in `words` (single spaces between) starts with `prefix`:
/// "car" finds "cars" but not "scarf". The phone's labels are many, so
/// matching inside words would turn up too much.
fn starts_a_word(words: &str, prefix: &str) -> bool {
    !prefix.is_empty()
        && words
            .match_indices(prefix)
            .any(|(i, _)| i == 0 || words.as_bytes()[i - 1] == b' ')
}

#[cfg(test)]
mod tests {
    use super::{Filter, Query, SyncFilter};
    use crate::{Asset, MediaKind};
    use chrono::{TimeZone, Utc};

    fn item(name: &str, kind: MediaKind, secs: Option<i64>) -> Asset {
        let mut a = Asset::new("DCIM/100APPLE", name, kind);
        a.captured = secs.map(|s| Utc.timestamp_opt(s, 0).unwrap());
        a
    }

    #[test]
    fn kinds_match_their_items() {
        let mut photo = item("IMG_0001.HEIC", MediaKind::Photo, Some(1));
        let mut video = item("IMG_0002.MOV", MediaKind::Video, Some(2));
        assert!(Filter::Photos.matches(&photo) && !Filter::Photos.matches(&video));
        assert!(Filter::Videos.matches(&video) && !Filter::Videos.matches(&photo));
        for f in [Filter::Portraits, Filter::SlowMo, Filter::Cinematic] {
            assert!(!f.matches(&photo) && !f.matches(&video), "{f:?}");
        }
        photo.portrait = true;
        video.slow_mo = true;
        assert!(Filter::Portraits.matches(&photo) && Filter::SlowMo.matches(&video));
        video.slow_mo = false;
        video.cinematic = true;
        assert!(Filter::Cinematic.matches(&video) && !Filter::SlowMo.matches(&video));
        assert!(Filter::All.matches(&photo) && Filter::All.matches(&video));
        assert!(SyncFilter::Copied.matches(true) && !SyncFilter::Copied.matches(false));
        assert!(SyncFilter::NotCopied.matches(false) && SyncFilter::All.matches(true));
    }

    #[test]
    fn search_matches_every_word_anywhere() {
        let mut a = item("IMG_0042.HEIC", MediaKind::Photo, Some(1));
        a.place = Some("1 Example Street, Springfield".into());
        a.albums = vec!["Holiday 2026".into()];
        a.source_app = Some("Snapchat".into());
        assert!(Query::new("").matches(&a));
        assert!(Query::new("img_0042").matches(&a));
        assert!(Query::new("0042 heic").matches(&a));
        assert!(Query::new("springfield").matches(&a));
        assert!(Query::new("holiday snap").matches(&a));
        assert!(!Query::new("holiday whatsapp").matches(&a));
        assert!(!Query::new("IMG_0043").matches(&a));
        assert!(Query::new("   ").is_empty());
    }

    #[test]
    fn search_finds_captions_and_keywords() {
        let mut a = item("IMG_0042.HEIC", MediaKind::Photo, Some(1));
        a.caption = Some("Sunset at the lake\nfrom the pier".into());
        a.keywords = vec!["Beach".into(), "travel".into()];
        assert!(Query::new("lake pier").matches(&a));
        assert!(Query::new("beach TRAVEL").matches(&a));
        assert!(Query::new("sunset beach").matches(&a));
        assert!(!Query::new("mountain").matches(&a));
    }

    #[test]
    fn search_finds_the_phones_own_labels_by_word_start() {
        let mut a = item("IMG_0042.HEIC", MediaKind::Photo, Some(1));
        a.phone_labels = "animal beach cars dog open".into();
        assert!(Query::new("dog").matches(&a));
        assert!(Query::new("Beach DOG").matches(&a));
        assert!(Query::new("car").matches(&a));
        assert!(Query::new("anim heic").matches(&a));
        // Inside a word doesn't count: "ars" isn't "cars".
        assert!(!Query::new("ars").matches(&a));
        assert!(!Query::new("dog cat").matches(&a));
    }
}
