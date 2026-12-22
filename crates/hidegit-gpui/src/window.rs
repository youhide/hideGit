//! The window, and starting the application in it.

use gpui::{
    App, AppContext as _, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowDecorations, WindowOptions, actions, point, px, size,
};
use hidegit_app::{Hidegit, Message, Task};

use crate::model::Keeper;
use crate::shell::Shell;
use crate::{Assets, Model, Theme, keys};

actions!(
    hidegit,
    [
        /// Leaves hideGit.
        Quit
    ]
);

/// Where macOS puts the close button, so that it sits in the middle of the bar.
pub const TRAFFIC_LIGHT: (f32, f32) = (18., 19.);

/// Runs hideGit until its window is closed.
///
/// `app` and `task` are what `Hidegit::new` returned; `width` and `height` are in
/// logical pixels. `keeper` writes down what should be there next time.
pub fn run(
    app: Hidegit,
    task: Task<Message>,
    (width, height): (f32, f32),
    keeper: Box<dyn Keeper>,
) {
    let application = gpui_platform::application().with_assets(Assets);
    application.run(move |cx: &mut App| {
        crate::init(cx);
        cx.set_global(Theme::chosen(&app.app, cx.window_appearance()));
        keys::bind(&app.app.keymap, cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([KeyBinding::new(crate::secondary!("q"), Quit, None)]);
        cx.set_menus([Menu::new("hideGit").items([MenuItem::action(
            app.app.text.get("window.quit").to_owned(),
            Quit,
        )])]);

        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900.0), px(560.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(app.title().into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(TRAFFIC_LIGHT.0), px(TRAFFIC_LIGHT.1))),
            }),
            // The bar is the title bar and moves the window itself.
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some("hidegit".into()),
            ..WindowOptions::default()
        };

        let opening = cx.open_window(options, |window, cx| {
            let model = cx.new(|cx| {
                // Without its threads hideGit cannot open a repository, fetch or
                // answer a click, so there is nothing to carry on with.
                let model = Model::new(app, task, window, cx);
                model
                    .expect("the system can start a few threads")
                    .kept_by(keeper)
            });
            cx.new(|cx| Shell::new(model, window, cx))
        });
        cx.spawn(async move |cx| {
            match opening.await {
                // Closing it is leaving, whatever else is open beside it.
                Ok(main) => cx.update(|cx| {
                    let main = main.window_id();
                    cx.on_window_closed(move |cx, closed| {
                        if closed == main {
                            cx.quit();
                        }
                    })
                    .detach();
                }),
                Err(error) => {
                    tracing::error!(%error, "the window could not be opened");
                    cx.update(|cx| cx.quit());
                }
            }
        })
        .detach();
        cx.activate(true);
    });
}
