//! The bar across the top of the window, which is also its title bar. Three
//! cells answer three questions: which repository, which branch, and what to do
//! next.

use gpui::{
    AnyElement, App, Context, DismissEvent, Div, ElementId, Entity, Focusable as _, FontWeight,
    IntoElement, MouseButton, Render, Role, SharedString, Stateful, Subscription, Window, anchored,
    deferred, div, point, prelude::*, px,
};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::next::Sync;
use hidegit_app::state::{App as State, OpenRepo, Operation};
use hidegit_app::workspaces::folder_name;
use hidegit_app::workspaces::making::MakingMessage;
use hidegit_core::model::{Head, RepoState};
use hidegit_core::ops::ForceMode;
use hidegit_forge::PrRole;

use crate::branches;
use crate::chrome::{self, TRAFFIC_LIGHTS};
use crate::components::{Accessible as _, Badge, IconButton};
use crate::icons::{Icon, icon};
use crate::layers;
use crate::menu::{Menu, MenuItem};
use crate::menus;
use crate::model::Model;
use crate::motion;
use crate::picker::{Action, List, Picker, Row};
use crate::theme::{ActiveTheme, Theme};
use crate::workspace;

/// How tall the bar is. The window's traffic lights are centred in it.
pub const HEIGHT: f32 = 52.;

/// Where the repository's cell ends, which is where the left column does, if there is room.
const REPOSITORY_END: f32 = 300.;
/// The button with the menus, and as much room on one side of it as on the other: the cell
/// beside it lights up to its edge.
const MENUS: f32 = 44.;
const BRANCH_WIDTH: f32 = 230.;
const SYNC_WIDTH: f32 = 230.;
/// How much each of the three gives up of what a narrow window lacks, beside how wide it
/// is. What the third does can be read to its end where the names are cut.
const YIELDS: [f32; 3] = [1., 0.75, 0.4];
/// None of them gets narrower.
const LEAST: f32 = 140.;
/// What of the bar is left empty at the least.
const GRIP: f32 = 48.;

type Dismiss = Box<dyn Fn(&mut Window, &mut App)>;

/// Which of the bar's panels is open.
enum Open {
    Repositories(Entity<Picker>),
    Branches(Entity<Picker>),
    /// The same lists, opened from the button of the pull requests and below it.
    PullRequests(Entity<Picker>),
    Sync(Entity<Menu>),
    Menus(Entity<Menu>),
}

pub struct Bar {
    model: Entity<Model>,
    open: Option<(Open, Subscription)>,
    _model: Subscription,
}

impl std::fmt::Debug for Bar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bar").finish_non_exhaustive()
    }
}

impl Bar {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let changed = cx.observe(&model, |this, _, cx| this.refresh(cx));
        Self {
            model,
            open: None,
            _model: changed,
        }
    }

    /// Brings an open panel up to date with the repository.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some((open, _)) = &self.open else {
            return;
        };
        // The menus of macOS reach the search and the like from here too.
        if layers::covers(self.model.read(cx).state()) {
            self.open = None;
            return;
        }
        let (picker, lists) = match open {
            Open::Repositories(picker) => (picker.clone(), self.repositories(cx)),
            Open::Branches(picker) | Open::PullRequests(picker) => {
                (picker.clone(), self.branches(cx))
            }
            Open::Sync(_) | Open::Menus(_) => return,
        };
        if lists.is_empty() {
            self.open = None;
            return;
        }
        // Later, because it may be the panel's own message that got here.
        cx.defer(move |cx| picker.update(cx, |picker, cx| picker.set_lists(lists, cx)));
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }

    /// Opens the list of repositories: the open ones, then the recent ones.
    pub fn open_repositories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lists = self.repositories(cx);
        let text = self.model.read(cx).state().app.text.clone();
        let (open, clone, gather) = (
            self.sends(Message::OpenDialogRequested),
            self.sends(Message::ClonePromptRequested),
            self.sends(MakingMessage::Asked { is_new: true }.into()),
        );
        let picker = cx.new(|cx| {
            Picker::new(
                text.get("repositories.search").to_owned(),
                text.get("selector.no-match").to_owned(),
                lists,
                window,
                cx,
            )
            .action(Action::new(
                Icon::Folder,
                text.get("repositories.open").to_owned(),
                open,
            ))
            .action(Action::new(
                Icon::Remote,
                text.get("repositories.clone").to_owned(),
                clone,
            ))
            .action(
                Action::new(
                    Icon::Plus,
                    text.get("command.new-workspace").to_owned() + "…",
                    gather,
                )
                .small(),
            )
        });
        self.show(picker, Open::Repositories, window, cx);
    }

    /// Opens the branch selector on one of its lists, below what stands for it in the bar.
    pub fn open_branches(&mut self, list: usize, window: &mut Window, cx: &mut Context<Self>) {
        let lists = self.branches(cx);
        if lists.is_empty() {
            return;
        }
        // Worktrees and submodules add their names to the row of lists.
        let width = if lists.len() > 5 { 620. } else { 440. };
        let text = self.model.read(cx).state().app.text.clone();
        let picker = cx.new(|cx| {
            let mut picker = Picker::new(
                text.get("selector.search").to_owned(),
                text.get("selector.no-match").to_owned(),
                lists,
                window,
                cx,
            )
            .width(px(width));
            picker.show_list(list, cx);
            picker
        });
        let what = match list {
            branches::PULL_REQUESTS => Open::PullRequests,
            _ => Open::Branches,
        };
        self.show(picker, what, window, cx);
    }

    fn show(
        &mut self,
        picker: Entity<Picker>,
        what: fn(Entity<Picker>) -> Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        picker.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&picker, |this, _, _: &DismissEvent, cx| this.close(cx));
        self.open = Some((what(picker), closed));
        cx.notify();
    }

    /// Opens the menu with every way to sync.
    pub fn open_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.model.read(cx).state().app;
        let Some((index, repo)) = active(state) else {
            return;
        };
        let text = state.text.clone();
        let has_remote = repo.default_remote().is_some();
        let can_push = repo.push_target().is_some();
        let tracks = repo.push_target().is_some_and(|to| !to.set_upstream);
        let push = |force| self.sends(Message::Repo(index, RepoMessage::PushRequested { force }));
        let say = |key: &str| text.get(key).to_owned();
        let without = |is_there: bool, key: &str| {
            let key = match (has_remote, can_push) {
                (false, _) => "menu.why.no-remote",
                (true, false) => "menu.why.no-branch",
                (true, true) => key,
            };
            (!is_there).then(|| say(key))
        };

        let mut items = vec![
            MenuItem::new(
                say("sync.fetch"),
                self.sends(Message::Repo(index, RepoMessage::FetchRequested)),
            )
            .icon(Icon::Refresh)
            .off(without(has_remote, "menu.why.no-remote")),
            MenuItem::new(
                say("sync.pull"),
                self.sends(Message::Repo(index, RepoMessage::PullRequested)),
            )
            .icon(Icon::ArrowDown)
            .off(without(tracks, "menu.why.not-published")),
            MenuItem::new(say("sync.push"), push(ForceMode::None))
                .icon(Icon::ArrowUp)
                .off(without(can_push, "menu.why.not-published")),
            MenuItem::new(say("sync.push.lease"), push(ForceMode::WithLease))
                .icon(Icon::Warning)
                .danger()
                .off(without(tracks, "menu.why.not-published")),
        ];
        let add = MenuItem::new(
            say("remote.add"),
            self.sends(Message::PromptRequested(Box::new(branches::add_remote(
                &text,
            )))),
        )
        .icon(Icon::Plus);

        let menu = cx.new(|cx| {
            items
                .drain(..)
                .fold(Menu::new(cx), Menu::item)
                .separator()
                .item(add)
        });
        self.show_menu(menu, Open::Sync, window, cx);
    }

    /// Opens the menus macOS has at the top of the screen.
    pub fn open_menus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = cx.new(|cx| {
            let menu = Menu::new(cx);
            menus::popup(&self.model, menu, window, cx)
        });
        self.show_menu(menu, Open::Menus, window, cx);
    }

    fn show_menu(
        &mut self,
        menu: Entity<Menu>,
        what: fn(Entity<Menu>) -> Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = window.focused(cx).map(|focus| focus.downgrade());
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe_in(
            &menu,
            window,
            move |this, _, _: &DismissEvent, window, cx| {
                if let Some(before) = before.as_ref().and_then(|focus| focus.upgrade()) {
                    before.focus(window, cx);
                }
                this.close(cx);
            },
        );
        self.open = Some((what(menu), closed));
        cx.notify();
    }

    fn sends(&self, message: Message) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        sends(&self.model, message)
    }

    fn branches(&self, cx: &App) -> Vec<List> {
        let state = &self.model.read(cx).state().app;
        active(state).map_or_else(Vec::new, |(index, repo)| {
            branches::lists(&self.model, index, repo, state)
        })
    }

    /// Those of a workspace together, then the others that are open, then the recent
    /// ones. A repository is in it once.
    fn repositories(&self, cx: &App) -> Vec<List> {
        let state = &self.model.read(cx).state().app;
        let text = &state.text;
        let mut rows: Vec<Row> = Vec::new();
        for workspace in &state.workspaces {
            let section = match state.workspaces.len() {
                1 => text.get("bar.workspace").to_owned(),
                _ => text.fill("bar.workspace.of", &[("workspace", &workspace.name())]),
            };
            let section = SharedString::from(section);
            rows.extend(workspace.all().map(|member| {
                let name = workspace.name_of(&member.path);
                let summary = state.summary_of(member);
                let row = self.repository(&member.path, name, state);
                let row = match summary {
                    Some(Ok(summary)) => row
                        .detail(workspace::whereabouts(&summary, text))
                        .marks([workspace::mark(&summary, text)]),
                    Some(Err(error)) => row.detail(workspace::trouble(&error, text)),
                    None => row,
                };
                row.section(section.clone())
            }));
        }
        let is_apart = |path: &std::path::Path| state.workspace_of(path).is_none();
        let open = state.repos.iter().filter(|repo| is_apart(&repo.path));
        rows.extend(open.map(|repo| {
            self.repository(&repo.path, repo.name(), state)
                .detail(repo.head_label(text))
                .section(text.get("repositories.section.open").to_owned())
        }));
        let is_open = |path: &std::path::Path| state.repos.iter().any(|repo| repo.path == path);
        let recents = state.recents.iter();
        let recents = recents.filter(|path| !is_open(path) && is_apart(path));
        rows.extend(recents.map(|path| {
            let folder = path.parent().map(|parent| parent.display().to_string());
            self.repository(path, folder_name(path), state)
                .detail(folder.unwrap_or_default())
                .section(text.get("repositories.section.recent").to_owned())
        }));
        vec![List::new(
            String::new(),
            text.get("repositories.none").to_owned(),
            rows,
        )]
    }

    /// A repository in the list: goes to it, opening it if it is not open. Its menu
    /// closes it, or takes it off the list.
    fn repository(&self, path: &std::path::Path, name: String, state: &State) -> Row {
        let text = &state.text;
        let open = state.repos.iter().position(|repo| repo.path == path);
        let (icon, chosen, menu) = match open {
            Some(index) => (
                Icon::Folder,
                Message::RepositorySelected(index),
                Some(("repositories.close", Message::CloseRepository(index))),
            ),
            None => {
                let icon = match state.workspace_of(path) {
                    Some(_) => Icon::Folder,
                    None => Icon::History,
                };
                let is_recent = state.recents.iter().any(|recent| recent == path);
                let forget = Message::RepositoryForgotten(path.to_path_buf());
                (
                    icon,
                    Message::OpenRepository(path.to_path_buf()),
                    is_recent.then_some(("repositories.forget", forget)),
                )
            }
        };
        let row = Row::new(icon, name, self.sends(chosen));
        let row = row.current(open.is_some() && state.active == open);
        let Some((label, message)) = menu else {
            return row;
        };
        let (model, label) = (self.model.clone(), text.get(label).to_owned());
        row.menu(move |menu| {
            let item = MenuItem::new(label.clone(), sends(&model, message.clone()));
            menu.item(item.icon(Icon::Close))
        })
    }

    /// The panel hanging from a cell, over something that takes the press that
    /// closes it: without that, pressing the cell again would close the panel and
    /// open it anew.
    fn panel(&self, which: fn(&Open) -> bool, window: &Window) -> Option<AnyElement> {
        let (open, _) = self.open.as_ref().filter(|(open, _)| which(open))?;
        let (panel, dismiss): (AnyElement, Dismiss) = match open {
            Open::Repositories(picker) | Open::Branches(picker) | Open::PullRequests(picker) => {
                let this = picker.clone();
                (
                    picker.clone().into_any_element(),
                    Box::new(move |window, cx| {
                        this.update(cx, |picker, cx| picker.close(window, cx));
                    }),
                )
            }
            // A menu closes itself.
            Open::Sync(menu) | Open::Menus(menu) => {
                (menu.clone().into_any_element(), Box::new(|_, _| {}))
            }
        };
        let all = window.viewport_size();
        Some(
            div()
                .absolute()
                .top(px(HEIGHT + 4.))
                .left_0()
                .child(deferred(
                    anchored().position(point(px(0.), px(0.))).child(
                        div()
                            .w(all.width)
                            .h(all.height)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                dismiss(window, cx)
                            }),
                    ),
                ))
                .child(
                    deferred(
                        anchored()
                            .snap_to_window_with_margin(px(8.))
                            .child(motion::arrives("panel-shown", -4., div().child(panel))),
                    )
                    .priority(1),
                )
                .into_any_element(),
        )
    }
}

pub(crate) fn sends(
    model: &Entity<Model>,
    message: Message,
) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
    let model = model.clone();
    move |window, cx| {
        let message = message.clone();
        model.update(cx, |model, cx| model.send(message, window, cx));
    }
}

fn active(state: &State) -> Option<(usize, &OpenRepo)> {
    let index = state.active?;
    Some((index, state.repos.get(index)?))
}

/// What the branch cell calls itself: Git's own word for an operation that owns
/// the branch until it is finished.
pub(crate) fn branch_caption(state: RepoState) -> &'static str {
    match state {
        RepoState::Clean => "bar.branch",
        RepoState::Merging => "bar.merging",
        RepoState::Rebasing => "bar.rebasing",
        RepoState::CherryPicking => "bar.cherry-picking",
        RepoState::Reverting => "bar.reverting",
        RepoState::Bisecting => "bar.bisecting",
    }
}

fn then_push(ahead: usize) -> &'static str {
    if ahead == 1 {
        "sync.then-push.one"
    } else {
        "sync.then-push.other"
    }
}

/// What the third cell says instead of the next step.
fn under_way(how_far: String, what: String, theme: Theme) -> Stateful<Div> {
    let heard = how_far.clone();
    let how_far = div().truncate().text_xs().child(how_far);
    let what_it_is = div().truncate().text_sm().font_weight(FontWeight::SEMIBOLD);
    div()
        .id("bar-running")
        .debug_selector(|| "bar-running".into())
        // Its beginning is read out, and not every step of it.
        .role(Role::Status)
        .aria_label(what.clone())
        .aria_description(heard)
        .announced()
        .relative()
        .h_full()
        .px_3()
        .flex()
        .items_center()
        .gap_2p5()
        .child(motion::spinner(px(16.), theme.accent))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(how_far.text_color(theme.muted))
                .child(what_it_is.child(what)),
        )
}

/// Where a cell of the bar is. A press there is not one on the title bar, and the cell
/// has had it by then: what it opens gives the keyboard back to it.
fn place() -> Div {
    div()
        .relative()
        .h_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Two lines beside an icon, the whole height of the bar.
fn cell(
    id: impl Into<ElementId>,
    glyph: Icon,
    above: SharedString,
    name: SharedString,
    theme: Theme,
) -> Stateful<Div> {
    let id = id.into();
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(|| selector)
        .role(Role::Button)
        .aria_label(format!("{above}: {name}"))
        .tab_index(0)
        .h_full()
        .min_w_0()
        .px_3()
        .flex()
        .items_center()
        .gap_2p5()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .child(icon(glyph, px(16.), theme.muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted)
                        .child(above),
                )
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                ),
        )
}

impl Bar {
    fn menus_button(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let label = self.model.read(cx).state().app.text.get("menu.open");
        div()
            .relative()
            .flex_none()
            .h_full()
            .w(px(MENUS))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    // The field being typed in keeps the keyboard, or there
                    // would be nothing to cut from or to paste into.
                    .capture_any_mouse_down(|_, window, _| window.prevent_default())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        IconButton::new("bar-menus", Icon::Menu, label.to_owned())
                            .open(matches!(self.open, Some((Open::Menus(_), _))))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_menus(window, cx)),
                            ),
                    ),
            )
            // Below the button, and not below the room around it.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px((MENUS - 28.) / 2.))
                    .children(self.panel(|open| matches!(open, Open::Menus(_)), window)),
            )
    }

    fn repository_cell(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let text = &state.text;
        let around =
            active(state).and_then(|(_, repo)| Some((state.workspace_of(&repo.path)?, repo)));
        let above = match around {
            Some((workspace, repo)) if workspace.root.path != repo.path => {
                text.fill("bar.repository.in", &[("workspace", &workspace.name())])
            }
            Some(_) => text.get("bar.workspace").to_owned(),
            None => text.get("bar.repository").to_owned(),
        };
        let name = match (active(state), state.opening.last()) {
            (Some((_, repo)), _) => repo.name(),
            (None, Some(opening)) => folder_name(&opening.path),
            (None, None) => text.get("bar.repository.none").to_owned(),
        };
        let before = if chrome::keeps_traffic_lights(window) {
            TRAFFIC_LIGHTS
        } else if menus::HAS_BUTTON {
            MENUS
        } else {
            0.
        };
        place()
            .flex_shrink(YIELDS[0])
            .w(px(REPOSITORY_END - before))
            .min_w(px(LEAST))
            .child(
                cell(
                    "bar-repository",
                    Icon::Folder,
                    above.into(),
                    name.into(),
                    theme,
                )
                .child(icon(Icon::ChevronDown, px(12.), theme.muted))
                .on_click(cx.listener(|this, _, window, cx| this.open_repositories(window, cx))),
            )
            .children(self.panel(|open| matches!(open, Open::Repositories(_)), window))
    }

    fn branch_cell(
        &self,
        repo: &OpenRepo,
        text: &Catalogue,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        // The name has the line for itself: with more after it, it is cut off.
        let (caption, label) = match &repo.head {
            Head::Unborn { name } => ("bar.branch.unborn", name.short.clone()),
            _ => (branch_caption(repo.state), repo.head_label(text)),
        };
        place()
            .flex_shrink(YIELDS[1])
            .w(px(BRANCH_WIDTH))
            .min_w(px(LEAST))
            .border_l_1()
            .border_color(theme.border)
            .child(
                cell(
                    "bar-branch",
                    Icon::Branch,
                    text.get(caption).to_owned().into(),
                    label.into(),
                    theme,
                )
                .child(icon(Icon::ChevronDown, px(12.), theme.muted))
                .on_click(cx.listener(|this, _, window, cx| this.open_branches(0, window, cx))),
            )
            .children(self.panel(|open| matches!(open, Open::Branches(_)), window))
    }

    fn sync_cell(
        &self,
        index: usize,
        repo: &OpenRepo,
        text: &Catalogue,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let cell = match &repo.pending {
            Some(operation) => self
                .running(index, operation, text, theme)
                .into_any_element(),
            None if repo.working.is_some() => {
                let what = repo.working.as_deref().unwrap_or_default();
                Self::working(what, text, theme).into_any_element()
            }
            None => self
                .next_step(index, repo, text, theme, cx)
                .into_any_element(),
        };
        place()
            .flex_shrink(YIELDS[2])
            .w(px(SYNC_WIDTH))
            .min_w(px(LEAST))
            .border_x_1()
            .border_color(theme.border)
            .child(cell)
            .children(self.panel(|open| matches!(open, Open::Sync(_)), window))
    }

    /// Something that is done here, takes a while, and is not stopped half way.
    fn working(what: &str, text: &Catalogue, theme: Theme) -> impl IntoElement + use<> {
        let above = text.get("operation.working").to_owned();
        under_way(above, what.to_owned(), theme).child(motion::progress(
            "bar-progress",
            None,
            theme.accent,
        ))
    }

    /// The one thing to do next, and a menu with the others.
    fn next_step(
        &self,
        index: usize,
        repo: &OpenRepo,
        text: &Catalogue,
        theme: Theme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let sync = Sync::of(repo);
        let glyph = match sync {
            Sync::NoRemote => Icon::Remote,
            Sync::Fetch => Icon::Refresh,
            Sync::Pull { .. } => Icon::ArrowDown,
            Sync::Push { .. } | Sync::Publish => Icon::ArrowUp,
        };
        // What the next step is about: the commits waiting behind a pull, or
        // where the branch goes.
        let above = match sync {
            Sync::NoRemote => text.get("sync.only-here").to_owned(),
            Sync::Pull { ahead, .. } if ahead > 0 => {
                text.fill(then_push(ahead), &[("count", &ahead)])
            }
            _ => repo
                .push_target()
                .map(|target| target.remote)
                .or_else(|| repo.default_remote())
                .unwrap_or_default(),
        };
        let act = match sync.message() {
            Some(message) => self.sends(Message::Repo(index, message)),
            None => self.sends(Message::PromptRequested(Box::new(branches::add_remote(
                text,
            )))),
        };
        div()
            .h_full()
            .flex()
            .child(
                cell(
                    "bar-sync",
                    glyph,
                    above.into(),
                    sync.label(text).into(),
                    theme,
                )
                .flex_1()
                // It opens nothing, so the keyboard stays where it is.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| act(window, cx)),
            )
            .child(
                div()
                    .id("bar-sync-more")
                    .debug_selector(|| "bar-sync-more".into())
                    .role(Role::Button)
                    .aria_label(text.get("sync.more").to_owned())
                    .tab_index(0)
                    .flex_none()
                    .h_full()
                    .w(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .on_click(cx.listener(|this, _, window, cx| this.open_sync(window, cx)))
                    .child(icon(Icon::ChevronDown, px(12.), theme.muted)),
            )
    }

    /// A fetch, pull or push under way: how far it is, and the way out.
    fn running(
        &self,
        index: usize,
        operation: &Operation,
        text: &Catalogue,
        theme: Theme,
    ) -> impl IntoElement + use<> {
        let cancel = self.sends(Message::Repo(index, RepoMessage::OperationCancelled));
        under_way(operation.detail(text), operation.label.clone(), theme)
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        IconButton::new(
                            "bar-cancel",
                            Icon::Close,
                            text.get("sync.cancel").to_owned(),
                        )
                        .on_click(move |_, window, cx| cancel(window, cx)),
                    ),
            )
            .child(motion::progress(
                "bar-progress",
                operation.fraction(),
                theme.accent,
            ))
    }

    fn right_side(
        &self,
        state: &State,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let text = &state.text;
        let button = |id, glyph, key: &str, message| {
            let act = self.sends(message);
            IconButton::new(id, glyph, text.get(key).to_owned())
                .on_click(move |_, window, cx| act(window, cx))
        };
        let waiting = active(state).map_or(0, |(_, repo)| {
            repo.prs
                .items
                .iter()
                .filter(|pr| pr.primary_role() == Some(PrRole::Reviewer))
                .count()
        });
        let is_open = matches!(self.open, Some((Open::PullRequests(_), _)));
        place()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .child(button(
                "bar-search",
                Icon::Search,
                "bar.search",
                Message::PaletteRequested,
            ))
            .when(active(state).is_some(), |row| {
                let button = IconButton::new(
                    "bar-pull-requests",
                    Icon::PullRequest,
                    text.get("selector.pull-requests").to_owned(),
                );
                let button = button
                    .open(is_open)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_branches(branches::PULL_REQUESTS, window, cx);
                    }));
                row.child(
                    place()
                        .flex()
                        .items_center()
                        .child(button)
                        .children(self.panel(|open| matches!(open, Open::PullRequests(_)), window)),
                )
            })
            .when(waiting > 0, |row| {
                row.child(Badge::new(waiting.to_string()))
            })
            .child(button(
                "bar-settings",
                Icon::Settings,
                "settings.title",
                Message::SettingsRequested,
            ))
    }
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((
            Open::Repositories(picker) | Open::Branches(picker) | Open::PullRequests(picker),
            _,
        )) = &self.open
        {
            let handle = picker.focus_handle(cx);
            self.model.update(cx, |model, cx| {
                model.field("hidegit-picker-field", &handle, window, cx);
            });
        }
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let repo = active(state);

        chrome::drag_area("bar", div())
            .debug_selector(|| "bar".into())
            .flex_none()
            .w_full()
            .h(px(HEIGHT))
            .flex()
            .items_center()
            .bg(theme.bar)
            .border_b_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .when(chrome::keeps_traffic_lights(window), |bar| {
                bar.child(div().flex_none().w(px(TRAFFIC_LIGHTS)))
            })
            .when(menus::HAS_BUTTON, |bar| {
                bar.child(self.menus_button(window, cx))
            })
            .child(self.repository_cell(window, cx))
            .children(repo.map(|(_, repo)| self.branch_cell(repo, &state.text, window, cx)))
            .children(
                repo.map(|(index, repo)| self.sync_cell(index, repo, &state.text, window, cx)),
            )
            // However narrow the window is, there is something to move it by.
            .child(div().flex_1().min_w(px(GRIP)))
            .child(self.right_side(state, window, cx))
            .children(chrome::captions(window, theme, &state.text))
    }
}

#[cfg(test)]
mod tests;
