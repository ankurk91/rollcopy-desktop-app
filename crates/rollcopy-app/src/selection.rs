//! Selecting items in the grid and list: click, Ctrl+click, Shift+click
//! (PLAN §6), arrow keys and Select all. Keys are device paths.

use gpui_kit::*;

use crate::view::MainView;

/// Mouse handlers shared by grid tiles and list rows: click selects
/// (double-click opens), right-click selects for the menu.
pub(crate) trait ItemClicks {
    fn item_clicks(self, pos: usize, cx: &mut Context<MainView>) -> Self;
}

impl ItemClicks for Stateful<Div> {
    fn item_clicks(self, pos: usize, cx: &mut Context<MainView>) -> Self {
        self.on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            this.click_tile(pos, ev.modifiers(), ev.click_count());
            window.focus(&this.focus, cx);
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, window, cx| {
                this.right_press_item(pos);
                window.focus(&this.focus, cx);
                cx.notify();
            }),
        )
    }
}

impl MainView {
    /// Device paths of the items at `idxs` (indexes into the library).
    fn keys_of(&self, idxs: &[usize]) -> Vec<String> {
        let assets = self.assets();
        idxs.iter().map(|&i| assets[i].device_path()).collect()
    }

    /// Click, Ctrl+click, Shift+click selection (PLAN §6). A double-click
    /// opens a photo in the viewer and a video in the system's player.
    pub(crate) fn click_tile(&mut self, pos: usize, mods: Modifiers, clicks: usize) {
        let Some(&idx) = self.visible.get(pos) else {
            return;
        };
        self.focused = Some(idx);
        self.preview_open = true;
        self.clear_status();
        if clicks >= 2 {
            self.activate_focused();
            return;
        }
        let key = self.assets()[idx].device_path();
        if mods.shift
            && let Some(anchor) = self.anchor
        {
            let (lo, hi) = (anchor.min(pos), anchor.max(pos));
            if !mods.control {
                self.selected.clear();
            }
            let keys = self.keys_of(&self.visible[lo..=hi]);
            self.selected.extend(keys);
        } else if mods.control {
            if !self.selected.remove(&key) {
                self.selected.insert(key);
            }
            self.anchor = Some(pos);
        } else {
            self.selected.clear();
            self.selected.insert(key);
            self.anchor = Some(pos);
        }
    }

    /// Arrow-key navigation: moves the focused item by `delta` grid positions
    /// (±1 for left/right, ±columns for up/down), selecting it, or extending
    /// the selection from the anchor when `extend` (Shift) is held. Keeps the
    /// item on screen.
    pub(crate) fn move_cursor(&mut self, delta: isize, extend: bool) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        let current = self
            .focused
            .and_then(|i| self.visible.iter().position(|&v| v == i));
        let pos = match current {
            None => 0,
            Some(p) => (p as isize + delta).clamp(0, len as isize - 1) as usize,
        };
        let idx = self.visible[pos];
        self.focused = Some(idx);
        self.preview_open = true;
        self.clear_status();
        if extend {
            let anchor = self.anchor.or(current).unwrap_or(pos);
            self.anchor = Some(anchor);
            let (lo, hi) = (anchor.min(pos), anchor.max(pos));
            self.selected = self.keys_of(&self.visible[lo..=hi]).into_iter().collect();
        } else {
            self.selected.clear();
            self.selected.insert(self.assets()[idx].device_path());
            self.anchor = Some(pos);
        }
        self.reveal(pos, false);
    }

    pub(crate) fn select_all_visible(&mut self) {
        let keys = self.keys_of(&self.visible);
        self.selected.extend(keys);
    }

    pub(crate) fn key_move(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        self.move_cursor(delta, extend);
        cx.notify();
    }

    /// ↑ (`dir < 0`) or ↓, a row at a time; the viewer has its own keys.
    pub(crate) fn key_move_rows(&mut self, dir: i32, extend: bool, cx: &mut Context<Self>) {
        if !self.viewer.open {
            let d = self.row_delta(dir);
            self.key_move(d, extend, cx);
        }
    }

    /// How far ↑ (`dir < 0`) or ↓ moves the focused item: one row in the
    /// list; in the grid, to the same column of the next tile row, across
    /// month headings. 0 at the top or bottom.
    fn row_delta(&self, dir: i32) -> isize {
        if self.list_view {
            return dir as isize;
        }
        let Some(pos) = self
            .focused
            .and_then(|i| self.visible.iter().position(|&v| v == i))
        else {
            return dir as isize * self.cols.max(1) as isize;
        };
        crate::sections::vertical(&self.grid_rows, pos, dir)
            .map_or(0, |t| t as isize - pos as isize)
    }
}
