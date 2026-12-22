//! The shortcut reference: every key, by what it does.

use gpui::{AnyElement, App, Role, div, prelude::*, px};
use hidegit_app::message::Message;
use hidegit_app::shortcuts::{REFERENCE, chord_label};

use super::{Layers, heading};
use crate::components::{IconButton, KeyChip, caption};
use crate::icons::Icon;
use crate::theme::ActiveTheme;

impl Layers {
    pub(super) fn shortcuts(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let text = &app.text;

        let groups = REFERENCE.iter().map(|group| {
            let rows = group.bindings.iter().map(|binding| {
                // What the file moved is shown where it went.
                let moved = app.keymap.shown_instead_of(binding.shown);
                let keys = chord_label(moved.unwrap_or(binding.shown));
                let what = text.get(binding.what);
                div()
                    .id(binding.what)
                    .role(Role::Label)
                    .aria_value(format!("{keys}: {what}"))
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .child(
                        div()
                            .w(px(170.))
                            .flex_none()
                            .flex()
                            .child(KeyChip::new(keys)),
                    )
                    .child(div().flex_1().min_w_0().child(what.to_owned()))
            });
            div()
                .flex()
                .flex_col()
                .child(caption(text.get(group.title).to_owned(), cx).pt_3().pb_1())
                .children(rows)
        });
        let card = Self::card(560., &theme)
            .child(
                div()
                    .px_4()
                    .py_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(heading(text.get("command.shortcuts")))
                    .child(
                        IconButton::new(
                            "layer-close",
                            Icon::Close,
                            text.get("dialog.close").to_owned(),
                        )
                        .on_click(self.sends(Message::ShortcutsDismissed)),
                    ),
            )
            .child(
                div()
                    .id("shortcut-list")
                    .debug_selector(|| "shortcut-list".into())
                    .min_h_0()
                    .max_h(px(480.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px_4()
                    .pb_4()
                    .children(groups),
            );
        Some(card.into_any_element())
    }
}
