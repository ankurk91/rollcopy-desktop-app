//! Kinds (Photos, Videos, Portraits…, in the sidebar) and Copied / Not
//! copied (above the grid): their counts and the list of items the grid
//! shows. What each filter, search
//! and sort means is in rollcopy-library, with its tests.

use gpui_kit::*;
pub(crate) use rollcopy_library::{Filter, Query, Sort, SortKey, SyncFilter, is_new, sort_items};

use crate::tree::Selection;
use crate::view::*;

impl MainView {
    /// Rebuilds the counts: each kind in the whole library (the sidebar's
    /// rows, like All Media's count), and copied / not copied for what the
    /// grid shows. Copied state comes from [`MainView::refresh_copied`];
    /// items not checked yet count as not copied.
    pub(crate) fn recount(&mut self) {
        let (sel, filter) = (self.selection, self.filter);
        let show_hidden = self.config.library.show_hidden;
        let LibState::Loaded { library, tree } = &self.library else {
            self.filter_counts = [0; Filter::ALL.len()];
            self.sync_counts = [0; 3];
            return;
        };
        let mut counts = [0; Filter::ALL.len()];
        let mut sync = [0; 3];
        let query = Query::new(&self.query);
        for a in library.assets.iter() {
            if !tree.contains(Selection::All, a, show_hidden) {
                continue;
            }
            for (n, f) in counts.iter_mut().zip(Filter::ALL) {
                if f.matches(a) {
                    *n += 1;
                }
            }
            if !(tree.contains(sel, a, show_hidden) && query.matches(a) && filter.matches(a)) {
                continue;
            }
            let copied = self.is_copied(&a.device_path());
            sync[SyncFilter::All.count_index()] += 1;
            let which = if copied {
                SyncFilter::Copied
            } else {
                SyncFilter::NotCopied
            };
            sync[which.count_index()] += 1;
        }
        self.filter_counts = counts;
        self.sync_counts = sync;
        self.new_count = if self.copied_for.is_some() {
            library
                .assets
                .iter()
                .filter(|a| is_new(a, &self.in_dest))
                .count()
        } else {
            0
        };
        self.counts_dirty = false;
    }

    /// Rebuilds the grid's item list after the tree selection, filter or
    /// library changed. Clears the multi-selection (it belongs to a view).
    pub(crate) fn recompute_visible(&mut self) {
        self.recount();
        let (sel, filter, sync) = (self.selection, self.filter, self.sync_filter);
        let show_hidden = self.config.library.show_hidden;
        let LibState::Loaded { library, tree } = &self.library else {
            self.visible.clear();
            return;
        };
        let query = Query::new(&self.query);
        let mut visible: Vec<usize> = library
            .assets
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                tree.contains(sel, a, show_hidden)
                    && query.matches(a)
                    && filter.matches(a)
                    && sync.matches(self.is_copied(&a.device_path()))
            })
            .map(|(i, _)| i)
            .collect();
        let assets = self.assets();
        sort_items(assets, &mut visible, self.sort);
        self.visible = visible;
        self.selected.clear();
        self.anchor = None;
        self.focused = self.visible.first().copied();
        self.visible_gen += 1;
        self.grid_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// Whether the item with this device path is known to be copied.
    pub(crate) fn is_copied(&self, key: &str) -> bool {
        matches!(self.in_dest.get(key), Some(Some(_)))
    }
}
