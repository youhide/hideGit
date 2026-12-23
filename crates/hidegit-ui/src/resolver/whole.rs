//! A path in conflict that is settled as a whole: a picture, a link, a submodule,
//! or a file that one side deleted or renamed. One side is taken, or neither.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Image, IntoElement, Render, ScrollHandle,
    Subscription, Window, div, prelude::*, px,
};
use hidegit_app::conflicts::{OnDisk, Version, Whole};
use hidegit_app::format;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::OpenRepo;
use hidegit_core::model::ConflictKind;
use hidegit_core::ops::Take;

use super::{after, line, note};
use crate::components::{Button, Notice, Reads as _, Tone, spoken};
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::pictures::{framed, image};
use crate::scroll;
use crate::theme::ActiveTheme;

/// Why this is a question, in a sentence.
fn why(whole: &Whole) -> &'static str {
    match whole.kind {
        ConflictKind::BothModified => "whole.both-modified",
        ConflictKind::BothAdded => "whole.both-added",
        ConflictKind::DeletedByUs => "whole.deleted-by-us",
        ConflictKind::DeletedByThem => "whole.deleted-by-them",
        ConflictKind::AddedByUs => "whole.added-by-us",
        ConflictKind::AddedByThem => "whole.added-by-them",
        ConflictKind::BothDeleted => "whole.both-deleted",
    }
}

/// How a file that only one side has is kept, where it can be. Otherwise that side says
/// what can be done.
pub(super) fn keeps(whole: &Whole) -> Option<&'static str> {
    match whole.kind {
        ConflictKind::AddedByUs if whole.can_take(Take::Ours) => Some("whole.keep.ours"),
        ConflictKind::AddedByThem if whole.can_take(Take::Theirs) => Some("whole.keep.theirs"),
        _ => None,
    }
}

pub struct WholeFile {
    model: Entity<Model>,
    /// What is on screen, and its pictures: made once, or they would be decoded
    /// again for every frame.
    shown: Option<Whole>,
    pictures: [Option<Arc<Image>>; 2],
    scroll: ScrollHandle,
    _model: Subscription,
}

impl std::fmt::Debug for WholeFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WholeFile")
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

impl WholeFile {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let changed = cx.observe(&model, |this, _, cx| this.refresh(cx));
        let mut this = Self {
            model,
            shown: None,
            pictures: [None, None],
            scroll: ScrollHandle::new(),
            _model: changed,
        };
        this.refresh(cx);
        this
    }

    fn open<'a>(&self, cx: &'a App) -> Option<(&'a OpenRepo, &'a Whole)> {
        let repo = self.model.read(cx).state().app.active_repo()?;
        Some((repo, repo.choosing()?))
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = self.open(cx).map(|(_, whole)| whole);
        if now == self.shown.as_ref() {
            return;
        }
        let now = now.cloned();
        self.pictures = now.as_ref().map_or([None, None], |whole| {
            [&whole.ours, &whole.theirs].map(|side| match side {
                Some(Version::File {
                    picture: Some(bytes),
                    ..
                }) => image(&whole.path, bytes),
                _ => None,
            })
        });
        self.shown = now;
        cx.notify();
    }

    fn sends(
        &self,
        message: RepoMessage,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let model = self.model.clone();
        move |_, window, cx| {
            let message = message.clone();
            model.update(cx, |model, cx| {
                if let Some(index) = model.state().app.active {
                    model.send(Message::Repo(index, message), window, cx);
                }
            });
        }
    }

    /// What one side has at the path, and the button that takes it.
    fn side(&self, at: usize, whole: &Whole, text: &Catalogue, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let say = |key: &str| text.get(key).to_owned();
        let (name, take, version, label, id) = if at == 0 {
            let label = "resolver.take.ours";
            (
                "resolver.ours",
                Take::Ours,
                &whole.ours,
                label,
                "whole-ours",
            )
        } else {
            let label = "resolver.take.theirs";
            (
                "resolver.theirs",
                Take::Theirs,
                &whole.theirs,
                label,
                "whole-theirs",
            )
        };
        let what = match version {
            None => say("whole.nothing"),
            Some(Version::File { bytes, .. }) => format::bytes(*bytes),
            Some(Version::Marked) if whole.disk == OnDisk::Parts => say("whole.marked.parts"),
            Some(Version::Marked) => say("whole.marked"),
            Some(Version::Link(to)) => text.fill("whole.link", &[("to", to)]),
            Some(Version::Submodule(id)) => {
                text.fill("whole.submodule", &[("commit", &id.short(8))])
            }
        };
        let picture = self.pictures[at].clone();
        let framed = picture.map(|picture| framed(picture, at, text, theme));
        div()
            .debug_selector(move || format!("side-{at}"))
            .flex_1()
            .min_w_0()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .reads(("side-name", at), say(name)),
            )
            .child(div().text_color(theme.muted).reads(("side-what", at), what))
            .children(framed)
            .when(whole.can_take(take), |side| {
                side.child(
                    div().flex().child(
                        Button::new(id, say(label))
                            .on_click(self.sends(RepoMessage::ConflictTaken(take))),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for WholeFile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let Some((repo, whole)) = self.open(cx) else {
            return div();
        };
        let text = &self.model.read(cx).state().app.text;
        let say = |key: &str| text.get(key).to_owned();
        let why = match keeps(whole) {
            Some(keeps) => format!("{} {}", say(why(whole)), say(keeps)),
            None => say(why(whole)),
        };
        let pictures = self.pictures.iter().any(Option::is_some);
        let broken = match &whole.disk {
            OnDisk::Broken(why) => Some(text.fill("whole.broken", &[("why", why)])),
            OnDisk::Encoded => Some(say("whole.encoded")),
            _ => None,
        };
        let sides = [0, 1].map(|at| self.side(at, whole, text, cx));
        // Where neither has anything, there is nothing to look at.
        let sides = (whole.ours.is_some() || whole.theirs.is_some()).then_some(sides);
        let replays = sides.is_some().then(|| note(repo.state)).flatten();

        div()
            .debug_selector(|| "whole".into())
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(icon(Icon::File, px(14.), theme.muted))
                    .child(line("whole-path", whole.path.display().to_string()).flex_1()),
            )
            .child(
                scroll::reachable(div().id("whole-body"), self.scroll.clone(), theme)
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(spoken("whole-why", why))
                    .children(broken.map(|broken| Notice::new(broken).tone(Tone::Danger)))
                    .children(replays.map(|key| Notice::new(say(key)).tone(Tone::Warning)))
                    .children(sides.map(|sides| {
                        div()
                            .flex()
                            .gap_3()
                            .when(pictures, |row| row.flex_1().min_h(px(220.)))
                            .children(sides)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(
                        line("whole-after", after(repo, text))
                            .flex_1()
                            .text_color(theme.muted),
                    )
                    .when(whole.disk == OnDisk::Parts, |row| {
                        let parts = RepoMessage::ConflictOpenRequested(whole.path.clone());
                        row.child(
                            Button::new("whole-parts", say("whole.parts"))
                                .on_click(self.sends(parts)),
                        )
                    })
                    .when(whole.disk == OnDisk::Ready, |row| {
                        row.child(
                            Button::new("whole-disk", say("whole.as-is"))
                                .on_click(self.sends(RepoMessage::ConflictTakenAsIs)),
                        )
                    })
                    .when(whole.can_take(Take::Neither), |row| {
                        row.child(
                            Button::new("whole-delete", say("whole.delete"))
                                .danger()
                                .on_click(self.sends(RepoMessage::ConflictTaken(Take::Neither))),
                        )
                    }),
            )
    }
}
