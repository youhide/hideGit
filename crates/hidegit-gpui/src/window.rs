//! The window, and starting the application in it.

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, IntoElement, Render,
    TitlebarOptions, Window, WindowBounds, WindowOptions, px, size,
};
use hidegit_app::{Hidegit, Message, Task};

use crate::{Assets, Model, Theme, keys};

/// Runs hideGit until its window is closed.
///
/// `app` and `task` are what `Hidegit::new` returned; `width` and `height` are in
/// logical pixels.
pub fn run(app: Hidegit, task: Task<Message>, (width, height): (f32, f32)) {
    let application = gpui_platform::application().with_assets(Assets);
    application.run(move |cx: &mut App| {
        crate::init(cx);
        cx.set_global(Theme::for_appearance(cx.window_appearance()));
        keys::bind(&app.app.keymap, cx);

        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900.0), px(560.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(app.title().into()),
                ..TitlebarOptions::default()
            }),
            ..WindowOptions::default()
        };

        let opening = cx.open_window(options, |window, cx| {
            let model = cx.new(|cx| {
                // Without its threads hideGit cannot open a repository, fetch or
                // answer a click, so there is nothing to carry on with.
                Model::new(app, task, window, cx).expect("the system can start a few threads")
            });
            cx.new(|cx| Shell::new(model, window, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(error) = opening.await {
                tracing::error!(%error, "the window could not be opened");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();

        // There is one window, so closing it is leaving.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// What fills the window. Empty until there are views to put in it.
#[derive(Debug)]
pub struct Shell {
    model: Entity<Model>,
    focus: FocusHandle,
}

impl Shell {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut title = model.read(cx).state().title();
        cx.observe_in(&model, window, move |_, model, window, cx| {
            let now = model.read(cx).state().title();
            if now != title {
                window.set_window_title(&now);
                title = now;
            }
            cx.notify();
        })
        .detach();

        // Something has to have the keyboard, or no shortcut is heard until the
        // first click.
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { model, focus }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        keys::shell(&self.model, &self.focus, cx)
    }
}
