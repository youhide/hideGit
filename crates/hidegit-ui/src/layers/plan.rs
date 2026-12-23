//! The rebase plan: the commits a rebase would replay, oldest first as in Git's
//! own todo list, and what is to happen to each.

use std::ops::Range;

use gpui::{
    AnyElement, App, Context, Focusable as _, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, Role, ScrollStrategy, SharedString, Window, div, prelude::*, px, uniform_list,
};
use hidegit_app::message::RepoMessage;
use hidegit_app::state::{PlannedStep, RebaseEditor};
use hidegit_core::model::ObjectId;
use hidegit_core::ops::RebaseAction;

use super::{Field, Layers, heading};
use crate::components::{Accessible as _, Button, Cut, IconButton, Reads as _, Segmented, spoken};
use crate::icons::Icon;
use crate::scroll;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, MONOSPACE};

const ROW: f32 = 30.;
/// The name the message is known by. Nothing in `update` focuses it.
const MESSAGE: &str = "plan-message";

/// Git's words, so that what is learnt here works in a terminal, and what each
/// of them does.
const ACTIONS: [(RebaseAction, &str, &str); 6] = [
    (RebaseAction::Pick, "pick", "plan.pick"),
    (RebaseAction::Reword, "reword", "plan.reword"),
    (RebaseAction::Edit, "edit", "plan.edit"),
    (RebaseAction::Squash, "squash", "plan.squash"),
    (RebaseAction::Fixup, "fixup", "plan.fixup"),
    (RebaseAction::Drop, "drop", "plan.drop"),
];

pub(super) type Selected = (ObjectId, RebaseAction);

/// The field with a commit's message, and the commit.
pub(super) struct Reword {
    of: ObjectId,
    field: Field,
}

fn verb(action: RebaseAction) -> (usize, &'static str, &'static str) {
    let at = ACTIONS.iter().position(|(is, _, _)| *is == action);
    let at = at.unwrap_or_default();
    (at, ACTIONS[at].1, ACTIONS[at].2)
}

/// The first line of what the commit will be called.
fn title(step: &PlannedStep) -> SharedString {
    let typed = step.message.as_ref();
    let typed = typed.filter(|_| step.action == RebaseAction::Reword);
    let line = typed.and_then(|text| text.lines().find(|line| !line.trim().is_empty()));
    line.unwrap_or(&step.commit.summary).to_owned().into()
}

impl Layers {
    fn planning<'a>(&self, cx: &'a App) -> Option<&'a RebaseEditor> {
        let repo = self.model.read(cx).state().app.active_repo()?;
        repo.plan.as_ref()
    }

    fn plan_says(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        if let Some(message) = self.on_repo(message, cx) {
            self.send(message, window, cx);
        }
    }

    /// Keeps the field with the message on the commit that is selected. A reword
    /// starts from the message there is, and is typed into right away.
    pub(super) fn keep_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.planned.take();
        let selected = self.planning(cx).and_then(|plan| {
            let step = plan.steps.get(plan.selected)?;
            Some((plan.selected, step.clone()))
        });
        let Some((at, step)) = selected else {
            self.reword = None;
            return;
        };
        let (id, action) = (step.commit.id, step.action);
        self.planned = Some((id, action));
        if action != RebaseAction::Reword {
            let typing = self.reword.take();
            if typing.is_some_and(|reword| reword.field.0.read(cx).is_focused(window)) {
                window.focus(&self.focus, cx);
            }
            return;
        }
        if self.reword.as_ref().is_some_and(|reword| reword.of == id) {
            return;
        }
        let message = step.message.clone();
        let message = message.unwrap_or_else(|| step.commit.message());
        let hint = self.model.read(cx).state().app.text.get("plan.message");
        let hint = hint.to_owned();
        let field = cx.new(|cx| {
            let mut field = TextField::new(hint, window, cx).multiline();
            field.set_text(&message, cx);
            field
        });
        let listens = cx.subscribe_in(&field, window, move |this, field, event, window, cx| {
            match event {
                TextFieldEvent::Edited => {
                    let typed = field.read(cx).text().to_owned();
                    this.message_of(id, typed, window, cx);
                }
                TextFieldEvent::Confirmed => this.plan_says(RepoMessage::PlanStarted, window, cx),
                // Back to the list, with what was typed.
                TextFieldEvent::Cancelled => window.focus(&this.focus, cx),
                TextFieldEvent::Blurred => {}
            }
        });
        let focus = field.focus_handle(cx);
        self.reword = Some(Reword {
            of: id,
            field: (field, listens),
        });
        if was.is_some_and(|(before, action)| before == id && action != RebaseAction::Reword) {
            window.focus(&focus, cx);
        }
        // Without one Git would stop there, as an `edit` does.
        if step.message.is_none() {
            self.plan_says(RepoMessage::PlanMessageChanged(at, message), window, cx);
        }
    }

    /// The commit may have been moved since the field was made.
    fn message_of(&self, id: ObjectId, typed: String, window: &mut Window, cx: &mut App) {
        let at = self.planning(cx).and_then(|plan| {
            let mut steps = plan.steps.iter();
            steps.position(|step| step.commit.id == id)
        });
        if let Some(at) = at {
            self.plan_says(RepoMessage::PlanMessageChanged(at, typed), window, cx);
        }
    }

    /// Enter on a row: to its message, if it is getting one.
    pub(super) fn write_message(&self, window: &mut Window, cx: &mut App) {
        if let Some(reword) = &self.reword {
            let focus = reword.field.0.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    /// Scrolls to the selected row, and one further while it is dragged, so that
    /// a drag along the edge goes on.
    pub(super) fn show_row(&self, plan: &RebaseEditor) {
        let near = usize::from(plan.dragging.is_some());
        let last = plan.steps.len().saturating_sub(1);
        for at in [
            plan.selected.saturating_sub(near),
            (plan.selected + near).min(last),
        ] {
            self.hits.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn plan(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(reword) = &self.reword {
            let focus = reword.field.0.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(MESSAGE, &focus, window, cx));
        }
        let theme = cx.theme();
        let bar = scroll::bar("plan-bar", self.hits.clone(), theme, window, cx);
        let text = &self.model.read(cx).state().app.text;
        let plan = self.planning(cx)?;
        let (kept, count) = (plan.kept(), plan.steps.len());
        let standing = if kept == count {
            text.plural(count, "plan.all.one", "plan.all.other")
                .replace("{count}", &count.to_string())
        } else {
            text.fill("plan.some", &[("kept", &kept), ("count", &count)])
        };
        let merges = (plan.merges > 0).then(|| {
            text.plural(plan.merges, "plan.merges.one", "plan.merges.other")
                .replace("{count}", &plan.merges.to_string())
        });
        let blocked = plan.blocked().map(|key| text.get(key).to_owned());

        let list = uniform_list(
            "plan-list",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.filter_map(|at| this.planned_row(at, cx)).collect()
            }),
        )
        .track_scroll(&self.hits)
        // In here, so that a row half in view is cut off at the edge.
        .py_2()
        .size_full();

        let drops = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            let dragging = this
                .planning(cx)
                .is_some_and(|plan| plan.dragging.is_some());
            if dragging {
                this.plan_says(RepoMessage::PlanRowDropped, window, cx);
            }
        };
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div().flex_1().min_w_0().text_color(theme.warning).children(
                    blocked
                        .clone()
                        .map(|why| spoken("plan-blocked", why).announced()),
                ),
            )
            .child(
                Button::new("layer-cancel", text.get("dialog.cancel").to_owned()).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.plan_says(RepoMessage::PlanDismissed, window, cx);
                    }),
                ),
            )
            .child(
                Button::new("layer-confirm", text.get("plan.start").to_owned())
                    .primary()
                    .disabled(blocked.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.plan_says(RepoMessage::PlanStarted, window, cx);
                    })),
            );

        let card = Self::card(760., &theme)
            .h(px(600.))
            // Wherever it is let go, a drag is over.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| drops(this, window, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| drops(this, window, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(heading(&text.fill("plan.title", &[("onto", &plan.onto)])))
                    .child(
                        div()
                            .text_color(theme.muted)
                            .reads("plan-standing", standing),
                    )
                    .children(merges.map(|merges| {
                        div()
                            .debug_selector(|| "plan-merges".to_owned())
                            .text_color(theme.muted)
                            .reads("plan-merges", merges)
                    })),
            )
            .children(self.actions(plan, cx))
            .child(
                div()
                    .id("plan-commits")
                    .role(Role::ListBox)
                    .aria_size_of_set(count)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .pl_2()
                    // Clear of the scrollbar.
                    .pr(px(10.))
                    .child(list)
                    .child(bar),
            )
            .children(self.chosen(plan, cx))
            .child(foot);
        Some(card.into_any_element())
    }

    fn planned_row(&self, at: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let plan = self.planning(cx)?;
        let step = plan.steps.get(at)?;
        let selected = at == plan.selected;
        let dropped = step.action == RebaseAction::Drop;
        // Joined to the commit above, and drawn under it.
        let joins = matches!(step.action, RebaseAction::Squash | RebaseAction::Fixup);
        let (_, name, _) = verb(step.action);
        let ink = match step.action {
            RebaseAction::Pick => theme.muted,
            RebaseAction::Drop => theme.danger,
            _ => theme.accent_text,
        };
        let title = title(step);
        Some(
            div()
                .id(("plan-row", at))
                .debug_selector(|| format!("plan-row-{at}"))
                .role(Role::ListBoxOption)
                .aria_label(SharedString::from(format!("{name} {title}")))
                .aria_selected(selected)
                .aria_position_in_set(at)
                .when(selected, |row| row.aria_active_descendant())
                // Or only the words in it could be pressed.
                .w_full()
                .h(px(ROW))
                .pl_2()
                .pr(px(6.))
                .flex()
                .items_center()
                .gap_3()
                .rounded_md()
                .cursor_grab()
                .when(selected, |row| row.bg(theme.selection))
                .when(!selected, |row| {
                    row.hover(move |style| style.bg(theme.hover))
                })
                .when(plan.dragging == Some(at), |row| {
                    row.cursor_grabbing().shadow_md()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        // From the field, or the letters would go on into it.
                        window.focus(&this.focus, cx);
                        this.plan_says(RepoMessage::PlanRowSelected(at), window, cx);
                        this.plan_says(RepoMessage::PlanRowDragStarted(at), window, cx);
                    }),
                )
                .on_mouse_move(
                    cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                        let from = this.planning(cx).and_then(|plan| plan.dragging);
                        let Some(from) = from else { return };
                        if event.pressed_button != Some(MouseButton::Left) {
                            // Let go outside the window, where nothing said so.
                            this.plan_says(RepoMessage::PlanRowDropped, window, cx);
                        } else if from != at {
                            this.plan_says(RepoMessage::PlanRowDraggedOver(at), window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(52.))
                        .font_family(MONOSPACE)
                        .text_xs()
                        .text_color(ink)
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(MONOSPACE)
                        .text_xs()
                        .text_color(theme.muted)
                        .child(step.commit.id.short(7)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(joins, |line| line.pl_4())
                        // It stays in the list, to be found and kept after all.
                        .when(dropped, |line| line.line_through().text_color(theme.muted))
                        .child(Cut::new(("plan-title", at), title)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted)
                        .child(step.commit.author.name.clone()),
                )
                .into_any_element(),
        )
    }

    /// What can happen to the selected commit. Above the list, because what is below it is
    /// higher for some than for others, and these would move from under the pointer.
    fn actions(&self, plan: &RebaseEditor, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let at = plan.selected;
        let (chosen, _, _) = verb(plan.steps.get(at)?.action);
        let this = cx.entity();
        let actions = Segmented::new(
            "plan-action",
            ACTIONS.map(|(_, name, _)| name),
            chosen,
            move |choice, window, cx| {
                let message = RepoMessage::PlanActionChosen(at, ACTIONS[choice].0);
                this.update(cx, |this, cx| this.plan_says(message, window, cx));
            },
        );
        let step_by = |id, glyph, key, delta: i32, possible: bool| {
            IconButton::new(id, glyph, text.get(key).to_owned())
                .disabled(!possible)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.plan_says(RepoMessage::PlanRowMoved(delta), window, cx);
                }))
        };
        let last = plan.steps.len() - 1;
        Some(
            div()
                .flex_none()
                .px_4()
                .py_2()
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(actions)
                .child(div().flex_1())
                .child(step_by("plan-up", Icon::ArrowUp, "plan.up", -1, at > 0))
                .child(step_by(
                    "plan-down",
                    Icon::ArrowDown,
                    "plan.down",
                    1,
                    at < last,
                ))
                .into_any_element(),
        )
    }

    /// What that does to the selected commit, and its message if it is getting one.
    fn chosen(&self, plan: &RebaseEditor, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let (_, _, what) = verb(plan.steps.get(plan.selected)?.action);
        Some(
            div()
                .flex_none()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_color(theme.muted)
                        .font_weight(FontWeight::NORMAL)
                        .reads("plan-what", text.get(what).to_owned())
                        .announced(),
                )
                .children(self.reword.as_ref().map(|reword| {
                    div()
                        .debug_selector(|| "plan-message".into())
                        .h(px(96.))
                        .child(reword.field.0.clone())
                }))
                .into_any_element(),
        )
    }
}
