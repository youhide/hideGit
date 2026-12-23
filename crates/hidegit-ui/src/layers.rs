//! What goes over the window: questions, prompts, menus of things to do, and the
//! panels that find something.
//!
//! Which of them is up is `hidegit-app`'s state, and so is what a key does to it.
//! This draws the one on top, which has the keyboard until it closes, and gives
//! it back to whatever had it before.

use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, FocusHandle, Focusable, FontWeight,
    IntoElement, KeyBinding, MouseButton, Render, Role, ScrollHandle, SharedString, Subscription,
    UniformListScrollHandle, WeakFocusHandle, Window, WindowHandle, actions, deferred, div, point,
    prelude::*, px,
};
use hidegit_app::keyboard::Modifiers;
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{
    ActionSheet, COMMAND_FIELD_ID, PROMPT_FIELD_IDS, Prompt, PromptKind, SEARCH_FIELD_ID,
};
use hidegit_app::{Hidegit, shortcuts};
use hidegit_core::ask::{Secret, Wanted};

use crate::components::{Accessible as _, Button, spoken};
use crate::icons::Icon;
use crate::keys::Press;
use crate::menu::{Menu, MenuItem};
use crate::model::Model;
use crate::motion;
use crate::scroll;
use crate::text_field::{self, TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

mod finders;
mod gather;
mod plan;
mod reference;
pub mod settings;
mod task;

use settings::Settings;

/// When a layer is drawn: after the window, its panels and its menus.
pub(crate) const PRIORITY: usize = 2;

const KEY_CONTEXT: &str = "Layer";

/// How far a panel is from the top of the window.
const ABOVE: f32 = 60.;

/// How wide a question is.
const DIALOG: f32 = 440.;

actions!(
    layer,
    [
        /// Moves to the next control of the layer.
        Next,
        /// Moves to the previous control of the layer.
        Previous
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", Next, Some(KEY_CONTEXT)),
        KeyBinding::new("shift-tab", Previous, Some(KEY_CONTEXT)),
    ]);
    settings::bind_keys(cx);
}

/// Every layer, the topmost first: the order `hidegit-app` gives them the
/// keyboard in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    /// Git or `ssh` waits for an answer.
    Question,
    DeviceCode,
    Confirmation,
    Prompt,
    /// What is to be in a workspace.
    Gather,
    /// The addresses of what is about to be cloned.
    CloneAll,
    /// A task in several repositories.
    BeginTask,
    /// What a commit in each of them comes to.
    CommitAll,
    /// A pull request in each of them.
    Propose,
    Sheet,
    Plan,
    Search,
    Palette,
    Shortcuts,
}

impl Layer {
    fn top(state: &Hidegit) -> Option<Self> {
        let app = &state.app;
        let planning = app.active_repo().is_some_and(|repo| repo.plan.is_some());
        let searching = app.active_repo().is_some_and(|repo| repo.search.is_some());
        [
            (!app.asking.is_empty(), Self::Question),
            (app.forge.connecting.is_some(), Self::DeviceCode),
            (app.confirming.is_some(), Self::Confirmation),
            (app.prompt.is_some(), Self::Prompt),
            (app.gathering.is_some(), Self::Gather),
            (app.cloning.is_some(), Self::CloneAll),
            (app.starting.is_some(), Self::BeginTask),
            (app.committing.is_some(), Self::CommitAll),
            (app.proposing.is_some(), Self::Propose),
            (app.sheet.is_some(), Self::Sheet),
            (planning, Self::Plan),
            (searching, Self::Search),
            (app.palette.is_some(), Self::Palette),
            (app.shortcuts_open, Self::Shortcuts),
        ]
        .into_iter()
        .find_map(|(up, layer)| up.then_some(layer))
    }
}

/// Whether something is up that has to be answered or closed first.
pub(crate) fn covers(state: &Hidegit) -> bool {
    Layer::top(state).is_some()
}

/// A text field of a layer, and what listens to it.
type Field = (Entity<TextField>, Subscription);

pub struct Layers {
    model: Entity<Model>,
    /// What has the keyboard in a layer without a text field.
    focus: FocusHandle,
    top: Option<Layer>,
    /// What had the keyboard before any layer did.
    before: Option<WeakFocusHandle>,
    /// The prompt's fields, and the prompt they were made for.
    prompt: Option<(PromptKind, Vec<Field>)>,
    /// The field for the answer to the question of that number. None for one that is
    /// answered with a button.
    answer: Option<(u64, Option<Field>)>,
    finder: Option<Field>,
    gathering: Option<gather::Typed>,
    beginning: Option<task::Beginning>,
    proposing: Option<task::Proposing>,
    sheet: Option<(Entity<Menu>, Subscription)>,
    /// The message of the plan's selected commit, while that is a reword.
    reword: Option<plan::Reword>,
    /// The plan's selected commit, and what is to happen to it.
    planned: Option<plan::Selected>,
    /// The panels' lists. One is up at a time.
    scroll: ScrollHandle,
    hits: UniformListScrollHandle,
    /// The pointer marked the row, and not a key.
    is_pointed_at: bool,
    settings: Option<WindowHandle<Settings>>,
    theme: SharedString,
    /// Whether the settings ask for less motion.
    is_still: bool,
    _model: Subscription,
}

impl std::fmt::Debug for Layers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Layers")
            .field("top", &self.top)
            .finish_non_exhaustive()
    }
}

impl Layers {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let changed = cx.observe_in(&model, window, |this, _, window, cx| {
            this.refresh(window, cx);
        });
        let theme = model.read(cx).state().app.theme_name().to_owned().into();
        let is_still = model.read(cx).state().app.reduce_motion;
        let mut this = Self {
            model,
            focus: cx.focus_handle(),
            top: None,
            before: None,
            prompt: None,
            answer: None,
            finder: None,
            gathering: None,
            beginning: None,
            proposing: None,
            sheet: None,
            reword: None,
            planned: None,
            scroll: ScrollHandle::new(),
            hits: UniformListScrollHandle::new(),
            is_pointed_at: false,
            settings: None,
            theme,
            is_still,
            _model: changed,
        };
        this.refresh(window, cx);
        this
    }

    fn send(&self, message: Message, window: &mut Window, cx: &mut App) {
        self.model
            .update(cx, |model, cx| model.send(message, window, cx));
    }

    /// Sends what `message` says once pressed.
    fn sends(
        &self,
        message: Message,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let model = self.model.clone();
        move |_, window, cx| {
            let message = message.clone();
            model.update(cx, |model, cx| model.send(message, window, cx));
        }
    }

    /// Catches up with what is open.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let state = self.model.read(cx).state();
        let app = &state.app;

        let theme = app.theme_name();
        if self.theme != theme {
            self.theme = theme.to_owned().into();
            let theme = Theme::chosen(app, window.appearance());
            cx.set_global(theme);
            cx.refresh_windows();
        }

        let is_still = self.model.read(cx).state().app.reduce_motion;
        if self.is_still != is_still {
            self.is_still = is_still;
            crate::motion::follow(is_still, cx);
            cx.refresh_windows();
        }

        let state = self.model.read(cx).state();
        if state.app.settings_open {
            self.open_settings(window, cx);
        }

        let top = Layer::top(self.model.read(cx).state());
        self.keep_prompt(window, cx);
        self.keep_gathering(window, cx);
        self.keep_beginning(window, cx);
        self.keep_proposing(window, cx);
        let is_next = self.keep_answer(window, cx);
        self.keep_finder(top, window, cx);
        self.keep_sheet(window, cx);
        self.keep_plan(window, cx);
        if !std::mem::take(&mut self.is_pointed_at) {
            self.keep_in_view(top, cx);
        }

        if top == self.top && !(is_next && top == Some(Layer::Question)) {
            return;
        }
        if self.top.is_none() {
            self.before = window.focused(cx).map(|focus| focus.downgrade());
        }
        self.top = top;
        // One of the rows' lists is up at a time, and starts from its top.
        self.hits = UniformListScrollHandle::new();
        match top {
            None => {
                if let Some(before) = self.before.take().and_then(|focus| focus.upgrade()) {
                    window.focus(&before, cx);
                }
            }
            Some(layer) => {
                let focus = self.first(layer, cx);
                window.focus(&focus, cx);
            }
        }
    }

    /// What has the keyboard when a layer opens.
    fn first(&self, layer: Layer, cx: &App) -> FocusHandle {
        let field = match layer {
            Layer::Question => self.answer.as_ref().and_then(|(_, field)| field.as_ref()),
            Layer::Prompt => self.prompt.as_ref().and_then(|(_, fields)| fields.first()),
            Layer::Search | Layer::Palette => self.finder.as_ref(),
            Layer::CloneAll | Layer::CommitAll => None,
            Layer::BeginTask => self.beginning.as_ref().map(|fields| &fields.name),
            Layer::Propose => self.proposing.as_ref().map(|fields| &fields.title),
            Layer::Gather => {
                let fields = self.gathering.as_ref();
                fields.map(|fields| fields.name.as_ref().unwrap_or(&fields.url))
            }
            Layer::Sheet => {
                let menu = self.sheet.as_ref();
                return menu.map_or(self.focus.clone(), |(menu, _)| menu.focus_handle(cx));
            }
            Layer::DeviceCode | Layer::Confirmation | Layer::Shortcuts | Layer::Plan => None,
        };
        field.map_or(self.focus.clone(), |(field, _)| field.focus_handle(cx))
    }

    fn keep_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.model.read(cx).state().app.prompt.as_ref();
        let same = match (prompt, &self.prompt) {
            (None, None) => true,
            (Some(prompt), Some((kind, _))) => prompt.kind == *kind,
            _ => false,
        };
        if same {
            return;
        }
        let prompt = prompt.cloned();
        self.prompt = prompt.map(|prompt| {
            let fields = (0..prompt.fields.len())
                .map(|at| Self::prompt_field(&prompt, at, window, cx))
                .collect();
            (prompt.kind, fields)
        });
    }

    fn prompt_field(
        prompt: &Prompt,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Field {
        let asked = &prompt.fields[at];
        let several_lines = takes_several_lines(&prompt.kind, at);
        let field = cx.new(|cx| {
            let field = TextField::new(asked.placeholder.clone(), window, cx);
            let mut field = if several_lines {
                field.multiline()
            } else if matches!(prompt.kind, PromptKind::PersonalAccessToken) {
                field.secret()
            } else {
                field
            };
            field.set_text(&asked.value, cx);
            // What is there is an answer already, and typing gives another.
            field.select_all(cx);
            field
        });
        let listens =
            cx.subscribe_in(
                &field,
                window,
                move |this, field, event, window, cx| match event {
                    TextFieldEvent::Edited => {
                        let typed = field.read(cx).text().to_owned();
                        this.send(Message::PromptChanged(at, typed), window, cx);
                    }
                    TextFieldEvent::Confirmed => this.confirm_prompt(at, window, cx),
                    TextFieldEvent::Cancelled => this.send(Message::PromptDismissed, window, cx),
                    TextFieldEvent::Blurred => {}
                },
            );
        (field, listens)
    }

    /// Enter in a field: goes ahead, or to the next field while something is
    /// still missing.
    fn confirm_prompt(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.model.read(cx).state().app.prompt.as_ref();
        if prompt.is_some_and(Prompt::is_ready) {
            return self.send(Message::PromptAccepted, window, cx);
        }
        let next = self
            .prompt
            .as_ref()
            .and_then(|(_, fields)| fields.get(at + 1));
        if let Some((next, _)) = next {
            let next = next.focus_handle(cx);
            window.focus(&next, cx);
        }
    }

    /// The field for what Git or `ssh` wants to know. Says whether it is another
    /// question than before.
    fn keep_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let app = &self.model.read(cx).state().app;
        let asking = app.asking.front();
        let id = asking.map(|asking| asking.id);
        if id == self.answer.as_ref().map(|(id, _)| *id) {
            return false;
        }
        let Some(asking) = asking else {
            // What was typed goes with it.
            self.answer = None;
            return false;
        };
        let id = asking.id;
        let wanted = asking.question.wanted.clone();
        let label = asking.label(&app.text).to_owned();
        if matches!(wanted, Wanted::Trust { .. }) {
            self.answer = Some((id, None));
            return true;
        }
        let field = cx.new(|cx| {
            let field = TextField::new(label, window, cx).labelled();
            // Also for what hideGit does not know: better hidden than on show.
            if wanted == Wanted::UserName {
                field
            } else {
                field.secret()
            }
        });
        let listens = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            TextFieldEvent::Edited => cx.notify(),
            TextFieldEvent::Confirmed => this.give_answer(window, cx),
            TextFieldEvent::Cancelled => this.send(Message::AnswerRefused, window, cx),
            TextFieldEvent::Blurred => {}
        });
        self.answer = Some((id, Some((field, listens))));
        true
    }

    /// What was typed, straight from the field: it is in no message before this one.
    fn give_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, Some((field, _)))) = &self.answer else {
            return;
        };
        let typed = field.read(cx).text();
        if !typed.is_empty() {
            let answer = Message::Answered(*id, Secret::new(typed));
            self.send(answer, window, cx);
        }
    }

    /// The box of the search or the palette, made when one opens.
    fn keep_finder(&mut self, top: Option<Layer>, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.top.filter(|layer| is_finder(*layer));
        let is = top.filter(|layer| is_finder(*layer));
        let Some(layer) = is else {
            // Under another layer it keeps what was typed.
            if top.is_none() {
                self.finder = None;
            }
            return;
        };
        if self.finder.is_some() && (was == is || was.is_none()) {
            return;
        }
        let app = &self.model.read(cx).state().app;
        let (placeholder, typed) = match layer {
            Layer::Palette => (
                app.text.get("palette.placeholder"),
                app.palette.as_ref().map(|palette| &palette.query),
            ),
            _ => (
                app.text.get("history.search"),
                app.active_repo()
                    .and_then(|repo| repo.search.as_ref())
                    .map(|search| &search.query),
            ),
        };
        let placeholder = placeholder.to_owned();
        let typed = typed.cloned().unwrap_or_default();
        self.scroll.set_offset(point(px(0.), px(0.)));
        let field = cx.new(|cx| {
            let mut field = TextField::new(placeholder, window, cx);
            field.set_text(&typed, cx);
            field.select_all(cx);
            field
        });
        let listens = cx.subscribe_in(&field, window, move |this, field, event, window, cx| {
            let key = match event {
                TextFieldEvent::Edited => {
                    let typed = field.read(cx).text().to_owned();
                    let message = match layer {
                        Layer::Palette => Message::PaletteQueryChanged(typed),
                        _ => match this.on_repo(RepoMessage::SearchChanged(typed), cx) {
                            Some(message) => message,
                            None => return,
                        },
                    };
                    return this.send(message, window, cx);
                }
                TextFieldEvent::Confirmed => Named::Enter,
                TextFieldEvent::Cancelled => Named::Escape,
                TextFieldEvent::Blurred => return,
            };
            this.press(key, window, cx);
        });
        self.finder = Some((field, listens));
    }

    /// A menu of what can be done, where the pointer asked for it.
    fn keep_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = self.model.read(cx).state().app.sheet.clone();
        let Some(sheet) = sheet else {
            self.sheet = None;
            return;
        };
        if self.sheet.is_some() {
            return;
        }
        // The keyboard has no place of its own, so the middle.
        let at = if window.last_input_was_keyboard() {
            point(window.viewport_size().width / 2. - px(120.), px(120.))
        } else {
            window.mouse_position()
        };
        let menu = cx.new(|cx| self.menu(sheet, cx).at(at));
        let closes = cx.subscribe_in(&menu, window, |this, menu, _: &DismissEvent, window, cx| {
            // What was chosen closes it too, and says what to do instead.
            if !menu.read(cx).was_chosen() {
                this.send(Message::SheetDismissed, window, cx);
            }
        });
        self.sheet = Some((menu, closes));
    }

    fn menu(&self, sheet: ActionSheet, cx: &mut Context<Menu>) -> Menu {
        let menu = Menu::new(cx).heading(sheet.title);
        sheet.items.into_iter().fold(menu, |menu, item| {
            let model = self.model.clone();
            let entry = MenuItem::new(item.label, move |window, cx| {
                let chosen = Message::SheetChosen(Box::new(item.message.clone()));
                model.update(cx, |model, cx| model.send(chosen, window, cx));
            })
            .off(item.off);
            menu.item(if item.destructive {
                // Not by its colour alone.
                entry.icon(Icon::Warning).danger()
            } else {
                entry
            })
        })
    }

    /// Scrolls a panel to the row the keyboard is on.
    fn keep_in_view(&mut self, top: Option<Layer>, cx: &App) {
        let app = &self.model.read(cx).state().app;
        match top {
            Some(Layer::Palette) => {
                if let Some(palette) = &app.palette {
                    let line = finders::line_of(app, palette);
                    self.scroll.scroll_to_item(line);
                }
            }
            Some(Layer::Plan) => {
                if let Some(plan) = app.active_repo().and_then(|repo| repo.plan.as_ref()) {
                    self.show_row(plan);
                }
            }
            Some(Layer::Search) => {
                if let Some(search) = app.active_repo().and_then(|repo| repo.search.as_ref()) {
                    let strategy = gpui::ScrollStrategy::Nearest;
                    self.hits.scroll_to_item(search.selected, strategy);
                }
            }
            _ => {}
        }
    }

    /// Settings are a window of their own. Asking for them opens it, or brings it
    /// to the front, and is over with that: this window goes on working.
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.clone();
        window.defer(cx, move |window, cx| {
            model.update(cx, |model, cx| {
                model.send(Message::SettingsDismissed, window, cx);
            });
        });
        if let Some(open) = &self.settings {
            let front = open.update(cx, |_, window, _| window.activate_window());
            if front.is_ok() {
                return;
            }
        }
        let opening = settings::open(self.model.clone(), cx);
        cx.spawn(async move |this, cx| match opening.await {
            Ok(open) => {
                let _ = this.update(cx, |this, _| this.settings = Some(open));
            }
            Err(error) => tracing::error!(%error, "the settings could not be opened"),
        })
        .detach();
    }

    fn on_repo(&self, message: RepoMessage, cx: &App) -> Option<Message> {
        let index = self.model.read(cx).state().app.active?;
        Some(Message::Repo(index, message))
    }

    /// Does what the key means to the layer that is up.
    fn press(&self, key: Named, window: &mut Window, cx: &mut App) {
        let keys = self.model.read(cx).state().keys();
        let message = keys.press(&Key::Named(key), Modifiers::default());
        if !message.is_nothing() {
            self.send(message, window, cx);
        }
    }

    /// The window's shortcuts, heard here first.
    fn pressed(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) {
        let key = match shortcuts::parse(&press.0) {
            Some((Key::Named(key), modifiers)) if !modifiers.command() => key,
            _ => return cx.propagate(),
        };
        match key {
            // The layer's own when no button of it has the keyboard, which would
            // rather be pressed.
            Named::Enter if self.top == Some(Layer::Plan) && self.focus.is_focused(window) => {
                self.write_message(window, cx);
            }
            Named::Enter if self.focus.is_focused(window) => self.press(key, window, cx),
            Named::ArrowDown | Named::ArrowUp | Named::PageDown | Named::PageUp
                if self.top == Some(Layer::Shortcuts) =>
            {
                scroll::by(&self.scroll, key);
                cx.notify();
            }
            _ => cx.propagate(),
        }
    }

    /// Moves through the controls of the layer, and never to what is behind it.
    fn step(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // As many as could be in the way: the window's own controls.
        for _ in 0..256 {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            let inside = self.focus.contains_focused(window, cx);
            if inside && !self.focus.is_focused(window) {
                return;
            }
        }
    }

    fn card(width: f32, theme: &Theme) -> gpui::Div {
        div()
            .debug_selector(|| "layer-card".into())
            .w(px(width))
            .max_w_full()
            // A small window scrolls the list in it, not the card out of view. This is a
            // part of what the card is in, which has to have a height for it.
            .max_h_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(theme.divider)
            .bg(theme.bar)
            .shadow_lg()
            .text_sm()
            .text_color(theme.text)
            // A press on it is not a press beside it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    /// A title, what it is about, and the buttons that end it.
    fn dialog(
        &self,
        width: f32,
        title: &str,
        body: impl IntoElement,
        buttons: impl IntoElement,
        theme: &Theme,
    ) -> AnyElement {
        Self::card(width, theme)
            .p_4()
            .gap_3()
            .id("dialog")
            .role(Role::Dialog)
            .modal()
            .aria_label(title.to_owned())
            // Until a control in it has the keyboard, it is what the title says.
            .aria_active_descendant()
            .child(div().flex_none().child(heading(title)))
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .gap_2()
                    .child(buttons),
            )
            .into_any_element()
    }

    fn confirmation(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let asked = app.confirming.as_ref()?;
        let body = spoken("dialog-body", asked.body.clone())
            .min_h_0()
            .overflow_y_scroll()
            .text_color(theme.muted);
        let buttons = div()
            .flex()
            .gap_2()
            // First and plain: the safe choice should not be the one that takes
            // aim.
            .child(
                Button::new("layer-cancel", app.text.get("dialog.cancel").to_owned())
                    .on_click(self.sends(Message::ConfirmationDismissed)),
            )
            .child(
                Button::new("layer-confirm", asked.confirm_label.clone())
                    // Red is for what loses something.
                    .map(|button| match asked.loses() {
                        true => button.danger(),
                        false => button.primary(),
                    })
                    .on_click(self.sends(Message::ConfirmationAccepted)),
            );
        Some(self.dialog(DIALOG, &asked.title, body, buttons, &theme))
    }

    /// What Git or `ssh` wants to know. hideGit's words are above, and theirs in a box
    /// of its own, so that no server can speak for hideGit.
    fn question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let asking = app.asking.front()?;
        let question = &asking.question;
        let say = |key: &str| app.text.get(key).to_owned();
        let small = |words: String| div().text_xs().text_color(theme.muted).child(words);
        let boxed = || {
            div()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.window)
                .font_family(MONOSPACE)
        };

        let field = self.answer.as_ref().and_then(|(_, field)| field.as_ref());
        let is_ready = field.is_none_or(|(field, _)| !field.read(cx).text().is_empty());
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .when(question.again, |body| {
                body.child(
                    spoken("question-again", say("ask.again"))
                        .debug_selector(|| "question-again".into())
                        .text_color(theme.danger),
                )
            })
            .child(
                spoken("question-why", asking.explained(&app.text).to_owned())
                    .text_color(theme.muted),
            );
        if let Some((field, _)) = field {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(asking.label(&app.text).to_owned()))
                    .child(field.clone()),
            );
        }
        if let Wanted::Trust { fingerprint } = &question.wanted {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(asking.label(&app.text).to_owned()))
                    .child(
                        // Small enough for all of it on one line, to be compared.
                        boxed()
                            .text_xs()
                            .debug_selector(|| "question-fingerprint".into())
                            .child(spoken("question-fingerprint", fingerprint.clone())),
                    ),
            );
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(small(say("ask.said")))
                .child(
                    boxed()
                        .id("question-said")
                        .text_xs()
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .child(spoken("question-words", question.said.clone())),
                ),
        );

        let trusts = matches!(question.wanted, Wanted::Trust { .. });
        let go = Button::new(
            "layer-confirm",
            say(if trusts {
                "ask.trust-it"
            } else {
                "ask.continue"
            }),
        );
        let go = if trusts {
            // Not the one that stands out, because it is not the one to press first.
            go.on_click(self.sends(Message::Trusted(asking.id)))
        } else {
            let this = cx.weak_entity();
            go.primary()
                .disabled(!is_ready)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.give_answer(window, cx));
                })
        };
        let buttons = div()
            .flex()
            .gap_2()
            .child(
                Button::new("layer-cancel", say("ask.cancel"))
                    .on_click(self.sends(Message::AnswerRefused)),
            )
            .child(go);
        Some(self.dialog(DIALOG, &asking.operation, body, buttons, &theme))
    }

    fn asking(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (kind, fields) = self.prompt.as_ref()?;
        for ((field, _), id) in fields.iter().zip(PROMPT_FIELD_IDS) {
            let focus = field.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(id, &focus, window, cx));
        }
        let app = &self.model.read(cx).state().app;
        let prompt = app.prompt.as_ref()?;
        let body = div().flex().flex_col().gap_3().children(
            prompt
                .fields
                .iter()
                .zip(fields)
                .enumerate()
                .map(|(at, (asked, (field, _)))| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted)
                                .child(asked.label.clone()),
                        )
                        .child(
                            div()
                                .when(takes_several_lines(kind, at), |line| line.h(px(110.)))
                                .child(field.clone()),
                        )
                }),
        );
        let buttons = div()
            .flex()
            .gap_2()
            .child(
                Button::new("layer-cancel", app.text.get("dialog.cancel").to_owned())
                    .on_click(self.sends(Message::PromptDismissed)),
            )
            .child(
                Button::new("layer-confirm", prompt.confirm_label.clone())
                    .primary()
                    .disabled(!prompt.is_ready())
                    .on_click(self.sends(Message::PromptAccepted)),
            );
        Some(self.dialog(DIALOG, &prompt.title, body, buttons, &theme))
    }

    /// The code to type, and the page to type it into. There is nothing to
    /// accept: it closes when GitHub answers. Closing it cancels nothing, so it
    /// does not offer to.
    fn device_code(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let code = app.forge.connecting.as_ref()?;
        let say = |key: &str| app.text.get(key).to_owned();
        let typed = code.user_code.clone();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(spoken("device-body", say("device.body")).text_color(theme.muted))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.window)
                    // Read off the screen and typed somewhere else.
                    .child(
                        spoken("device-code", code.user_code.clone())
                            .debug_selector(|| "device-code".into())
                            .font_family(MONOSPACE)
                            .text_2xl(),
                    )
                    .child(
                        Button::new("device-copy", say("device.copy"))
                            .icon(Icon::Copy)
                            .quiet()
                            .copies(say("button.copied"))
                            .on_click(move |_, _, cx| {
                                let code = gpui::ClipboardItem::new_string(typed.clone());
                                cx.write_to_clipboard(code);
                            }),
                    ),
            )
            .child(
                spoken("device-waiting", say("device.waiting"))
                    .text_xs()
                    .text_color(theme.muted),
            );
        let buttons = div()
            .flex()
            .gap_2()
            .child(
                Button::new("layer-close", say("dialog.close"))
                    .on_click(self.sends(Message::DeviceCodeDismissed)),
            )
            .child(
                Button::new("device-open", say("device.open"))
                    .icon(Icon::External)
                    .primary()
                    .on_click(self.sends(Message::OpenUrl(code.verification_uri.clone()))),
            );
        Some(self.dialog(DIALOG, &say("device.title"), body, buttons, &theme))
    }

    /// Registers the finder's box under the name `update` focuses it by.
    fn name_finder(&self, layer: Layer, window: &mut Window, cx: &mut Context<Self>) {
        let id = match layer {
            Layer::Palette => COMMAND_FIELD_ID,
            Layer::Search => SEARCH_FIELD_ID,
            _ => return,
        };
        if let Some((field, _)) = &self.finder {
            let focus = field.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(id, &focus, window, cx));
        }
    }
}

/// How high the list of a panel may be: `most`, or what a small window leaves for it
/// below `above`.
fn room(most: f32, above: f32, window: &Window) -> f32 {
    let height = f32::from(window.viewport_size().height);
    // The last is the space below the panel.
    (height - ABOVE - above - 16.).min(most)
}

/// The height at which a list goes through the middle of a row, so that it can be seen
/// to go on. None if all of it fits in `most`. Each row says whether it is below a
/// heading, and the sizes are those of a row and of a heading.
fn ending_in_half(
    rows: impl Iterator<Item = bool>,
    (row, heading): (f32, f32),
    most: f32,
) -> Option<f32> {
    let (mut height, mut half) = (0., None);
    for is_first in rows {
        height += if is_first { heading } else { 0. };
        if height + row / 2. <= most {
            half = Some(height + row / 2.);
        }
        height += row;
    }
    half.filter(|_| height > most)
}

/// Ends the bar of a list above the round corner of the panel it goes down to.
fn off_the_corner(bar: impl IntoElement) -> gpui::Div {
    let place = div().absolute().top_0().left_0().w_full().bottom(px(8.));
    place.child(bar)
}

fn is_finder(layer: Layer) -> bool {
    matches!(layer, Layer::Search | Layer::Palette)
}

/// A pull request's description is prose. Everything else is a name or a URL.
fn takes_several_lines(kind: &PromptKind, field: usize) -> bool {
    matches!(kind, PromptKind::NewPullRequest { .. }) && field == 1
}

fn heading(title: &str) -> impl IntoElement + use<> {
    spoken("heading", title.to_owned())
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
}

impl Render for Layers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(layer) = self.top else {
            return div().into_any_element();
        };
        self.name_finder(layer, window, cx);
        // A panel loses nothing by closing. A question does, and so does what was
        // typed into one, so beside those a press does nothing.
        let (card, beside) = match layer {
            Layer::Sheet => {
                let menu = self.sheet.as_ref().map(|(menu, _)| menu.clone());
                return div().children(menu).into_any_element();
            }
            Layer::Question => (self.question(cx), None),
            Layer::Confirmation => (self.confirmation(cx), None),
            Layer::Prompt => (self.asking(window, cx), None),
            Layer::Gather => (self.gather(window, cx), None),
            Layer::CloneAll => (self.clone_all(cx), None),
            Layer::BeginTask => (self.begin_task(window, cx), None),
            Layer::CommitAll => (self.commit_all(cx), None),
            Layer::Propose => (self.propose(window, cx), None),
            Layer::DeviceCode => (self.device_code(cx), None),
            Layer::Plan => (self.plan(window, cx), None),
            Layer::Palette => (self.palette(window, cx), Some(Message::PaletteDismissed)),
            Layer::Search => (
                self.search(window, cx),
                self.on_repo(RepoMessage::SearchDismissed, cx),
            ),
            Layer::Shortcuts => (
                self.shortcuts(window, cx),
                Some(Message::ShortcutsDismissed),
            ),
        };
        let panel = beside.is_some();
        let steps = |up: bool| if up { Named::ArrowUp } else { Named::ArrowDown };

        deferred(
            div()
                .id("layer")
                .debug_selector(|| "layer".into())
                .role(Role::Pane)
                .modal()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .key_context(KEY_CONTEXT)
                .track_focus(&self.focus)
                .on_action(cx.listener(Self::pressed))
                .on_action(cx.listener(|this, _: &Next, window, cx| this.step(true, window, cx)))
                .on_action(
                    cx.listener(|this, _: &Previous, window, cx| this.step(false, window, cx)),
                )
                // The arrows are the list's, though the box above it has the
                // keyboard.
                .when(is_finder(layer), |element| {
                    element
                        .capture_action(cx.listener(move |this, _: &text_field::Up, window, cx| {
                            cx.stop_propagation();
                            this.press(steps(true), window, cx);
                        }))
                        .capture_action(cx.listener(
                            move |this, _: &text_field::Down, window, cx| {
                                cx.stop_propagation();
                                this.press(steps(false), window, cx);
                            },
                        ))
                })
                .when_some(beside, |element, close| {
                    element.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.send(close.clone(), window, cx);
                        }),
                    )
                })
                .bg(gpui::black().opacity(if panel { 0.25 } else { 0.4 }))
                .p_4()
                .when(panel, |element| element.pt(px(ABOVE)))
                .children(card.map(|card| {
                    let whole = div().size_full().flex().justify_center();
                    let whole = match panel {
                        true => whole.items_start(),
                        false => whole.items_center(),
                    };
                    motion::arrives(("layer-card", layer as usize), 8., whole.child(card))
                })),
        )
        .priority(PRIORITY)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests;
