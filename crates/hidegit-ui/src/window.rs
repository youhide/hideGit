//! The window, and starting the application in it.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, Bounds, DisplayId, Pixels, Size, TitlebarOptions, WindowBounds,
    WindowDecorations, WindowOptions, point, px, size,
};
use hidegit_app::{Hidegit, Message, Task};
use hidegit_forge::notify::{Desktop, Notifier as _};

use crate::chrome::{self, OUTSIDE};
use crate::model::{Keeper, Placement};
use crate::shell::Shell;
use crate::{Assets, Model, Theme, keys, menus};

/// Where macOS puts the close button, so that it sits in the middle of the bar.
pub const TRAFFIC_LIGHT: (f32, f32) = (18., 19.);

/// What Wayland calls `app_id` and X11 `WM_CLASS`.
///
/// A desktop finds an application's name and icon by looking for a `.desktop`
/// file called this, so it has to be the name of the one in `packaging/linux`.
/// The bundle on macOS and the configuration's directory are called it too.
pub const APPLICATION_ID: &str = "com.youhide.hidegit";

/// What to say when the window cannot open.
const NO_WINDOW: &str = if cfg!(target_os = "linux") {
    "start.no-window.linux"
} else {
    "start.no-window.other"
};

/// Whether there is a display to open a window on, by what GPUI looks for.
#[cfg(target_os = "linux")]
fn has_display(variable: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"]
        .into_iter()
        .any(|name| variable(name).is_some_and(|value| !value.is_empty()))
}

/// The icon of the window, which `cargo run -p xtask -- icons` draws.
pub(crate) const ICON: &[u8] = include_bytes!("../../../assets/generated/window-icon-256.png");

/// The icon to give a window, where the system wants to be given one: only X11 does. macOS
/// takes it from the bundle, Windows from the executable, and Wayland from the `.desktop`
/// file.
pub(crate) fn icon() -> Option<Arc<image::RgbaImage>> {
    if cfg!(not(target_os = "linux")) {
        return None;
    }
    match image::load_from_memory_with_format(ICON, image::ImageFormat::Png) {
        Ok(icon) => Some(Arc::new(icon.into_rgba8())),
        Err(error) => {
            tracing::warn!(%error, "the window has no icon");
            None
        }
    }
}

/// Where to open the window: where it was, if that display is still there and
/// the window would be reachable on it, and otherwise in the middle.
fn opening_bounds(place: &Placement, cx: &App) -> (Bounds<Pixels>, Option<DisplayId>) {
    let size = size(px(place.width), px(place.height));
    let fitting = match cx.primary_display() {
        // GPUI sees to it.
        Some(_) => size,
        None => {
            let displays = cx.displays();
            let displays: Vec<_> = displays.iter().map(|one| one.bounds().size).collect();
            fitted(size, &displays)
        }
    };
    let centred = (Bounds::centered(None, fitting, cx), None);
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

/// No larger than the largest display, with something left to take hold of it by.
/// Wayland does not say which display it will be, so GPUI leaves a window there as
/// large as it was asked to be. GNOME then fills the display with it, and a window that
/// is made smaller again went back to a size that does not fit.
fn fitted(window: Size<Pixels>, displays: &[Size<Pixels>]) -> Size<Pixels> {
    let largest = displays.iter().max_by(|one, other| {
        let area = |size: &Size<Pixels>| f32::from(size.width) * f32::from(size.height);
        area(one).total_cmp(&area(other))
    });
    match largest {
        Some(largest) => window.min(&largest.map(|side| side * 0.9)),
        None => window,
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
    // GPUI would run without a window, and nobody would know that it does.
    #[cfg(target_os = "linux")]
    if !has_display(|name| std::env::var_os(name)) {
        eprintln!("{}", app.app.text.get("start.no-display"));
        std::process::exit(1);
    }

    let application = gpui_platform::application().with_assets(Assets);
    application.run(move |cx: &mut App| {
        #[cfg(target_os = "linux")]
        crate::fonts::lend(cx);
        crate::init(cx);
        crate::motion::follow(app.app.reduce_motion, cx);
        cx.set_global(Theme::chosen(&app.app, cx.window_appearance()));
        keys::bind(&app.app.keymap, cx);

        let (bounds, display_id) = opening_bounds(&place, cx);
        let options = WindowOptions {
            display_id,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(900. + OUTSIDE), px(560. + OUTSIDE))),
            titlebar: Some(TitlebarOptions {
                title: Some(app.title().into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(TRAFFIC_LIGHT.0), px(TRAFFIC_LIGHT.1))),
            }),
            // The bar is the title bar and moves the window itself.
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(APPLICATION_ID.into()),
            icon: icon(),
            window_background: chrome::background(),
            ..WindowOptions::default()
        };

        let closed = app.app.text.get(NO_WINDOW).to_owned();
        let opening = cx.open_window(options, |window, cx| {
            #[cfg(target_os = "linux")]
            crate::drawing::prefer_opengl(window);
            let model = cx.new(|cx| {
                // Without its threads hideGit cannot open a repository, fetch or
                // answer a click, so there is nothing to carry on with.
                let model = Model::new(app, task, window, cx);
                model
                    .expect("the system can start a few threads")
                    .kept_by(keeper)
            });
            menus::install(&model, window, cx);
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
                    #[cfg(target_os = "linux")]
                    crate::drawing::give_vulkan_back();
                    // Whoever started it from an icon sees no terminal.
                    eprintln!("{closed}");
                    Desktop.notify("hideGit", &closed);
                    std::process::exit(1);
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
    fn the_window_has_an_icon_and_the_name_of_the_desktop_file() {
        #[cfg(target_os = "linux")]
        assert_eq!(icon().expect("it decodes").dimensions(), (256, 256));

        let packaging = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/linux");
        let entry = std::path::Path::new(packaging).join(format!("{APPLICATION_ID}.desktop"));
        assert!(entry.is_file(), "{} is not there", entry.display());
    }

    #[test]
    fn a_window_is_not_opened_larger_than_the_display() {
        let [laptop, desk] = [(1366., 768.), (2560., 1440.)].map(|(w, h)| size(px(w), px(h)));
        let window = size(px(1440.), px(900.));
        let on = |displays: &[Size<Pixels>]| {
            let fitted = fitted(window, displays);
            (
                f32::from(fitted.width).round(),
                f32::from(fitted.height).round(),
            )
        };
        assert_eq!(on(&[laptop]), (1229., 691.));
        assert_eq!(on(&[laptop, desk]), (1440., 900.));
        assert_eq!(on(&[]), (1440., 900.));
    }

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
