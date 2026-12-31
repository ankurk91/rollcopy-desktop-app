//! Reads the Photos library (`PhotoData/Photos.sqlite`) into an item model,
//! falling back to plain `DCIM/` browsing. No UI dependency.

mod asset;
mod filter;
mod load;
pub mod phone_search;
pub mod photos_db;
mod sort;

pub use asset::{
    Asset, MediaKind, SavePlan, is_windows_reserved, kind_from_extension, mov_to_mp4,
    set_mov_to_mp4,
};
pub use filter::{Filter, Query, SyncFilter, is_new};
pub use load::{
    Library, Source, apply_edits, fetch_photos_db, load, remove_photos_db, scan_dcim, scan_edits,
};
pub use sort::{Sort, SortKey, sort_items};
