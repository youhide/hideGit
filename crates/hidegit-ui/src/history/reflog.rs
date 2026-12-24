//! What `HEAD` was, in the column in place of the history.

use std::ops::Range;

use gpui::{AnyElement, Context, MouseButton, Role, ScrollStrategy, Window, div, prelude::*, px};
use gpui::{ElementId, uniform_list};
use hidegit_app::format::relative_time;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::RepoMessage;
use hidegit_app::reflog::{Reflog, ReflogMessage};
use hidegit_core::model::ReflogEntry;

use super::{Form, History};
use crate::components::{Badge, Cut, IconButton, Reads as _, Segmented, Tone};
use crate::diff::being_read;
use crate::icons::Icon;
use crate::scroll;
use crate::theme::ActiveTheme;

/// What was done, in Git's words. A commit repeats its summary there, which is on the
/// line above.
fn done(entry: &ReflogEntry) -> &str {
    let summary = entry.summary.as_deref().unwrap_or_default();
    let done = entry.message.strip_suffix(summary);
    let done = done.and_then(|done| done.strip_suffix(": "));
    done.unwrap_or(&entry.message)
}

fn row_id(at: usize) -> ElementId {
    ("reflog-entry", at).into()
}

impl History {
    /// Where the entry that is open is in the list, if that is another than before.
    fn follow(&mut self, reflog: Option<(usize, usize)>) {
        if self.followed != reflog {
            self.followed = reflog;
            if let Some((_, row)) = reflog {
                self.entries.scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    pub(super) fn keep_in_view(&mut self, cx: &Context<Self>) {
        let app = &self.model.read(cx).state().app;
        let reflog = app.active_repo().and_then(|repo| repo.reflog.as_ref());
        let open = reflog.and_then(|reflog| {
            let index = reflog.chosen?;
            let row = reflog.shown().iter().position(|e| e.index == index)?;
            Some((index, row))
        });
        self.follow(open);
    }

    pub(super) fn reflog(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let (repo, text) = (app.active_repo()?, &app.text);
        let reflog = repo.reflog.as_ref()?;
        let column = div()
            .debug_selector(|| "reflog".into())
            .size_full()
            .flex()
            .flex_col()
            .child(self.reflog_head(reflog, text, cx));
        if reflog.entries.is_none() {
            let reading = text.get("reflog.loading").to_owned();
            let column = column.child(being_read(reading, theme));
            return Some(column.into_any_element());
        }
        let count = reflog.shown().len();
        let none = (count == 0).then(|| {
            div()
                .p_4()
                .text_center()
                .text_color(theme.muted)
                .reads("reflog-none", text.get("reflog.lost.none").to_owned())
        });
        let name = text.get("history.reflog").to_owned();
        let serial = repo.serial;
        let rows = cx.processor(move |this, range: Range<usize>, _, cx| {
            range.filter_map(|at| this.entry(at, serial, cx)).collect()
        });
        let list = uniform_list("reflog-list", count, rows)
            .track_scroll(&self.entries)
            .size_full();
        let bar = scroll::bar("reflog-bar", self.entries.clone(), theme, window, cx);
        let column = column.children(none).child(
            div()
                .id("reflog-entries")
                .debug_selector(|| "reflog-entries".into())
                .role(Role::ListBox)
                .aria_label(name)
                .aria_size_of_set(count)
                .relative()
                .flex_1()
                .min_h_0()
                .child(list)
                .child(bar),
        );
        Some(column.into_any_element())
    }

    fn reflog_head(
        &self,
        reflog: &Reflog,
        text: &Catalogue,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let lost = reflog.lost();
        let this = cx.entity();
        let which = (lost > 0 || reflog.lost_only).then(|| {
            let labels = [
                text.get("reflog.all").to_owned(),
                text.fill("reflog.lost", &[("count", &lost)]),
            ];
            let chosen = usize::from(reflog.lost_only);
            Segmented::new("reflog-which", labels, chosen, move |at, window, cx| {
                this.update(cx, |this, cx| {
                    this.send_repo(ReflogMessage::LostOnly(at == 1).into(), window, cx);
                });
            })
            .by_content()
            .full_width()
        });
        div()
            .flex_none()
            .px_2()
            .pb_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .h(px(28.))
                    .pl_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().reads("reflog-title", text.get("history.reflog").to_owned()))
                    .child(
                        IconButton::new(
                            "reflog-close",
                            Icon::Close,
                            text.get("reflog.close").to_owned(),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_repo(ReflogMessage::Dismissed.into(), window, cx);
                        })),
                    ),
            )
            .child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(theme.muted)
                    .reads("reflog-hint", text.get("reflog.hint").to_owned()),
            )
            .children(which)
    }

    fn entry(&self, at: usize, serial: u64, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let repo = app.active_repo().filter(|repo| repo.serial == serial)?;
        let reflog = repo.reflog.as_ref()?;
        let entry = *reflog.shown().get(at)?;
        let (index, id) = (entry.index, entry.new_id);
        let text = &app.text;
        let is_open = reflog.chosen == Some(index);
        let is_there = entry.summary.is_some();
        let gone = text.get("reflog.gone");
        let summary = entry.summary.as_deref().unwrap_or(gone).to_owned();
        let when = relative_time(entry.who.time, text);
        let done = format!("{} · {when}", done(entry));
        let lost = text.get("reflog.on-no-branch").to_owned();
        let mut heard = format!("{summary}, {done}");
        if entry.is_lost {
            heard += &format!(", {lost}");
        }
        let choose = move |this: &Self, window: &mut Window, cx: &mut Context<Self>| {
            this.send_repo(ReflogMessage::Chosen(index).into(), window, cx);
        };
        let row = div()
            .id(row_id(at))
            .debug_selector(|| format!("reflog-entry-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(heard)
            .aria_selected(is_open)
            .aria_position_in_set(at)
            .h(px(Form::COLUMN.row))
            .w_full()
            .px_3()
            .flex()
            .flex_col()
            .justify_center()
            .when(is_open, |row| row.bg(theme.selection))
            .when(is_there, |row| {
                row.cursor_pointer()
                    .when(!is_open, |row| row.hover(move |row| row.bg(theme.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| choose(this, window, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, window, cx| {
                            choose(this, window, cx);
                            this.send_repo(RepoMessage::CommitActionsRequested(id), window, cx);
                        }),
                    )
            })
            .child(
                Cut::new(("reflog-summary", at), summary)
                    .when(!is_there, |line| line.text_color(theme.muted)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted)
                    .when(entry.is_lost, |line| {
                        line.child(Badge::new(lost).tone(Tone::Warning))
                    })
                    .child(Cut::new(("reflog-done", at), done).flex_1().min_w_0()),
            );
        Some(row.into_any_element())
    }
}
