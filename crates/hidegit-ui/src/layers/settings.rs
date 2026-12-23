//! Settings, in a window of their own: the sections on the left, the one that is
//! open beside them. Everything applies as it is changed.

use gpui::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding, KeyDownEvent,
    Render, Role, ScrollHandle, SharedString, Subscription, Task, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, actions, div, point, prelude::*, px, size,
};
use hidegit_app::message::{AlertToggle, Message, QuietBound};
use hidegit_app::state::App as State;
use hidegit_app::theme::Theme as Named;
use hidegit_app::tools::Kind;
use hidegit_core::program::{Origin, Preference};

use crate::chrome;
use crate::components::{Accessible as _, Reads as _, Stepper, Toggle, caption, prose};
use crate::icons::{Icon, icon};
use crate::keys::step_with_tab;
use crate::model::Model;
use crate::scroll;
use crate::theme::{ActiveTheme, Theme};

const KEY_CONTEXT: &str = "Settings";

/// What is kept in view above and below the setting that has the keyboard: the heading of
/// its group, and a little air.
const ABOVE: f32 = 48.;
const BELOW: f32 = 16.;

actions!(
    settings,
    [
        /// Closes the window.
        Close
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(KEY_CONTEXT)),
        KeyBinding::new(crate::secondary!("w"), Close, Some(KEY_CONTEXT)),
    ]);
}

/// Opens the window.
pub(super) fn open(
    model: Entity<Model>,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Settings>>> {
    let title = model.read(cx).state().app.text.get("settings.title");
    let title = title.to_owned();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(760.), px(640.)),
            cx,
        ))),
        window_min_size: Some(size(px(620.), px(400.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..TitlebarOptions::default()
        }),
        app_id: Some(crate::window::APPLICATION_ID.into()),
        icon: crate::window::icon(),
        ..WindowOptions::default()
    };
    cx.open_window(options, |window, cx| {
        cx.new(|cx| Settings::new(model, window, cx))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Appearance,
    Tools,
    Window,
    Alerts,
    Diagnostics,
}

impl Section {
    const ALL: [Self; 5] = [
        Self::Appearance,
        Self::Tools,
        Self::Window,
        Self::Alerts,
        Self::Diagnostics,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Appearance => "settings.section.appearance",
            Self::Tools => "settings.section.tools",
            Self::Window => "settings.section.window",
            Self::Alerts => "settings.section.alerts",
            Self::Diagnostics => "settings.section.diagnostics",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Appearance => Icon::Appearance,
            Self::Tools => Icon::External,
            Self::Window => Icon::Window,
            Self::Alerts => Icon::Bell,
            Self::Diagnostics => Icon::Warning,
        }
    }
}

pub struct Settings {
    model: Entity<Model>,
    section: Section,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// One for each line of the section, to know which of them has the keyboard.
    lines: Vec<FocusHandle>,
    _model: Subscription,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("section", &self.section)
            .finish_non_exhaustive()
    }
}

impl Settings {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            section: Section::Appearance,
            focus,
            scroll: ScrollHandle::new(),
            lines: Vec::new(),
        }
    }

    /// Shows the section at `at`, in the order they are listed.
    pub fn show(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(section) = Section::ALL.get(at) {
            self.section = *section;
            self.scroll.set_offset(point(px(0.), px(0.)));
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        step_with_tab(event, window, cx);
        if event.keystroke.key == "tab" {
            self.keep_in_view(window, cx);
        }
    }

    /// Scrolls to the setting that has the keyboard, if it is out of view.
    fn keep_in_view(&self, window: &Window, cx: &mut Context<Self>) {
        let mut lines = self.lines.iter();
        let at = lines.position(|line| line.contains_focused(window, cx));
        // The heading is before them.
        let Some(line) = at.and_then(|at| self.scroll.bounds_for_item(at + 1)) else {
            return;
        };
        let (view, at) = (self.scroll.bounds(), self.scroll.offset());
        // Where it is scrolled to when the line is as high, and as low, as it may be.
        let highest = view.top() + px(ABOVE) - line.top();
        let lowest = view.bottom() - px(BELOW) - line.bottom();
        let to = at.y.min(lowest).max(highest);
        let to = to.clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(point(at.x, to));
        cx.notify();
    }

    fn sends(&self, message: Message) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        let model = self.model.clone();
        move |window, cx| {
            let message = message.clone();
            model.update(cx, |model, cx| model.send(message, window, cx));
        }
    }

    /// One setting: what it is, what that means, and what changes it.
    fn setting(
        &self,
        title: &str,
        note: Option<&str>,
        control: impl IntoElement,
        theme: &Theme,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_4()
            .py_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(title.to_owned())
                    .children(note.map(|note| {
                        div()
                            .text_xs()
                            .text_color(theme.muted)
                            .reads(SharedString::from(note.to_owned()), note.to_owned())
                    })),
            )
            .child(control)
    }

    fn switch(
        &self,
        id: &'static str,
        title: &str,
        note: Option<&str>,
        on: bool,
        message: Message,
        theme: &Theme,
    ) -> gpui::Div {
        let toggle = self.sends(message);
        let control = Toggle::new(id, title.to_owned(), on, move |_, window, cx| {
            toggle(window, cx);
        });
        self.setting(title, note, control, theme)
    }

    /// The system's choice, the two that ship, then whatever is in the themes
    /// directory: one that could be chosen only by writing its name into a file
    /// would be one most people never reach.
    fn appearance(&self, app: &State, theme: &Theme) -> Vec<AnyElement> {
        let chosen = app.theme_name();
        let system = (Named::SYSTEM_NAME, app.text.get("theme.system"));
        let themes = app
            .themes
            .iter()
            .map(|theme| (theme.name.as_str(), theme.label(&app.text)));
        let themes = std::iter::once(system).chain(themes).enumerate();
        let themes = themes.map(|(at, (name, label))| {
            let choose = Message::ThemeChosen(name.to_owned());
            self.choice(("theme", at), name, label, name == chosen, choose, theme)
        });
        let motion = self.switch(
            "motion",
            app.text.get("settings.appearance.motion"),
            Some(app.text.get("settings.appearance.motion.note")),
            app.reduce_motion,
            Message::ReduceMotionToggled,
            theme,
        );
        let motion = div().pt_2().child(motion).into_any_element();
        themes.chain(std::iter::once(motion)).collect()
    }

    /// One of several, of which one is chosen.
    fn choice(
        &self,
        id: (&'static str, usize),
        name: &str,
        label: &str,
        on: bool,
        message: Message,
        theme: &Theme,
    ) -> AnyElement {
        let choose = self.sends(message);
        let (hover, accent) = (theme.hover, theme.accent);
        div()
            .id(id)
            .debug_selector(|| format!("{}-{name}", id.0))
            .role(Role::RadioButton)
            .aria_label(label.to_owned())
            .aria_selected(on)
            .tab_index(0)
            .h(px(34.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .focus_visible(move |style| style.border_color(accent))
            .on_click(move |_, window, cx| choose(window, cx))
            .child(
                div()
                    .w(px(16.))
                    .children(on.then(|| icon(Icon::Check, px(14.), accent))),
            )
            .child(label.to_owned())
            .into_any_element()
    }

    /// The editors and terminals that are installed, and which one is used. A
    /// program named in the file is listed too, though hideGit does not know it.
    fn tools(&self, app: &State, theme: &Theme, cx: &App) -> Vec<AnyElement> {
        let mut all = Vec::new();
        for (kind, id, title, none) in [
            (
                Kind::Editor,
                "editor",
                "settings.tools.editor",
                "settings.tools.editor.none",
            ),
            (
                Kind::Terminal,
                "terminal",
                "settings.tools.terminal",
                "settings.tools.terminal.none",
            ),
        ] {
            let title = caption(app.text.get(title).to_owned(), cx);
            let title = title.when(!all.is_empty(), |title| title.pt_4());
            all.push(title.into_any_element());

            let used = app.tool(kind);
            let mut tools = app.installed.of(kind).to_vec();
            if let Some(used) = &used
                && !tools.contains(used)
            {
                tools.push(used.clone());
            }
            if tools.is_empty() {
                let none = div()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted)
                    .child(prose(app.text.get(none), cx));
                all.push(none.into_any_element());
            }
            all.extend(tools.into_iter().enumerate().map(|(at, tool)| {
                let on = used.as_ref() == Some(&tool);
                let choose = Message::ToolChosen(kind, tool.id.clone());
                self.choice((id, at), &tool.id, &tool.name, on, choose, theme)
            }));
        }
        all.extend(self.git(app, theme, cx));
        all
    }

    /// Which `git` runs. There is a choice only where hideGit came with one.
    fn git(&self, app: &State, theme: &Theme, cx: &App) -> Vec<AnyElement> {
        let text = &app.text;
        let muted = |line: String| {
            div()
                .pt_2()
                .text_xs()
                .text_color(theme.muted)
                .reads(SharedString::from(line.clone()), line)
                .into_any_element()
        };
        let title = caption(text.get("settings.tools.git").to_owned(), cx);
        let mut all = vec![title.pt_4().into_any_element()];

        if app.git.reserve.is_some() {
            let choices = [
                Preference::Automatic,
                Preference::Installed,
                Preference::Reserve,
            ];
            all.extend(choices.into_iter().enumerate().map(|(at, preference)| {
                let (name, label) = match preference {
                    Preference::Automatic => ("automatic", "settings.tools.git.automatic"),
                    Preference::Installed => ("installed", "settings.tools.git.installed"),
                    Preference::Reserve => ("bundled", "settings.tools.git.bundled"),
                };
                let on = app.git.preference == preference;
                let choose = Message::GitChosen(preference);
                self.choice(("git", at), name, text.get(label), on, choose, theme)
            }));
            all.push(muted(text.get("settings.tools.git.note").to_owned()));
        }
        if let Some(git) = &app.git.used {
            let line = match git.origin {
                Origin::Installed => "settings.tools.git.using.installed",
                Origin::Reserve => "settings.tools.git.using.bundled",
            };
            let version = git.version.to_string();
            all.push(muted(text.fill(line, &[("version", &version)])));
        }
        all
    }

    fn alerts(&self, app: &State, theme: &Theme, cx: &App) -> Vec<AnyElement> {
        let text = &app.text;
        let live = app.alerts.enabled;
        let mut all: Vec<AnyElement> = Vec::new();

        // The switches keep their own value while the first one is off, so that
        // turning it on again brings back what was chosen.
        for (at, which) in AlertToggle::ALL.into_iter().enumerate() {
            let on = which.get(&app.alerts);
            let label = text.get(which.key());
            let row = if live || which == AlertToggle::Enabled {
                let toggle = self.sends(Message::AlertToggled(which));
                let control =
                    Toggle::new(("alert", at), label.to_owned(), on, move |_, window, cx| {
                        toggle(window, cx);
                    });
                self.setting(label, None, control, theme)
            } else {
                self.setting(label, None, still(on, theme), theme)
                    .opacity(0.45)
            };
            all.push(row.into_any_element());
        }

        let quiet = &app.alerts.quiet_hours;
        let title = text.get("settings.quiet.title");
        let quiet_on = live && quiet.enabled;
        let row = if live {
            self.switch(
                "quiet",
                title,
                None,
                quiet.enabled,
                Message::QuietHoursToggled,
                theme,
            )
        } else {
            self.setting(title, None, still(quiet.enabled, theme), theme)
                .opacity(0.45)
        };
        all.push(
            row.mt_2()
                .border_t_1()
                .border_color(theme.border)
                .into_any_element(),
        );
        if quiet_on {
            let hours = div()
                .flex()
                .items_center()
                .gap_2()
                .pb_2()
                .text_color(theme.muted)
                .child(text.get("settings.quiet.from").to_owned())
                .child(self.hour("quiet-from", QuietBound::From, quiet.from, app))
                .child(text.get("settings.quiet.to").to_owned())
                .child(self.hour("quiet-to", QuietBound::To, quiet.to, app));
            all.push(hours.into_any_element());
            // The one window that covers nothing, said where it is made.
            if quiet.from == quiet.to {
                let empty = div()
                    .text_xs()
                    .text_color(theme.warning)
                    .reads("quiet-empty", text.get("settings.quiet.empty").to_owned());
                all.push(empty.into_any_element());
            }
        }

        all.push(
            caption(text.get("settings.section.muted").to_owned(), cx)
                .pt_4()
                .into_any_element(),
        );
        all.extend(self.muted(app, theme));
        all
    }

    fn hour(&self, id: &'static str, bound: QuietBound, hour: u8, app: &State) -> Stepper {
        let model = self.model.clone();
        Stepper::new(
            id,
            format!("{hour:02}:00"),
            app.text.get("settings.quiet.earlier").to_owned(),
            app.text.get("settings.quiet.later").to_owned(),
            move |by, window, cx| {
                // A clock has no last hour to stop at.
                let to = (i32::from(hour) + by).rem_euclid(24) as u8;
                let message = Message::QuietHourChosen(bound, to);
                model.update(cx, |model, cx| model.send(message, window, cx));
            },
        )
    }

    /// Every repository that can be named: the open ones on GitHub, and what is
    /// muted already, which may not be open. One that vanished when its
    /// repository was closed could be undone only in the file.
    fn muted(&self, app: &State, theme: &Theme) -> Vec<AnyElement> {
        let open = app.repos.iter().filter_map(|repo| repo.prs.repo.as_ref());
        let mut names: Vec<String> = open
            .map(ToString::to_string)
            .chain(app.alerts.muted.iter().cloned())
            .collect();
        names.sort();
        names.dedup();
        let note = |id: &'static str, key: &str| {
            let note = div().text_xs().text_color(theme.muted);
            note.reads(id, app.text.get(key).to_owned())
        };
        if names.is_empty() {
            let none = note("muted-none", "settings.muted.none").py_2();
            return vec![none.into_any_element()];
        }
        // On is silence here, and a notification everywhere above.
        let note = note("muted-note", "settings.muted.note").pt_1();
        let row = |(at, name): (usize, String)| {
            let on = app.alerts.muted.contains(&name);
            if !app.alerts.enabled {
                let row = self.setting(&name, None, still(on, theme), theme);
                return row.opacity(0.45).into_any_element();
            }
            let toggle = self.sends(Message::RepositoryMuteToggled(name.clone()));
            let control = Toggle::new(("muted", at), name.clone(), on, move |_, window, cx| {
                toggle(window, cx);
            });
            self.setting(&name, None, control, theme).into_any_element()
        };
        let rows = names.into_iter().enumerate().map(row);
        std::iter::once(note.into_any_element())
            .chain(rows)
            .collect()
    }

    fn body(&self, app: &State, theme: &Theme, cx: &App) -> Vec<AnyElement> {
        let text = &app.text;
        match self.section {
            Section::Appearance => self.appearance(app, theme),
            Section::Tools => self.tools(app, theme, cx),
            Section::Window => vec![
                self.switch(
                    "remember",
                    text.get("settings.window.remember"),
                    Some(text.get("settings.window.remember.off")),
                    app.remember_geometry,
                    Message::RememberGeometryToggled,
                    theme,
                )
                .into_any_element(),
            ],
            Section::Alerts => self.alerts(app, theme, cx),
            Section::Diagnostics => vec![
                self.switch(
                    "reports",
                    text.get("settings.diagnostics.reports"),
                    Some(text.get("settings.diagnostics.reports.note")),
                    app.panic_reports,
                    Message::PanicReportsToggled,
                    theme,
                )
                .into_any_element(),
                self.switch(
                    "updates",
                    text.get("settings.diagnostics.updates"),
                    Some(text.get("settings.diagnostics.updates.note")),
                    app.check_for_updates,
                    Message::UpdateCheckToggled,
                    theme,
                )
                .into_any_element(),
            ],
        }
    }

    fn sections(&self, app: &State, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let (hover, accent) = (theme.hover, theme.accent);
        div()
            .id("sections")
            .role(Role::TabList)
            .w(px(210.))
            .flex_none()
            .h_full()
            .p_2()
            .flex()
            .flex_col()
            .gap_0p5()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .children(Section::ALL.into_iter().enumerate().map(|(at, section)| {
                let open = section == self.section;
                let label = app.text.get(section.key()).to_owned();
                div()
                    .id(("section", at))
                    .debug_selector(|| format!("section-{at}"))
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(open)
                    .tab_index(0)
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .when(open, |row| row.bg(theme.selection))
                    .when(!open, |row| row.hover(move |style| style.bg(hover)))
                    .focus_visible(move |style| style.border_color(accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.show(at, cx)))
                    .child(icon(section.icon(), px(14.), theme.muted))
                    .child(div().truncate().child(label))
            }))
    }
}

/// Where a switch would be, while there is nothing for it to switch.
fn still(on: bool, theme: &Theme) -> impl IntoElement + use<> {
    let (track, knob) = match on {
        true => (theme.accent, theme.on_accent),
        false => (theme.control, theme.window),
    };
    div()
        .w(px(40.))
        .h(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .p(px(2.))
        .rounded_full()
        .bg(track)
        .when(on, |track| track.justify_end())
        .child(div().size(px(18.)).rounded_full().bg(knob))
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let bar = scroll::bar("settings-bar", self.scroll.clone(), theme, window, cx);
        let body = self.body(&self.model.read(cx).state().app, &theme, cx);
        while self.lines.len() < body.len() {
            self.lines.push(cx.focus_handle());
        }
        let lines = body.into_iter().zip(&self.lines);
        let lines = lines.map(|(line, focus)| div().flex_none().track_focus(focus).child(line));
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let own_frame = chrome::draws_frame(window);
        // Whether what was just changed will still be so next time.
        let (note, color) = match &app.settings_error {
            None => (text.get("settings.saved").to_owned(), theme.muted),
            Some(why) => (
                format!("{}{why}", text.get("settings.not-saved")),
                theme.warning,
            ),
        };
        div()
            .id("settings")
            .debug_selector(|| "settings".into())
            .role(Role::Pane)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &Close, window, _| window.remove_window())
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_sm()
            .text_color(theme.text)
            .when(own_frame, |frame| {
                let title = text.get("settings.title").to_owned();
                frame.child(chrome::title_bar(title, window, theme, text))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.sections(app, &theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        div()
                                            .id("settings-body")
                                            .debug_selector(|| "settings-body".into())
                                            .size_full()
                                            .overflow_y_scroll()
                                            .track_scroll(&self.scroll)
                                            .p_4()
                                            .flex()
                                            .flex_col()
                                            .child(div().flex_none().pb_3().child(super::heading(
                                                text.get(self.section.key()),
                                            )))
                                            .children(lines),
                                    )
                                    .child(bar),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "settings-note".into())
                                    .flex_none()
                                    .px_4()
                                    .py_2()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .text_xs()
                                    .text_color(color)
                                    .reads("settings-saved", note)
                                    .announced(),
                            ),
                    ),
            )
            .children(chrome::frame(window, theme))
    }
}
