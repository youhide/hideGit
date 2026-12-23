//! The shortcut reference: every key, by what it does.

use gpui::{AnyElement, App, Role, Window, div, prelude::*, px};
use hidegit_app::message::Message;
use hidegit_app::shortcuts::{REFERENCE, chord_label};

use super::{Layers, ending_in_half, heading, off_the_corner, room};
use crate::components::{IconButton, KeyChip, caption};
use crate::icons::Icon;
use crate::scroll;
use crate::theme::ActiveTheme;

const ROW: f32 = 33.;
const HEADING: f32 = 35.;

impl Layers {
    pub(super) fn shortcuts(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let theme = cx.theme();
        let bar = scroll::bar("shortcut-bar", self.scroll.clone(), theme, window, cx);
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
                    .h(px(ROW))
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
                .child(
                    caption(text.get(group.title).to_owned(), cx)
                        .h(px(HEADING))
                        .pt_3(),
                )
                .children(rows)
        });
        let rows = REFERENCE.iter().flat_map(|group| 0..group.bindings.len());
        let high = ending_in_half(
            rows.map(|at| at == 0),
            (ROW, HEADING),
            room(480., 55., window),
        );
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
                    .relative()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("shortcut-list")
                            .debug_selector(|| "shortcut-list".into())
                            .min_h_0()
                            .when_some(high, |list, high| list.max_h(px(high)))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px_4()
                            .pb_4()
                            .children(groups),
                    )
                    .child(off_the_corner(bar)),
            );
        Some(card.into_any_element())
    }
}
