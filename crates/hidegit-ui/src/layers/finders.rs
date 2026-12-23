//! The two panels that find something as it is typed: the command palette and
//! the commit search. The box keeps the keyboard and the arrows move the list.

use std::ops::Range;

use gpui::{AnyElement, App, Context, Role, Window, div, prelude::*, px, uniform_list};
use hidegit_app::commands::{Command, matching};
use hidegit_app::format::relative_time;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::shortcuts::chord_label;
use hidegit_app::state::{App as State, CommandPalette, Search};
use hidegit_core::ops::SearchField;

use super::{Layer, Layers, ending_in_half, off_the_corner, room};
use crate::components::{Accessible as _, Cut, Reads as _, caption, heard, marked};
use crate::scroll;
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

const ROW: f32 = 35.;
const HEADING: f32 = 31.;
/// How many commits are shown before the list scrolls.
const MOST_HITS: f32 = 11.5;

/// The commands a palette shows, each after its heading if it begins a section.
fn lines(app: &State, palette: &CommandPalette) -> Vec<(Option<&'static str>, &'static Command)> {
    let mut section = "";
    matching(&palette.query, app.front(), &app.text)
        .into_iter()
        .map(|command| {
            let heading = (command.section != section).then_some(command.section);
            section = command.section;
            (heading, command)
        })
        .collect()
}

/// Which line of the list the chosen command is on, headings counted.
pub(super) fn line_of(app: &State, palette: &CommandPalette) -> usize {
    let lines = lines(app, palette);
    let through = lines.iter().take(palette.selected + 1);
    let headings = through.filter(|(heading, _)| heading.is_some()).count();
    // The first command shows the heading over it.
    if palette.selected == 0 {
        0
    } else {
        palette.selected + headings
    }
}

fn where_found(field: SearchField) -> &'static str {
    match field {
        SearchField::Summary => "search.in.summary",
        SearchField::Body => "search.in.body",
        SearchField::Author => "search.in.author",
        SearchField::Hash => "search.in.hash",
    }
}

/// What the line under the box says about the search.
fn standing(search: &Search, text: &Catalogue) -> String {
    let count = search.results.hits.len();
    if search.running {
        text.get("search.running").to_owned()
    } else if search.query.trim().is_empty() {
        text.get("search.hint").to_owned()
    } else if search.results.truncated {
        // The first ones, which is not the same as all of them.
        text.fill("search.first", &[("count", &count)])
    } else if count == 0 {
        text.get("search.none").to_owned()
    } else {
        let form = if count == 1 {
            "search.one"
        } else {
            "search.many"
        };
        text.fill(form, &[("count", &count)])
    }
}

fn hit_heard(hit: &hidegit_core::ops::SearchHit, text: &Catalogue) -> String {
    let (commit, when) = (&hit.commit, relative_time(hit.commit.time, text));
    format!("{}, {}, {when}", commit.summary, commit.author.name)
}

fn nothing(said: &str, theme: &Theme) -> AnyElement {
    div()
        .p_6()
        .text_center()
        .text_color(theme.muted)
        .reads("nothing", said.to_owned())
        .announced()
        .into_any_element()
}

impl Layers {
    /// Marks the row the pointer is on: there is one mark, for it and for the arrows.
    fn point(&mut self, at: usize, window: &mut Window, cx: &mut App) {
        let from = |selected: usize| at as i32 - selected as i32;
        let palette = self.model.read(cx).state().app.palette.as_ref();
        let message = match (self.top, palette) {
            (Some(Layer::Palette), Some(palette)) if palette.selected != at => {
                Some(Message::PaletteStepped(from(palette.selected)))
            }
            (Some(Layer::Search), _) => {
                let selected = self.searching(cx).map(|search| search.selected);
                let selected = selected.filter(|selected| *selected != at);
                let step = selected.map(|selected| RepoMessage::SearchStepped(from(selected)));
                step.and_then(|step| self.on_repo(step, cx))
            }
            _ => None,
        };
        if let Some(message) = message {
            // It is under the pointer, and is not to be moved from there.
            self.is_pointed_at = true;
            self.send(message, window, cx);
        }
    }

    pub(super) fn palette(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let (field, _) = self.finder.as_ref()?;
        let app = &self.model.read(cx).state().app;
        let palette = app.palette.as_ref()?;
        let text = &app.text;

        let mut list = Vec::new();
        let mut said = None;
        let lines = lines(app, palette);
        let high = ending_in_half(
            lines.iter().map(|(heading, _)| heading.is_some()),
            (ROW, HEADING),
            room(420., 48., window),
        );
        for (at, (heading, command)) in lines.into_iter().enumerate() {
            if let Some(section) = heading {
                let section = caption(text.get(section).to_owned(), cx);
                let section = section.flex_none().h(px(HEADING)).px_2().pt_2();
                list.push(section.into_any_element());
            }
            let chosen = at == palette.selected;
            let chord = app.keymap.chord_for(command).map(chord_label);
            if chosen {
                said = Some(heard("command-marked", text.get(command.title).to_owned()));
            }
            list.push(
                div()
                    .id(("command", at))
                    .debug_selector(|| format!("command-{}", command.id))
                    .role(Role::ListBoxOption)
                    .aria_label(text.get(command.title).to_owned())
                    .aria_selected(chosen)
                    .h(px(ROW))
                    .flex_none()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(chosen, |row| marked(row, theme))
                    .on_mouse_move(cx.listener(move |this, _, window, cx| {
                        this.point(at, window, cx);
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Closed first, as when Enter runs it.
                        this.send(Message::PaletteDismissed, window, cx);
                        let front = this.model.read(cx).state().app.front();
                        if let Some(message) = (command.message)(front) {
                            this.send(message, window, cx);
                        }
                    }))
                    .child(
                        Cut::new("title", text.get(command.title).to_owned())
                            .flex_1()
                            .min_w_0(),
                    )
                    .children(chord.map(|chord| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted)
                            .child(chord)
                    }))
                    .into_any_element(),
            );
        }
        let list = if list.is_empty() {
            nothing(text.get("palette.none"), &theme)
        } else {
            let list = div()
                .id("palette-list")
                .debug_selector(|| "palette-list".into())
                .role(Role::ListBox)
                .aria_label(text.get("bar.search").to_owned())
                .when_some(high, |list, high| list.max_h(px(high)))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .flex()
                .flex_col()
                .pl_2()
                // Clear of the scrollbar.
                .pr(px(10.))
                .pb_2()
                .children(list);
            let bar = scroll::bar("palette-bar", self.scroll.clone(), theme, window, cx);
            let whole = div().relative().min_h_0().flex().flex_col();
            whole
                .child(list.min_h_0())
                .child(off_the_corner(bar))
                .into_any_element()
        };
        let card = Self::card(560., &theme)
            .child(div().p_2().child(field.clone()))
            .children(said)
            .child(list);
        Some(card.into_any_element())
    }

    pub(super) fn search(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (field, _) = self.finder.as_ref()?;
        let text = &self.model.read(cx).state().app.text;
        let search = self.searching(cx)?;
        let count = search.results.hits.len();
        let standing = standing(search, text);

        let said = search
            .marked()
            .map(|hit| heard("hit-marked", hit_heard(hit, text)));
        let hits = (count > 0).then(|| {
            let list = uniform_list(
                "search-list",
                count,
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.filter_map(|at| this.hit(at, cx)).collect()
                }),
            )
            .track_scroll(&self.hits)
            .size_full();
            let bar = scroll::bar("search-bar", self.hits.clone(), theme, window, cx);
            div()
                .debug_selector(|| "search-list".into())
                .relative()
                .h(px((count as f32).min(MOST_HITS) * ROW))
                .min_h_0()
                .mb_2()
                .child(div().size_full().pl_2().pr(px(10.)).child(list))
                .child(bar)
        });
        let card = Self::card(680., &theme)
            .child(
                div()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(field.clone())
                    .child(
                        div()
                            .debug_selector(|| "search-standing".into())
                            .px_1()
                            .text_xs()
                            .text_color(theme.muted)
                            .reads("search-standing", standing)
                            .announced(),
                    ),
            )
            .children(said)
            .children(hits);
        Some(card.into_any_element())
    }

    fn searching<'a>(&self, cx: &'a App) -> Option<&'a Search> {
        let repo = self.model.read(cx).state().app.active_repo()?;
        repo.search.as_ref()
    }

    fn hit(&self, at: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let search = self.searching(cx)?;
        let hit = search.results.hits.get(at)?;
        let commit = &hit.commit;
        let id = commit.id;
        let where_found = text.get(where_found(hit.field)).to_owned();
        let chosen = at == search.selected && search.marked().is_some();
        let small = |id: &'static str, width: f32, words: String| {
            let cell = Cut::new(id, words).flex_none().w(px(width));
            cell.text_xs().text_color(theme.muted)
        };
        let row = div()
            .id(("hit", at))
            .debug_selector(|| format!("hit-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(hit_heard(hit, text))
            .aria_selected(chosen)
            .h(px(ROW))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .rounded_md()
            .cursor_pointer()
            .when(chosen, |row| marked(row, theme))
            .on_mouse_move(cx.listener(move |this, _, window, cx| {
                this.point(at, window, cx);
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(go) = this.on_repo(RepoMessage::SearchAccepted(id), cx) {
                    this.send(go, window, cx);
                }
            }))
            .child(small("hash", 58., id.short(7)).font_family(MONOSPACE))
            .child(
                Cut::new("summary", commit.summary.clone())
                    .flex_1()
                    .min_w_0(),
            )
            // Why it is in the list, which its summary may not show.
            .child(small("field", 92., where_found))
            .child(small("author", 100., commit.author.name.clone()))
            .child(small("age", 54., relative_time(commit.time, text)));
        Some(row.into_any_element())
    }
}
