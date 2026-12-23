//! What the column has beside the overview: the task that several repositories are on, with
//! what is changed in each, and the message for a commit in each of them.

use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, Focusable as _, IntoElement, Pixels, Point,
    Render, Role, ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use hidegit_app::changes::ChangedFile;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::Message;
use hidegit_app::workspaces::Workspace;
use hidegit_app::workspaces::pulls::PullsMessage;
use hidegit_app::workspaces::tasks::TaskMessage;
use hidegit_core::ops::ToCommit;
use hidegit_forge::PullRequest;

use crate::bar::sends;
use crate::changes::{mark, split, what_happened};
use crate::components::{
    Accessible as _, Button, Checkbox, Checked, Cut, IconButton, Reads as _, worded,
};
use crate::icons::{Icon, icon};
use crate::menu::{Menu, MenuItem};
use crate::model::Model;
use crate::pull_request::{checks, review};
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, Theme};
use crate::workspace::{beside, one_line};

const ROW: f32 = 28.;

/// One repository of the task.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    path: PathBuf,
    name: String,
    is_chosen: bool,
    files: Vec<ChangedFile>,
    /// What a commit takes of them.
    what: Option<ToCommit>,
    pull: Option<PullRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Part(usize),
    Pull(usize),
    /// By the repository, and where it is in its files.
    File(usize, usize),
}

pub(crate) struct TaskView {
    model: Entity<Model>,
    subject: Entity<TextField>,
    body: Entity<TextField>,
    /// The branch, and how many other tasks there are.
    branch: Option<(String, usize)>,
    parts: Vec<Part>,
    lines: Vec<Line>,
    scroll: UniformListScrollHandle,
    menu: Option<(Entity<Menu>, Subscription)>,
    _subscriptions: [Subscription; 3],
}

impl std::fmt::Debug for TaskView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskView")
            .field("parts", &self.parts)
            .finish_non_exhaustive()
    }
}

impl TaskView {
    pub(crate) fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = model.read(cx).state().app.text.clone();
        let say = |key: &str| text.get(key).to_owned();
        let subject = cx.new(|cx| TextField::new(say("commit.summary"), window, cx));
        let body = cx.new(|cx| TextField::new(say("commit.description"), window, cx).multiline());
        let mut listens = |field: &Entity<TextField>, message: fn(String) -> TaskMessage| {
            cx.subscribe_in(field, window, move |this, field, event, window, cx| {
                let message = match event {
                    TextFieldEvent::Edited => message(field.read(cx).text().to_owned()),
                    TextFieldEvent::Confirmed => TaskMessage::CommitAsked,
                    TextFieldEvent::Cancelled => return window.blur(cx),
                    TextFieldEvent::Blurred => return,
                };
                sends(&this.model, message.into())(window, cx);
            })
        };
        let subscriptions = [
            listens(&subject, TaskMessage::SubjectChanged),
            listens(&body, TaskMessage::BodyChanged),
            cx.observe(&model, |this, _, cx| this.refresh(cx)),
        ];
        let mut this = Self {
            model,
            subject,
            body,
            branch: None,
            parts: Vec::new(),
            lines: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            menu: None,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    fn workspace<'a>(&self, cx: &'a App) -> Option<&'a Workspace> {
        self.model.read(cx).state().app.overview()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        (self.branch, self.parts, self.lines) = (None, Vec::new(), Vec::new());
        let state = &self.model.read(cx).state().app;
        let Some(workspace) = state.overview() else {
            return;
        };
        let Some(task) = state.task(workspace) else {
            return;
        };
        let parts = task.members.iter().map(|member| {
            let status = state.status_of(member);
            Part {
                path: member.path.clone(),
                name: workspace.name_of(&member.path),
                is_chosen: workspace.doing.takes(&member.path),
                files: status.map(ChangedFile::all).unwrap_or_default(),
                what: state.to_commit(member),
                pull: state
                    .pull_of(workspace, &member.path, &task.branch)
                    .cloned(),
            }
        });
        self.parts = parts.collect();
        for (at, part) in self.parts.iter().enumerate() {
            self.lines.push(Line::Part(at));
            self.lines
                .extend(part.pull.as_ref().map(|_| Line::Pull(at)));
            let files = 0..part.files.len();
            self.lines.extend(files.map(|file| Line::File(at, file)));
        }
        self.branch = Some((task.branch, state.tasks(workspace).len() - 1));
        let draft = &workspace.doing.draft;
        let (subject, body) = (draft.subject.clone(), draft.body.clone());
        self.subject
            .update(cx, |field, cx| field.set_text(&subject, cx));
        self.body.update(cx, |field, cx| field.set_text(&body, cx));
    }

    fn is_open(&self, part: usize, file: usize, cx: &App) -> bool {
        let of = &self.parts[part];
        let open = self.workspace(cx).and_then(|one| one.doing.open.as_ref());
        open.is_some_and(|open| open.member == of.path && open.file == of.files[file].path)
    }

    /// Opens the file `by` files from the one that is open, or the first one. The names of
    /// the repositories between them are passed over.
    pub(crate) fn step(&self, by: i32, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.lines.iter().enumerate();
        let files = lines.filter_map(|(line, what)| match *what {
            Line::File(part, file) => Some((line, part, file)),
            Line::Part(_) | Line::Pull(_) => None,
        });
        let files: Vec<_> = files.collect();
        let Some(last) = files.len().checked_sub(1) else {
            return;
        };
        let mut all = files.iter();
        let open = all.position(|(_, part, file)| self.is_open(*part, *file, cx));
        let to = open.map_or(0, |at| at.saturating_add_signed(by as isize).min(last));
        if open == Some(to) {
            return;
        }
        let (line, part, file) = files[to];
        self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
        let of = &self.parts[part];
        let show = TaskMessage::FileOpened(of.path.clone(), of.files[file].row);
        sends(&self.model, show.into())(window, cx);
    }

    /// The other tasks, and a new one.
    fn open_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.model.read(cx).state().app;
        let Some(workspace) = state.overview() else {
            return;
        };
        let item = |label: String, message: TaskMessage| {
            MenuItem::new(label, sends(&self.model, message.into()))
        };
        let on_screen = self.branch.as_ref().map(|(branch, _)| branch);
        let tasks = state.tasks(workspace).into_iter();
        let tasks = tasks.map(|task| {
            let is_shown = Some(&task.branch) == on_screen;
            let shown = TaskMessage::Shown(task.branch.clone());
            item(task.branch, shown).icon(if is_shown { Icon::Check } else { Icon::Branch })
        });
        let tasks: Vec<_> = tasks.collect();
        let start = state.text.get("task.more").to_owned() + "…";
        let start = item(start, TaskMessage::StartAsked).icon(Icon::Plus);
        let is_connected = state.forge.is_connected();
        let again = state.text.get("pulls.again").to_owned();
        let again = item(again, TaskMessage::Pulls(PullsMessage::Refreshed)).icon(Icon::Refresh);
        let again = is_connected.then_some(again);
        let menu = cx.new(|cx| {
            let menu = tasks.into_iter().fold(Menu::new(cx).at(at), Menu::item);
            let menu = menu.separator().item(start);
            again.into_iter().fold(menu, Menu::item)
        });
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }

    fn line(&self, at: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        match self.lines[at] {
            Line::Part(part) => self.part(part, text, theme).into_any_element(),
            Line::Pull(part) => match &self.parts[part].pull {
                Some(pull) => self.pull(part, pull, text, theme).into_any_element(),
                None => div().into_any_element(),
            },
            Line::File(part, file) => self.file(part, file, at, theme, cx).into_any_element(),
        }
    }

    fn part(&self, at: usize, text: &Catalogue, theme: Theme) -> impl IntoElement + use<> {
        let part = &self.parts[at];
        let model = self.model.clone();
        let path = part.path.clone();
        let label = text.fill("task.choose", &[("repository", &part.name)]);
        let chosen = Checkbox::new(
            ("task-member", at),
            label,
            if part.is_chosen {
                Checked::Yes
            } else {
                Checked::No
            },
            move |now, window, cx| {
                let chosen = TaskMessage::Chosen(path.clone(), now);
                sends(&model, chosen.into())(window, cx);
            },
        );
        crate::areas::heading(
            ("task-part", at),
            Some(chosen.into_any_element()),
            part.name.clone(),
            part.files.len(),
            theme,
        )
    }

    /// `#12`, and where its checks and its review are.
    fn pull(
        &self,
        at: usize,
        pull: &PullRequest,
        text: &Catalogue,
        theme: Theme,
    ) -> impl IntoElement + use<> {
        let signs: Vec<_> = checks(pull.checks)
            .into_iter()
            .chain(review(pull.review))
            .collect();
        let said = signs.iter().map(|(_, _, key)| text.get(key));
        let said = said.collect::<Vec<_>>().join(" · ");
        let open = sends(&self.model, Message::OpenUrl(pull.url.clone()));
        let number = format!("#{}", pull.number);
        let heard = format!("{number}, {said}, {}", text.get("pr.open"));
        div()
            .id(("task-pull", at))
            .debug_selector(|| format!("task-pull-{at}"))
            .role(Role::Link)
            .aria_label(heard)
            .tab_index(0)
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(theme.muted)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |style| style.border_color(theme.accent))
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .on_click(move |_, window, cx| open(window, cx))
            .child(icon(Icon::PullRequest, px(14.), theme.muted))
            .child(div().flex_none().text_color(theme.text).child(number))
            .children(signs.into_iter().map(|(glyph, tone, _)| {
                icon(glyph, px(12.), crate::pull_request::ink(tone, &theme))
            }))
            .child(Cut::new("said", said).flex_1().min_w_0())
    }

    fn file(
        &self,
        part: usize,
        at: usize,
        line: usize,
        theme: Theme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let of = &self.parts[part];
        let file = &of.files[at];
        let text = &self.model.read(cx).state().app.text;
        let is_open = self.is_open(part, at, cx);
        // With something staged, or without its tick, it stays where it is.
        let what = of.what.as_ref().filter(|_| of.is_chosen);
        let is_taken = what.is_some_and(|what| what.paths.contains(&file.path));
        let (letter, color) = mark(&file.what, theme);
        let (folder, name) = split(&file.path);
        let taken = text.get(if is_taken {
            "task.taken"
        } else {
            "task.not-taken"
        });
        let heard = format!(
            "{}, {}, {taken}",
            file.path.display(),
            what_happened(&file.what, text)
        );
        let show = TaskMessage::FileOpened(of.path.clone(), file.row);
        let show = sends(&self.model, show.into());
        div()
            .id(("task-file", line))
            .debug_selector(|| format!("task-file-{line}"))
            .role(Role::ListBoxOption)
            .aria_label(heard)
            .aria_selected(is_open)
            .when(is_open, |row| row.aria_active_descendant())
            .h(px(ROW))
            .w_full()
            .pl(px(36.))
            .pr_3()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .map(|row| match is_open {
                true => row.bg(theme.selection),
                false => row.hover(move |style| style.bg(theme.hover)),
            })
            .on_click(move |_, window, cx| show(window, cx))
            .child(
                Cut::new("path", file.path.display().to_string())
                    .flex_1()
                    .min_w_0()
                    .when(!is_taken, |path| path.text_color(theme.muted))
                    .drawn(
                        div()
                            .flex()
                            .children(folder.map(|folder| {
                                div()
                                    .flex_shrink(1.)
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.muted)
                                    .child(folder)
                            }))
                            .child(div().flex_none().max_w_full().truncate().child(name)),
                    ),
            )
            .child(div().flex_none().text_xs().text_color(color).child(letter))
    }

    fn heading(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let (branch, others) = self.branch.clone().unwrap_or_default();
        let count = self.parts.len();
        let many = text.fill("task.repositories", &[("count", &count)]);
        let more = match others {
            0 => text.get("task.more"),
            _ => text.plural(others, "task.others.one", "task.others.other"),
        };
        let more = more.replace("{count}", &others.to_string());
        div()
            .flex_none()
            .px_3()
            .pb_2()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(icon(Icon::Branch, px(14.), theme.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(one_line("task-branch", branch))
                    .child(
                        one_line("task-count", many)
                            .text_xs()
                            .text_color(theme.muted),
                    ),
            )
            .child(
                IconButton::new("task-more", Icon::ChevronDown, more)
                    .open(self.menu.is_some())
                    .opens(cx.processor(|this, below, window, cx| {
                        this.open_menu(below, window, cx);
                    })),
            )
    }

    fn composer(&self, workspace: &Workspace, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let text = &state.text;
        let say = |key: &str| text.get(key).to_owned();
        let is_idle = !workspace.is_under_way();
        let count = state.plan(workspace).map_or(0, |plan| plan.parts.len());
        let label = match count {
            0 => text.get("task.nothing-to-commit"),
            _ => text.plural(count, "task.commit.one", "task.commit.other"),
        };
        let label = label.replace("{count}", &count.to_string());
        let ready = count > 0 && is_idle && workspace.doing.draft.is_ready();
        let is_any = self.parts.iter().any(|part| part.is_chosen);
        let press = |message: TaskMessage| {
            let send = sends(&self.model, message.into());
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| send(window, cx)
        };
        let sign_off = SharedString::from(say("commit.sign-off"));
        let is_signed = workspace.doing.draft.sign_off;
        let sign = || {
            let toggled = TaskMessage::SignOffToggled(!is_signed);
            sends(&self.model, toggled.into())
        };
        let (tick, words) = (sign(), sign());
        let sign_off = worded(
            "task-sign-off-words",
            Checkbox::new(
                "task-sign-off",
                sign_off.clone(),
                if is_signed { Checked::Yes } else { Checked::No },
                move |_, window, cx| tick(window, cx),
            ),
            sign_off,
            words,
        );
        div()
            .debug_selector(|| "task-composer".into())
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .child(self.subject.clone())
            .child(div().h(px(72.)).child(self.body.clone()))
            .child(
                div()
                    .px_1()
                    .flex()
                    .text_xs()
                    .text_color(theme.muted)
                    .child(sign_off.debug_selector(|| "task-sign-off-words".into())),
            )
            .children((!is_any).then(|| {
                let said = div().px_1().text_xs().text_color(theme.muted);
                said.reads("task-lacks", say("task.lacks.repository"))
                    .announced()
            }))
            .child(
                Button::new("task-commit", label)
                    .primary()
                    .full_width()
                    .disabled(!ready)
                    .on_click(press(TaskMessage::CommitAsked)),
            )
            .child(
                // One below the other where the column is narrow.
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div().flex_auto().max_w_full().child(
                            Button::new("task-push", say("task.push"))
                                .icon(Icon::ArrowUp)
                                .full_width()
                                .disabled(!is_idle || !is_any)
                                .on_click(press(TaskMessage::PushAsked)),
                        ),
                    )
                    .child(
                        div().flex_auto().max_w_full().child(
                            Button::new("task-pulls", say("pulls.ask"))
                                .icon(Icon::PullRequest)
                                .full_width()
                                .disabled(!is_idle || !is_any)
                                .on_click(press(TaskMessage::Pulls(PullsMessage::Asked))),
                        ),
                    ),
            )
    }
}

impl Render for TaskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for (name, field) in [
            ("hidegit-task-subject", &self.subject),
            ("hidegit-task-body", &self.body),
        ] {
            let handle = field.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(name, &handle, window, cx));
        }
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let column = div()
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(theme.text);
        let Some(workspace) = state.overview().filter(|_| self.branch.is_some()) else {
            let start = sends(&self.model, TaskMessage::StartAsked.into());
            let label = state.text.get("command.start-task").to_owned() + "…";
            // Two of them make a task, and one may be the outer repository.
            let can_start = state.overview().is_some_and(|one| !one.members.is_empty());
            return column
                .child(beside(&state.text, cx))
                .when(can_start, |column| {
                    column.child(
                        div().flex().justify_center().child(
                            Button::new("task-start", label)
                                .icon(Icon::Branch)
                                .on_click(move |_, window, cx| start(window, cx)),
                        ),
                    )
                })
                .into_any_element();
        };
        let (heading, composer) = (
            self.heading(cx).into_any_element(),
            self.composer(workspace, cx).into_any_element(),
        );
        let rows = uniform_list(
            "task-lines",
            self.lines.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range.map(|at| this.line(at, cx)).collect()
            }),
        );
        let label = state.text.get("view.changes").to_owned();
        column
            .debug_selector(|| "task".into())
            .child(heading)
            .child(
                div()
                    .id("task-files")
                    .role(Role::ListBox)
                    .aria_label(label)
                    .flex_1()
                    .min_h_0()
                    .child(rows.track_scroll(&self.scroll).size_full()),
            )
            .child(composer)
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
            .into_any_element()
    }
}
