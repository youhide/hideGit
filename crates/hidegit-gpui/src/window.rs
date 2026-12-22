//! The window, and starting the application in it.

use gpui::{
    App, AppContext as _, Bounds, DisplayId, KeyBinding, Menu, MenuItem, Pixels, TitlebarOptions,
    WindowBounds, WindowDecorations, WindowOptions, actions, point, px, size,
};
use hidegit_app::{Hidegit, Message, Task};

use crate::model::{Keeper, Placement};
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

/// Where to open the window: where it was, if that display is still there and
/// the window would be reachable on it, and otherwise in the middle.
fn opening_bounds(place: &Placement, cx: &App) -> (Bounds<Pixels>, Option<DisplayId>) {
    let size = size(px(place.width), px(place.height));
    let centred = (Bounds::centered(None, size, cx), None);
    let (Some((x, y)), Some(name)) = (place.origin, &place.display) else {
        return centred;
    };
    let display = cx
        .displays()
        .into_iter()
        .find(|display| display.uuid().is_ok_and(|uuid| uuid.to_string() == *name));
    let bounds = Bounds::new(point(px(x), px(y)), size);
    match display {
        Some(display) if reachable(bounds, display.bounds()) => (bounds, Some(display.id())),
        _ => centred,
    }
}

/// Whether enough of the bar is on the display to take hold of the window by.
fn reachable(window: Bounds<Pixels>, display: Bounds<Pixels>) -> bool {
    const HOLD: Pixels = px(100.);
    window.left() + HOLD <= display.right()
        && window.right() - HOLD >= display.left()
        && window.top() >= display.top()
        && window.top() + HOLD <= display.bottom()
}

/// Runs hideGit until its window is closed.
///
/// `app` and `task` are what `Hidegit::new` returned; `place` is where the window
/// was last time. `keeper` writes down what should be there next time.
pub fn run(app: Hidegit, task: Task<Message>, place: Placement, keeper: Box<dyn Keeper>) {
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

        let (bounds, display_id) = opening_bounds(&place, cx);
        let options = WindowOptions {
            display_id,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_reopened_only_where_it_can_be_taken_hold_of() {
        let display = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
        let at = |x: f32, y: f32| {
            let window = Bounds::new(point(px(x), px(y)), size(px(1440.), px(900.)));
            reachable(window, display)
        };
        assert!(at(200., 100.));
        assert!(at(-1200., 100.), "partly off to the left");
        assert!(!at(-1400., 100.));
        assert!(!at(1900., 100.));
        assert!(!at(200., -40.), "the bar would be out of reach");
        assert!(!at(200., 1070.));
    }
}
