//! The "already exists", "Copy all?" and "Copy new?" prompts.

use gpui_kit::assets::IconName;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rollcopy_library::Asset;
use rollcopy_queue::QueueCommand;

use crate::format::{human_size, plural};
use crate::view::{MainView, btn, muted};

use super::*;

impl MainView {
    /// "Copy all N items?" before copying everything shown, or "Copy N new
    /// items?" before Copy new: both are big actions, so ask first (Copy
    /// selected doesn't).
    pub(crate) fn render_copy_prompt(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.copy_prompt?;
        let theme = cx.theme().clone();
        let new_items;
        let items: Vec<&Asset> = match prompt {
            CopyPrompt::All => self
                .visible
                .iter()
                .map(|&i| &self.assets()[i])
                .filter(|a| !a.trashed)
                .collect(),
            CopyPrompt::New => {
                new_items = self.new_items();
                new_items.iter().collect()
            }
        };
        let n = items.len();
        let bytes: u64 = items.iter().filter_map(|a| a.original_size).sum();
        let dest = self.dest_root().map(|d| tilde(&d)).unwrap_or_default();
        let mut body = format!(
            "{} ({}) will be copied to {dest}.",
            plural(n, "item"),
            human_size(bytes)
        );
        let already = match prompt {
            CopyPrompt::All => items
                .iter()
                .filter(|a| self.is_copied(&a.device_path()))
                .count(),
            // New items aren't in the Save-to folder by definition.
            CopyPrompt::New => 0,
        };
        if already > 0 {
            body.push_str(&format!(
                " {already} of them are copied already; {}",
                match self.config.destination.on_conflict {
                    crate::config::ConflictPref::Ask => "you'll be asked what to do with those.",
                    crate::config::ConflictPref::Skip => "those are skipped.",
                    crate::config::ConflictPref::Overwrite => "those are copied again.",
                }
            ));
        }
        if prompt == CopyPrompt::New {
            body.push_str(" Hidden and Recently Deleted items are left out.");
        }
        let (title, yes) = match prompt {
            CopyPrompt::All => (format!("Copy all {}?", plural(n, "item")), "Copy all"),
            CopyPrompt::New => (format!("Copy {}?", plural(n, "new item")), "Copy new"),
        };
        let card = v_flex()
            .w(px(460.))
            .p_5()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(muted(body, &theme))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        btn("copy-prompt-cancel")
                            .outline()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.copy_prompt = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        btn("copy-prompt-yes")
                            .primary()
                            .icon(IconName::Copy)
                            .label(yes)
                            .disabled(n == 0)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.copy_prompt = None;
                                match prompt {
                                    CopyPrompt::All => this.copy_visible(),
                                    CopyPrompt::New => this.copy_new(),
                                }
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    ),
            );
        Some(crate::widgets::overlay(
            "copy-prompt-backdrop",
            card.into_any_element(),
        ))
    }

    // ---- conflict prompt -------------------------------------------

    pub(crate) fn render_conflict(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.transfers.conflict.as_ref()?;
        let theme = cx.theme().clone();
        let folder = self
            .dest_root()
            .and_then(|root| c.dest.parent()?.strip_prefix(root).ok())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                c.dest
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            });
        let existing_date = c
            .existing_modified
            .map(|t| {
                chrono::DateTime::<chrono::Local>::from(t)
                    .format("%-d %b %Y")
                    .to_string()
            })
            .unwrap_or_default();
        let new_size = c
            .new_size
            .map(human_size)
            .unwrap_or_else(|| "unknown size".into());
        let (id, apply, others) = (c.id, c.apply_to_all, c.others);

        let card = v_flex()
            .w(px(520.))
            .p_5()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} already exists in {folder}", c.name)),
            )
            .child(muted(
                format!(
                    "Existing: {} · {existing_date}    New: {new_size}",
                    human_size(c.existing_size)
                ),
                &theme,
            ))
            .when(others > 0, |d| {
                d.child(
                    Checkbox::new("apply-all")
                        .checked(apply)
                        .label(format!("Do this for the remaining {others} conflicts"))
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(c) = this.transfers.conflict.as_mut() {
                                c.apply_to_all = *checked;
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        btn("conflict-skip")
                            .outline()
                            .label("Skip")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.queue_cmd(QueueCommand::Resolve {
                                    id,
                                    overwrite: false,
                                    apply_to_all: apply,
                                });
                                this.transfers.conflict = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        btn("conflict-overwrite")
                            .primary()
                            .label("Overwrite")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.queue_cmd(QueueCommand::Resolve {
                                    id,
                                    overwrite: true,
                                    apply_to_all: apply,
                                });
                                this.transfers.conflict = None;
                                cx.notify();
                            })),
                    ),
            );

        Some(crate::widgets::overlay(
            "conflict-backdrop",
            card.into_any_element(),
        ))
    }
}
