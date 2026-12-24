//! The About window: the version, who makes hideGit, and where to find and support
//! it. After hideTerm's.

use std::sync::Arc;

use gpui::{
    App, Bounds, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, FontWeight, Image,
    ImageFormat, IntoElement, KeyBinding, Render, Role, SharedString, Stateful, Subscription, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, img, point, prelude::*, px,
    size,
};
use hidegit_app::message::Message;
use hidegit_app::updates::CURRENT;

use crate::chrome;
use crate::components::{Accessible as _, Button, COPIED, Reads as _, Tooltip};
use crate::icons::Icon;
use crate::keys::step_with_tab;
use crate::model::Model;
use crate::theme::{ActiveTheme, Theme};

pub const AUTHOR: &str = "Youri Theodora Kopoulos Kirchner Mattar";
const AUTHOR_PAGE: &str = "https://github.com/youhide";
const REPOSITORY: &str = "https://github.com/youhide/hideGit";
const SPONSOR: &str = "https://github.com/sponsors/youhide";
/// The documentation, on the website.
const DOCS: &str = "https://youhide.github.io/hideGit/docs/";

/// How large the window is. GPUI keeps it so on macOS and Windows, and on Linux it can be
/// made larger.
pub const SIZE: (f32, f32) = (380., 480.);

const KEY_CONTEXT: &str = "About";

actions!(
    about,
    [
        /// Closes the window.
        Close
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some(KEY_CONTEXT)),
        KeyBinding::new(crate::secondary!("w"), Close, Some(KEY_CONTEXT)),
    ]);
}

/// Opens the window, or brings it to the front if it is open. Not from within a
/// window's own event: this may be that window.
pub(crate) fn open(model: Entity<Model>, cx: &mut App) {
    let mut windows = cx.windows().into_iter();
    if let Some(open) = windows.find_map(|window| window.downcast::<About>()) {
        let _ = open.update(cx, |_, window, _| window.activate_window());
        return;
    }
    let title = model.read(cx).state().app.text.get("menu.about").to_owned();
    let size = size(px(SIZE.0 + chrome::OUTSIDE), px(SIZE.1 + chrome::OUTSIDE));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.), px(12.))),
        }),
        window_min_size: Some(size),
        is_resizable: false,
        is_minimizable: false,
        app_id: Some(crate::window::APPLICATION_ID.into()),
        icon: crate::window::icon(),
        window_background: chrome::background(),
        ..WindowOptions::default()
    };
    let licences = hidegit_app::tools::licences();
    let opening = cx.open_window(options, |window, cx| {
        cx.new(|cx| About::new(model, licences, window, cx))
    });
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            tracing::error!(%error, "the About window could not be opened");
        }
    })
    .detach();
}

pub struct About {
    model: Entity<Model>,
    focus: FocusHandle,
    icon: Arc<Image>,
    /// The file with the licences of what hideGit is built with, if it came with one.
    licences: Option<String>,
    /// The version was copied a moment ago.
    copied: Option<Task<()>>,
    _model: Subscription,
}

impl std::fmt::Debug for About {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("About").finish_non_exhaustive()
    }
}

impl About {
    pub fn new(
        model: Entity<Model>,
        licences: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The keys go to the window from the start, so that Escape closes it.
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let icon = Image::from_bytes(ImageFormat::Png, crate::window::ICON.to_vec());
        Self {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            focus,
            icon: Arc::new(icon),
            licences,
            copied: None,
        }
    }

    fn copy_version(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(CURRENT.to_owned()));
        self.copied = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Opens an address, or a file, with what the system has for it. When it cannot,
    /// the main window says so.
    fn opens(&self, what: &str) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let (model, what) = (self.model.clone(), what.to_owned());
        move |_, window, cx| {
            let open = Message::OpenUrl(what.clone());
            model.update(cx, |model, cx| model.send(open, window, cx));
        }
    }
}

/// Text that does something, and looks like text until the pointer is on it.
fn words(id: &'static str, label: SharedString, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .aria_label(label.clone())
        .tab_index(0)
        .px_1()
        .rounded_sm()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .hover(move |style| style.text_color(theme.accent))
        .child(label)
}

impl Render for About {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let text = self.model.read(cx).state().app.text.clone();
        let say = |key: &str| SharedString::from(text.get(key).to_owned());

        let version = match &self.copied {
            Some(_) => say("button.copied"),
            None => text.fill("about.version", &[("version", &CURRENT)]).into(),
        };
        let button = |id: &'static str, label: SharedString, address: &'static str| {
            let button = Button::new(id, label).full_width();
            button.on_click(self.opens(address))
        };
        let buttons = [
            button("about-docs", say("about.docs"), DOCS),
            button("about-repository", "GitHub".into(), REPOSITORY),
            button("about-sponsor", say("about.sponsor"), SPONSOR)
                .icon(Icon::Heart)
                .primary(),
        ];
        let small = || div().text_xs().text_color(theme.muted);

        let about = chrome::rounded(div(), window)
            .id("about")
            .debug_selector(|| "about".into())
            .role(Role::Pane)
            .aria_label(say("menu.about"))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &Close, window, _| window.remove_window())
            .on_key_down(step_with_tab)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(44.))
            .px(px(20.))
            .bg(theme.window)
            .text_sm()
            .text_color(theme.text)
            .children(chrome::closing_bar(window, theme, &text))
            .child(img(self.icon.clone()).size(px(112.)))
            .child(
                div()
                    .mt(px(12.))
                    .text_size(px(28.))
                    .font_weight(FontWeight::BOLD)
                    .reads("about-name", "hideGit"),
            )
            .child(
                words("about-version", version, theme)
                    .role(Role::Button)
                    .aria_description(say("about.copies"))
                    .tooltip({
                        let copies = say("about.copies");
                        move |_, cx| cx.new(|_| Tooltip::new(copies.clone())).into()
                    })
                    .text_color(theme.muted)
                    .announced()
                    .on_click(cx.listener(|this, _, _, cx| this.copy_version(cx))),
            )
            .child(
                div()
                    .mt(px(12.))
                    .text_center()
                    .text_color(theme.muted)
                    .reads("about-what", say("about.what")),
            )
            .child(small().mt(px(20.)).reads("about-by", say("about.made-by")))
            .child(
                words("about-author", AUTHOR.into(), theme)
                    .role(Role::Link)
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(self.opens(AUTHOR_PAGE)),
            )
            .child(
                div()
                    .mt(px(22.))
                    .w_full()
                    .px_3()
                    .flex()
                    .gap_2()
                    .children(buttons.map(|button| div().flex_1().child(button))),
            )
            .child(
                div()
                    .mt_auto()
                    .mb(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_0p5()
                    .child(small().reads("about-licence", say("about.licence")))
                    .children(self.licences.as_ref().map(|file| {
                        words("about-licences", say("about.licences"), theme)
                            .role(Role::Link)
                            .text_xs()
                            .text_color(theme.muted)
                            .on_click(self.opens(file))
                    })),
            );
        chrome::framed(about, window, theme)
    }
}

#[cfg(test)]
mod tests;
