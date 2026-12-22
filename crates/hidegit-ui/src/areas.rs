//! The button that narrows a view to one area of a repository, and the list it opens.

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, DismissEvent, Entity, Focusable as _, FontWeight,
    IntoElement, MouseButton, Pixels, Render, Role, SharedString, Subscription, Window, anchored,
    canvas, deferred, div, point, prelude::*, px,
};
use hidegit_app::areas::{area_of, shown};
use hidegit_app::changes::ChangedFile;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::OpenRepo;

use crate::bar::sends;
use crate::components::Reads as _;
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::picker::{List, Picker, Row};
use crate::theme::{ActiveTheme, Theme};

/// Which view it narrows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Of {
    Changes,
    History,
}

pub(crate) struct Areas {
    model: Entity<Model>,
    of: Of,
    open: Option<(Entity<Picker>, Subscription)>,
    /// Where it was drawn, for the list below it.
    bounds: Bounds<Pixels>,
}

impl Areas {
    pub(crate) fn new(model: Entity<Model>, of: Of) -> Self {
        Self {
            model,
            of,
            open: None,
            bounds: Bounds::default(),
        }
    }

    /// Those there are something to see of, after the choice of all of them.
    fn rows(&self, repo: &OpenRepo, index: usize, cx: &App) -> Vec<Row> {
        let text = &self.model.read(cx).state().app.text;
        let now = match self.of {
            Of::Changes => repo.narrowed(),
            Of::History => repo.below.as_ref().map(|below| below.area.as_path()),
        };
        let choose = |area| match self.of {
            Of::Changes => RepoMessage::ChangesNarrowed(area),
            Of::History => RepoMessage::HistoryNarrowed(area),
        };
        let sends = |area| sends(&self.model, Message::Repo(index, choose(area)));
        let files = match self.of {
            Of::Changes => ChangedFile::all(&repo.status),
            Of::History => Vec::new(),
        };
        let all = Row::new(Icon::Rows, text.get("areas.all").to_owned(), sends(None));
        let mut rows = vec![all.current(now.is_none())];
        for area in &repo.areas {
            let row = Row::new(Icon::Folder, shown(area), sends(Some(area.clone())));
            let row = row.current(now == Some(area.as_path()));
            if self.of == Of::History {
                rows.push(row);
                continue;
            }
            let own = |file: &&ChangedFile| area_of(&repo.areas, &file.path) == Some(area);
            let count = files.iter().filter(own).count();
            if count > 0 {
                let count = text
                    .plural(count, "workspace.files.one", "workspace.files.other")
                    .replace("{count}", &count.to_string());
                rows.push(row.detail(count));
            }
        }
        rows
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = &self.model.read(cx).state().app;
        let Some((index, repo)) = app.active.zip(app.active_repo()) else {
            return;
        };
        let say = |key: &str| app.text.get(key).to_owned();
        let nothing = say("selector.no-match");
        let list = List::new(
            say("areas.name"),
            nothing.clone(),
            self.rows(repo, index, cx),
        );
        let find = say("areas.find");
        let picker = cx.new(|cx| Picker::new(find, nothing, vec![list], window, cx));
        picker.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&picker, |this, _, _: &DismissEvent, cx| {
            this.open = None;
            cx.notify();
        });
        self.open = Some((picker, closed));
        cx.notify();
    }
}

impl Render for Areas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((picker, _)) = &self.open {
            let handle = picker.focus_handle(cx);
            self.model.update(cx, |model, cx| {
                model.field("hidegit-area-field", &handle, window, cx);
            });
        }
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let now = app.active_repo().and_then(|repo| match self.of {
            Of::Changes => repo.narrowed(),
            Of::History => repo.below.as_ref().map(|below| below.area.as_path()),
        });
        let is_on = now.is_some();
        let label = now.map_or_else(|| app.text.get("areas.all").to_owned(), shown);
        let label = SharedString::from(label);
        let name = match self.of {
            Of::Changes => "changes-area",
            Of::History => "history-area",
        };
        let this = cx.entity();
        let measured = canvas(
            move |bounds, _, cx| this.update(cx, |this, _| this.bounds = bounds),
            |_, (), _, _| {},
        );
        let list = self.open.as_ref().map(|(picker, _)| {
            let dismissed = picker.clone();
            let all = window.viewport_size();
            let below = point(self.bounds.left(), self.bounds.bottom() + px(4.));
            // A press beside it closes it, and does nothing else.
            let ground = div().w(all.width).h(all.height).occlude().on_mouse_down(
                MouseButton::Left,
                move |_, _, cx| {
                    dismissed.update(cx, |_, cx| cx.emit(DismissEvent));
                },
            );
            let panel = anchored().position(below);
            let panel = panel.snap_to_window_with_margin(px(8.));
            div()
                .absolute()
                .child(deferred(
                    anchored().position(point(px(0.), px(0.))).child(ground),
                ))
                .child(deferred(panel.child(picker.clone())).with_priority(1))
        });
        div()
            .min_w_0()
            .child(
                div()
                    .id(name)
                    .debug_selector(|| name.into())
                    .role(Role::Button)
                    .aria_label(format!("{}: {label}", app.text.get("areas.name")))
                    .aria_expanded(self.open.is_some())
                    .tab_index(0)
                    .relative()
                    .min_w_0()
                    .h(px(22.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(if is_on { theme.accent } else { theme.border })
                    .text_xs()
                    .text_color(if is_on { theme.text } else { theme.muted })
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover).text_color(theme.text))
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.toggle(window, cx);
                    }))
                    .child(measured.absolute().top_0().left_0().size_full())
                    .child(div().min_w_0().truncate().child(label))
                    .child(icon(Icon::ChevronDown, px(10.), theme.muted)),
            )
            .children(list)
    }
}

/// What is above the files of one area. As high as a file, because a list of them has
/// one height for all.
pub(crate) fn heading(
    id: (&'static str, usize),
    before: Option<AnyElement>,
    name: String,
    count: usize,
    theme: Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(|| format!("{}-{}", id.0, id.1))
        .h(px(28.))
        .w_full()
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(theme.muted)
        .bg(theme.card)
        .children(before)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .reads(("area-name", id.1), name),
        )
        .child(count.to_string())
}

#[cfg(test)]
mod tests;
