//! One pull request, as GitHub has it. What is done to it is done over there.

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, IntoElement, Render, Role, ScrollHandle, Window,
    div, prelude::*, px,
};
use hidegit_app::format::time_ago;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::DetailPane;
use hidegit_forge::{
    CheckState, Lifecycle, MergeState, PullRequestDetail, Review, ReviewState, ReviewVerdict,
};

use crate::components::{Badge, Button, Reads as _, Tone, caption, spoken};
use crate::diff::changes;
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::scroll;
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

/// An icon, how it is coloured, and the key of what it says. The icons differ
/// among themselves: a colour alone would not tell passed from failed.
type Sign = (Icon, Tone, &'static str);

/// Nothing where no checks are configured, which is not the same as checks that
/// have yet to report.
pub fn checks(state: CheckState) -> Option<Sign> {
    Some(match state {
        CheckState::None => return None,
        CheckState::Pending => (Icon::Pending, Tone::Neutral, "pr.checks.pending"),
        CheckState::Passing => (Icon::Check, Tone::Success, "pr.checks.passing"),
        CheckState::Failing => (Icon::Close, Tone::Danger, "pr.checks.failing"),
        CheckState::Unreadable => (Icon::Info, Tone::Neutral, "pr.checks.unreadable"),
    })
}

pub fn review(state: ReviewState) -> Option<Sign> {
    Some(match state {
        ReviewState::NotRequired => return None,
        ReviewState::Required => (Icon::Review, Tone::Neutral, "pr.review.required"),
        ReviewState::Approved => (Icon::ReviewApproved, Tone::Success, "pr.review.approved"),
        ReviewState::ChangesRequested => (Icon::ReviewChanges, Tone::Warning, "pr.review.changes"),
    })
}

/// GitHub works this out only when asked, so "still checking" is an ordinary
/// answer, and either of the others would be a guess.
pub fn merge(state: MergeState) -> Sign {
    match state {
        MergeState::Mergeable => (Icon::Merge, Tone::Success, "pr.merge.clean"),
        MergeState::Conflicting => (Icon::Warning, Tone::Warning, "pr.merge.conflicting"),
        MergeState::Unknown => (Icon::Pending, Tone::Neutral, "pr.merge.unknown"),
    }
}

fn verdict(verdict: ReviewVerdict) -> Sign {
    match verdict {
        ReviewVerdict::Approved => (Icon::ReviewApproved, Tone::Success, "pr.verdict.approved"),
        ReviewVerdict::ChangesRequested => {
            (Icon::ReviewChanges, Tone::Warning, "pr.verdict.changes")
        }
        ReviewVerdict::Commented => (Icon::Review, Tone::Neutral, "pr.verdict.commented"),
        ReviewVerdict::Dismissed => (Icon::Minus, Tone::Neutral, "pr.verdict.dismissed"),
    }
}

pub(crate) fn ink(tone: Tone, theme: &Theme) -> gpui::Hsla {
    if tone == Tone::Neutral {
        theme.muted
    } else {
        tone.color(theme)
    }
}

pub struct PullRequestView {
    model: Entity<Model>,
    scroll: ScrollHandle,
    /// Which one is on screen, to start another from its top.
    number: Option<u64>,
    _model: gpui::Subscription,
}

impl std::fmt::Debug for PullRequestView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PullRequestView")
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

impl PullRequestView {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let changed = cx.observe(&model, |this, _, cx| {
            let now = this.open(cx).map(|detail| detail.pr.number);
            if now != this.number {
                this.number = now;
                this.scroll.set_offset(gpui::point(px(0.), px(0.)));
            }
            cx.notify();
        });
        Self {
            model,
            scroll: ScrollHandle::new(),
            number: None,
            _model: changed,
        }
    }

    fn open<'a>(&self, cx: &'a App) -> Option<&'a PullRequestDetail> {
        match &self.model.read(cx).state().app.active_repo()?.detail {
            DetailPane::PullRequest(detail) => Some(detail),
            _ => None,
        }
    }

    fn heading(
        &self,
        detail: &PullRequestDetail,
        text: &Catalogue,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let pr = &detail.pr;
        let number = pr.number;
        let (standing, tone) = match detail.lifecycle {
            Lifecycle::Open if pr.draft => ("pr.draft", Tone::Warning),
            Lifecycle::Open => ("pr.is-open", Tone::Success),
            Lifecycle::Merged => ("pr.merged", Tone::Neutral),
            Lifecycle::Closed => ("pr.closed", Tone::Danger),
        };
        let branches = text.fill("pr.into", &[("head", &pr.head), ("base", &pr.base)]);
        let when = time_ago(pr.updated, text);
        let updated = text.fill("pr.updated", &[("when", &when)]);
        let standing_in_words = text.get(standing);
        let about = format!(
            "{standing_in_words}, #{number}, {}, {branches}, {updated}",
            pr.author
        );
        div()
            .flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .reads("pr-title", pr.title.clone()),
                    )
                    .child(
                        div()
                            .id("pr-about")
                            .role(Role::Label)
                            .aria_value(about)
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted)
                            .child(Badge::new(text.get(standing).to_owned()).tone(tone))
                            .child(format!("#{number}"))
                            .child(pr.author.clone())
                            .child(div().font_family(MONOSPACE).child(branches))
                            .child(updated),
                    ),
            )
            .child(
                Button::new("pull-request-open", text.get("pr.open").to_owned())
                    .icon(Icon::External)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.model.update(cx, |model, cx| {
                            if let Some(index) = model.state().app.active {
                                let open = RepoMessage::PrOpenRequested(number);
                                model.send(Message::Repo(index, open), window, cx);
                            }
                        });
                    })),
            )
    }
}

/// Where it stands, one fact to a line.
fn facts(detail: &PullRequestDetail, text: &Catalogue, theme: Theme) -> impl IntoElement + use<> {
    let pr = &detail.pr;
    let none = |key| (Icon::Minus, Tone::Neutral, key);
    let signs = [
        checks(pr.checks).unwrap_or(none("pr.checks.none")),
        review(pr.review).unwrap_or(none("pr.review.none")),
        merge(pr.merge),
    ];
    // Merged or closed, whether it would merge is no longer a question.
    let shown = if detail.lifecycle == Lifecycle::Open {
        3
    } else {
        2
    };
    let base = &pr.base;
    div()
        .debug_selector(|| "pull-request-facts".into())
        .flex()
        .flex_col()
        .gap_1p5()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .children(signs.into_iter().take(shown).map(|(glyph, tone, key)| {
            div()
                .debug_selector(move || key.into())
                .flex()
                .items_center()
                .gap_2()
                .child(icon(glyph, px(14.), ink(tone, &theme)))
                .child(spoken(key, text.fill(key, &[("base", base)])))
        }))
}

fn size_of(detail: &PullRequestDetail, text: &Catalogue, theme: Theme) -> impl IntoElement + use<> {
    let count = |count: u32, one: &str, other: &str| {
        let count = count as usize;
        text.plural(count, one, other)
            .replace("{count}", &count.to_string())
    };
    let commits = count(detail.commits, "pr.commits.one", "pr.commits.other");
    let files = count(
        detail.changed_files,
        "detail.files.one",
        "detail.files.other",
    );
    let comments = count(detail.pr.comments, "pr.comments.one", "pr.comments.other");
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .text_xs()
        .text_color(theme.muted)
        .child(spoken("pr-commits", commits))
        .child(spoken("pr-files", files))
        .child(changes(
            detail.additions as usize,
            detail.deletions as usize,
            text,
            theme,
        ))
        .child(spoken("pr-comments", comments))
}

fn reviews(reviews: &[Review], text: &Catalogue, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    if reviews.is_empty() {
        return None;
    }
    let rows = reviews.iter().enumerate().map(|(at, review)| {
        let (glyph, tone, key) = verdict(review.verdict);
        let when = time_ago(review.submitted, text);
        div()
            .id(("review", at))
            .role(Role::Label)
            .aria_value(format!("{}, {}, {when}", review.author, text.get(key)))
            .flex()
            .items_center()
            .gap_2()
            .child(icon(glyph, px(14.), ink(tone, &theme)))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(review.author.clone()),
            )
            .child(text.get(key).to_owned())
            .child(div().text_xs().text_color(theme.muted).child(when))
    });
    Some(
        div()
            .debug_selector(|| "pull-request-reviews".into())
            .flex()
            .flex_col()
            .gap_1p5()
            .child(caption(text.get("pr.reviews").to_owned(), cx))
            .children(rows)
            .into_any_element(),
    )
}

impl Render for PullRequestView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let bar = scroll::bar("pull-request-bar", self.scroll.clone(), theme, window, cx);
        let text = &self.model.read(cx).state().app.text;
        let Some(detail) = self.open(cx) else {
            return div().into_any_element();
        };
        let body = detail.body.trim();
        let body = if body.is_empty() {
            let none = text.get("pr.no-description").to_owned();
            div().text_color(theme.muted).reads("pr-body", none)
        } else {
            // As it was written. The page renders the Markdown.
            spoken("pr-body", body.replace("\r\n", "\n"))
        };
        let page = div()
            .id("pull-request")
            .debug_selector(|| "pull-request".into())
            .size_full()
            .border_1()
            .border_color(gpui::transparent_black());
        // Read with the keyboard as well: it is prose, and it can be long.
        let page = scroll::reachable(page, self.scroll.clone(), theme)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .max_w(px(820.))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(self.heading(detail, text, cx))
                    .child(facts(detail, text, theme))
                    .child(size_of(detail, text, theme))
                    .child(body)
                    .children(reviews(&detail.reviews, text, cx)),
            );
        // The ring of the keyboard keeps off the edge of the window and its corner.
        let whole = div().relative().size_full().p(px(2.));
        whole.child(page).child(bar).into_any_element()
    }
}

#[cfg(test)]
mod tests;
