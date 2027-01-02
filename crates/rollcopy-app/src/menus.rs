//! Right-click menus: on the grid or list (acting on the selection) and on
//! the sidebar's years, months, albums and collections. Every entry is
//! something a button or key already does; the menus only gather them.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use rollcopy_library::Asset;

use crate::filters::Filter;
use crate::tree::Selection;
use crate::view::{LibState, MainView};

/// A menu entry's click: runs `f` on the main view.
fn act(
    view: &WeakEntity<MainView>,
    f: impl Fn(&mut MainView) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let view = view.clone();
    move |_, _, cx| {
        let _ = view.update(cx, |this, cx| {
            f(this);
            cx.notify();
        });
    }
}

impl MainView {
    /// Right press on a tile or list row, before its menu opens: an item
    /// outside the selection becomes the selection, like a click; one
    /// inside it keeps the selection and becomes the focused item.
    pub(crate) fn right_press_item(&mut self, pos: usize) {
        let Some(&idx) = self.visible.get(pos) else {
            return;
        };
        if self.selected.contains(&self.assets()[idx].device_path()) {
            self.focused = Some(idx);
            self.preview_open = true;
        } else {
            self.click_tile(pos, Modifiers::default(), 1);
        }
    }

    /// The grid's and list's menu: the selection, then the focused item.
    pub(crate) fn items_menu(view: &WeakEntity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let Some(entity) = view.upgrade() else {
            return menu;
        };
        let this = entity.read(cx);
        let n = this.copyable_selected();
        let mut menu = menu.item(
            PopupMenuItem::new(if n > 1 {
                format!("Copy {n} Items")
            } else {
                "Copy".to_owned()
            })
            .disabled(n == 0 || this.dest_root().is_none())
            .on_click(act(view, |this| this.copy_selected())),
        );
        if let Some(a) = this.focused.and_then(|i| this.assets().get(i)) {
            let key = a.device_path();
            let veiled = this.veiled(a);
            // Not while it's blurred: the user hasn't chosen to see it.
            if !veiled {
                menu = menu.item(
                    PopupMenuItem::new("Open").on_click(act(view, |this| this.open_focused())),
                );
            }
            if let Some(path) = this.in_dest.get(&key).cloned().flatten() {
                menu = menu.item(
                    PopupMenuItem::new("Show in Folder")
                        .on_click(move |_, _, _| crate::desktop::show_in_folder(&path)),
                );
            }
            if a.hidden {
                menu = menu.item(
                    PopupMenuItem::new(if veiled { "Show" } else { "Blur Again" })
                        .on_click(act(view, move |this| {
                            this.set_revealed(key.clone(), veiled)
                        })),
                );
            }
        }
        let info = this.preview_open;
        menu.separator()
            .item(
                PopupMenuItem::new("Select All")
                    .disabled(this.visible.is_empty())
                    .on_click(act(view, |this| this.select_all_visible())),
            )
            .item(
                PopupMenuItem::new(if info { "Hide Info" } else { "Show Info" })
                    .on_click(act(view, move |this| this.set_info_open(!info))),
            )
    }

    /// A sidebar node's menu. Recently Deleted has none: it's never copied.
    pub(crate) fn node_menu(
        view: &WeakEntity<Self>,
        sel: Selection,
        kind: Filter,
        count: usize,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let Some(entity) = view.upgrade() else {
            return menu;
        };
        if sel == Selection::RecentlyDeleted {
            return menu;
        }
        let this = entity.read(cx);
        menu.item(
            PopupMenuItem::new(if count == 1 {
                "Copy 1 Item".to_owned()
            } else {
                format!("Copy All {count} Items")
            })
            .disabled(count == 0 || this.dest_root().is_none())
            .on_click(act(view, move |this| this.copy_in(sel, kind))),
        )
    }

    /// Copies everything in a sidebar node (of one kind, for the kind
    /// rows), oldest first, whatever the grid's search: what the node's
    /// count says.
    pub(crate) fn copy_in(&mut self, sel: Selection, kind: Filter) {
        let LibState::Loaded { tree, library } = &self.library else {
            return;
        };
        let show_hidden = self.config.library.show_hidden;
        let mut assets: Vec<Asset> = library
            .assets
            .iter()
            .filter(|a| !a.trashed && tree.contains(sel, a, show_hidden) && kind.matches(a))
            .cloned()
            .collect();
        assets.sort_by_key(|a| a.captured);
        self.copy_assets(assets);
    }
}
