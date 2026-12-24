//! The parts of a window's frame hideGit draws itself: the caption buttons on
//! Windows, and on Linux the whole frame when the compositor draws none, as
//! GNOME's does not on Wayland. macOS draws its own traffic lights.

use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, CursorStyle, Decorations, Div, ElementId, Global, Hsla,
    IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, ResizeEdge, Role,
    SharedString, Size, Stateful, Tiling, Window, WindowBackgroundAppearance, WindowControlArea,
    deferred, div, prelude::*, px,
};
use hidegit_app::i18n::Catalogue;

use crate::icons::{Icon, icon};
use crate::theme::Theme;

/// The room the macOS traffic lights take, from the left edge. The last one ends at 73 or
/// at 78, by the version of macOS, and what is beside it lights up under the pointer: the
/// two do not touch.
pub const TRAFFIC_LIGHTS: f32 = 90.;

/// The width of a caption button, as Windows draws its own.
const CAPTION_WIDTH: f32 = 46.;

/// Over a dialog, and over a list that was opened from one.
const PRIORITY: usize = crate::layers::PRIORITY + 5;

/// What a window that draws its own frame has round it: its shadow, where a press resizes
/// it. No more than that on a side that is at the edge of the display.
const MARGIN: f32 = 12.;

/// Of the upper corners. The lower ones are square, as GTK's are: what is in them is a
/// list and a diff.
const RADIUS: f32 = 10.;

/// How much larger than what is in it a window is opened, for its shadow.
pub const OUTSIDE: f32 = if cfg!(target_os = "linux") {
    2. * MARGIN
} else {
    0.
};

/// What is behind the window, which the shadow is drawn on.
pub fn background() -> WindowBackgroundAppearance {
    match cfg!(target_os = "linux") {
        true => WindowBackgroundAppearance::Transparent,
        false => WindowBackgroundAppearance::Opaque,
    }
}

/// Whether the window has to draw its whole frame, resize edges included.
pub fn draws_frame(window: &Window) -> bool {
    cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Client { .. })
}

fn draws_captions(window: &Window) -> bool {
    cfg!(target_os = "windows") || draws_frame(window)
}

/// Whether to leave room for the traffic lights. They go away in full screen.
pub fn keeps_traffic_lights(window: &Window) -> bool {
    cfg!(target_os = "macos") && !window.is_fullscreen()
}

/// Minimize, maximize and close, where the system leaves them to the window. They are over
/// whatever covers the window, a dialog included, as the ones a system draws are.
pub fn captions(window: &Window, theme: Theme, text: &Catalogue) -> Option<impl IntoElement> {
    if !draws_captions(window) {
        return None;
    }
    let controls = window.window_controls();
    let windows = cfg!(target_os = "windows");
    let maximize = if window.is_maximized() {
        (Icon::CaptionRestore, "window.restore")
    } else {
        (Icon::CaptionMaximize, "window.maximize")
    };
    let label = |key: &'static str| SharedString::from(text.get(key).to_owned());

    let buttons = div()
        .flex()
        .flex_none()
        .h_full()
        .when(windows || controls.minimize, |row| {
            row.child(caption(
                Caption::Minimize,
                Icon::CaptionMinimize,
                label("window.minimize"),
                theme,
            ))
        })
        .when(windows || controls.maximize, |row| {
            row.child(caption(
                Caption::Maximize,
                maximize.0,
                label(maximize.1),
                theme,
            ))
        })
        .child(rounded_right(
            caption(
                Caption::Close,
                Icon::CaptionClose,
                label("window.close"),
                theme,
            ),
            window,
        ));
    Some(deferred(buttons).priority(PRIORITY))
}

/// The last button is in the corner.
fn rounded_right(button: Stateful<Div>, window: &Window) -> Stateful<Div> {
    rounded(button, window).rounded_tl_none()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Caption {
    Minimize,
    Maximize,
    Close,
}

fn caption(what: Caption, glyph: Icon, label: SharedString, theme: Theme) -> Stateful<Div> {
    let (id, area) = match what {
        Caption::Minimize => ("caption-minimize", WindowControlArea::Min),
        Caption::Maximize => ("caption-maximize", WindowControlArea::Max),
        Caption::Close => ("caption-close", WindowControlArea::Close),
    };
    // The red and the white cross are Windows' own, in every theme.
    let hover: Hsla = if what == Caption::Close {
        gpui::rgb(0xc42b1c).into()
    } else {
        theme.hover
    };
    let button = div()
        .id(id)
        .debug_selector(|| id.into())
        .group(id)
        .role(Role::Button)
        .aria_label(label)
        .flex_none()
        .w(px(CAPTION_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |style| style.bg(hover))
        // The title bar is behind it, and is not what is pressed: Windows is told of the
        // first of the two that is under the pointer.
        .occlude()
        .child(
            icon(glyph, px(10.), theme.text).when(what == Caption::Close, |cross| {
                cross.group_hover(id, |cross| cross.text_color(gpui::white()))
            }),
        );

    // Windows acts on its caption buttons itself, once it knows where they are, but not on
    // a press that something here has stopped.
    if cfg!(target_os = "windows") {
        return button.window_control_area(area);
    }
    button.on_click(move |_: &ClickEvent, window, cx| {
        cx.stop_propagation();
        match what {
            Caption::Minimize => window.minimize_window(),
            Caption::Maximize => window.zoom_window(),
            Caption::Close => window.remove_window(),
        }
    })
}

/// Where the bar was pressed, until the window moves or it is let go.
#[derive(Default)]
struct Pressed(Option<Point<Pixels>>);

impl Global for Pressed {}

impl Pressed {
    /// Whether the window moves from here on, which it is told once.
    fn begins(&mut self, event: &MouseMoveEvent) -> bool {
        let far = |from: &Point<Pixels>| (event.position - *from).magnitude() >= SLACK;
        let is_held = event.pressed_button == Some(MouseButton::Left);
        let begins = is_held && self.0.as_ref().is_some_and(far);
        if begins || !is_held {
            self.0 = None;
        }
        begins
    }
}

/// How far the pointer goes before a press moves the window.
const SLACK: f64 = 4.;

/// Makes `area` move the window when dragged and zoom it on a double click, as
/// a title bar does.
pub fn drag_area(id: impl Into<ElementId>, area: Div) -> Stateful<Div> {
    let area = area.id(id).window_control_area(WindowControlArea::Drag);
    // Windows moves the window itself, from the area above.
    if cfg!(target_os = "windows") {
        return area;
    }
    if cfg!(target_os = "macos") {
        return area.on_mouse_down(MouseButton::Left, |event, window, _: &mut App| match event
            .click_count
        {
            2.. => window.titlebar_double_click(),
            _ => window.start_window_move(),
        });
    }
    // Who starts to move a window on Linux gives the pointer away, and does not hear
    // of the second press. So it waits for the pointer to move.
    let let_go = |_: &MouseUpEvent, _: &mut Window, cx: &mut App| cx.set_global(Pressed(None));
    area.on_mouse_down(MouseButton::Left, |event, window, cx: &mut App| {
        let is_double = event.click_count >= 2;
        cx.set_global(Pressed((!is_double).then_some(event.position)));
        if is_double {
            window.zoom_window();
        }
    })
    .on_mouse_move(|event, window, cx| {
        if cx.default_global::<Pressed>().begins(event) {
            window.start_window_move();
        }
    })
    .on_mouse_up(MouseButton::Left, let_go)
    .on_mouse_up_out(MouseButton::Left, let_go)
}

/// The title bar of a window that has nothing of its own to put there.
pub fn title_bar(
    title: String,
    window: &Window,
    theme: Theme,
    text: &Catalogue,
) -> impl IntoElement {
    rounded(drag_area("title-bar", div()), window)
        .debug_selector(|| "title-bar".into())
        .flex_none()
        .h(px(36.))
        .flex()
        .items_center()
        .bg(theme.bar)
        .border_b_1()
        .border_color(theme.border)
        .child(div().flex_1().min_w_0().px_4().truncate().child(title))
        .children(captions(window, theme, text))
}

/// Where a title bar would be, in a window that has nothing to put there and can only be
/// moved and closed. `None` where the system draws one.
pub fn closing_bar(window: &Window, theme: Theme, text: &Catalogue) -> Option<impl IntoElement> {
    if !draws_captions(window) {
        return None;
    }
    let close = SharedString::from(text.get("window.close").to_owned());
    let bar = div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(32.))
        .flex();
    let bar = bar
        .child(drag_area("closing-bar", div().flex_1().h_full()))
        .child(rounded_right(
            caption(Caption::Close, Icon::CaptionClose, close, theme),
            window,
        ));
    Some(bar.debug_selector(|| "closing-bar".into()))
}

/// How large what is inside the frame is, which is the whole window where the system
/// draws that.
pub fn inside(window: &Window) -> Size<Pixels> {
    let mut size = window.viewport_size();
    if draws_frame(window) {
        let free = free_sides(window);
        let taken =
            |one: bool, other: bool| px(MARGIN * f32::from(u8::from(one) + u8::from(other)));
        size.width -= taken(free.left, free.right);
        size.height -= taken(free.top, free.bottom);
    }
    size
}

/// Where the inside begins, from the left edge of the window.
pub fn left(window: &Window) -> Pixels {
    let is_free = draws_frame(window) && free_sides(window).left;
    px(if is_free { MARGIN } else { 0. })
}

/// Rounds what is drawn into the upper corners of the window as the window is.
pub fn rounded<E: Styled>(element: E, window: &Window) -> E {
    if !draws_frame(window) {
        return element;
    }
    let free = free_sides(window);
    let radius = |is_free| px(if is_free { RADIUS } else { 0. });
    element
        .rounded_tl(radius(free.top && free.left))
        .rounded_tr(radius(free.top && free.right))
}

/// Which sides of a window that draws its own frame are free: not at the edge of the
/// display or against another window, where there is nothing to resize.
fn free_sides(window: &Window) -> Tiling {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return Tiling::default();
    };
    let is_whole = window.is_maximized() || window.is_fullscreen();
    free(if is_whole { Tiling::tiled() } else { tiling })
}

fn free(tiled: Tiling) -> Tiling {
    Tiling {
        top: !tiled.top,
        left: !tiled.left,
        right: !tiled.right,
        bottom: !tiled.bottom,
    }
}

/// The edges and corners that resize a window with these sides free, and how the pointer
/// looks there. A corner needs both of its sides.
fn handles(free: Tiling) -> Vec<(&'static str, ResizeEdge, CursorStyle)> {
    use CursorStyle::{
        ResizeLeftRight, ResizeUpDown, ResizeUpLeftDownRight, ResizeUpRightDownLeft,
    };
    use ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};
    let Tiling {
        top,
        left,
        right,
        bottom,
    } = free;
    // The corners are over the ends of the edges.
    [
        (top, "resize-top", Top, ResizeUpDown),
        (bottom, "resize-bottom", Bottom, ResizeUpDown),
        (left, "resize-left", Left, ResizeLeftRight),
        (right, "resize-right", Right, ResizeLeftRight),
        (
            top && left,
            "resize-top-left",
            TopLeft,
            ResizeUpLeftDownRight,
        ),
        (
            top && right,
            "resize-top-right",
            TopRight,
            ResizeUpRightDownLeft,
        ),
        (
            bottom && left,
            "resize-bottom-left",
            BottomLeft,
            ResizeUpRightDownLeft,
        ),
        (
            bottom && right,
            "resize-bottom-right",
            BottomRight,
            ResizeUpLeftDownRight,
        ),
    ]
    .into_iter()
    .filter_map(|(is_free, id, edge, cursor)| is_free.then_some((id, edge, cursor)))
    .collect()
}

/// Puts `inside` in a frame of its own where the system draws none: a shadow, a line that
/// it ends at on a dark background, and the edges and corners that resize it.
pub fn framed(inside: impl IntoElement, window: &mut Window, theme: Theme) -> AnyElement {
    if !draws_frame(window) {
        return inside.into_any_element();
    }
    window.set_client_inset(px(MARGIN));
    let free = free_sides(window);
    let margin = px(MARGIN);
    let line = rounded(div().absolute().inset_0(), window)
        .border_color(theme.divider)
        .when(free.top, |line| line.border_t_1())
        .when(free.left, |line| line.border_l_1())
        .when(free.right, |line| line.border_r_1())
        .when(free.bottom, |line| line.border_b_1());
    let shadow = BoxShadow::new(px(0.), px(2.), gpui::black().opacity(0.45)).blur_radius(px(8.));
    let handles = handles(free).into_iter().map(|(id, edge, cursor)| {
        // Those of the corners reach a little into the window.
        let corner = margin + px(4.);
        let handle = div().id(id).absolute().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        );
        match edge {
            ResizeEdge::Top => handle.top_0().left_0().right_0().h(margin),
            ResizeEdge::Bottom => handle.bottom_0().left_0().right_0().h(margin),
            ResizeEdge::Left => handle.left_0().top_0().bottom_0().w(margin),
            ResizeEdge::Right => handle.right_0().top_0().bottom_0().w(margin),
            ResizeEdge::TopLeft => handle.top_0().left_0().size(corner),
            ResizeEdge::TopRight => handle.top_0().right_0().size(corner),
            ResizeEdge::BottomLeft => handle.bottom_0().left_0().size(corner),
            ResizeEdge::BottomRight => handle.bottom_0().right_0().size(corner),
        }
    });
    let body = rounded(div().relative().size_full(), window)
        .shadow(vec![shadow])
        .child(inside)
        .child(line);
    div()
        .debug_selector(|| "frame".into())
        .relative()
        .size_full()
        .when(free.top, |frame| frame.pt(margin))
        .when(free.left, |frame| frame.pl(margin))
        .when(free.right, |frame| frame.pr(margin))
        .when(free.bottom, |frame| frame.pb(margin))
        .child(body)
        .children(handles)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::point;

    use super::*;

    fn ids(tiled: Tiling) -> Vec<&'static str> {
        handles(free(tiled))
            .into_iter()
            .map(|(id, ..)| id)
            .collect()
    }

    /// A hand does not hold still between two clicks.
    #[test]
    fn a_window_moves_once_the_pointer_does() {
        let to = |x: f32, pressed_button| MouseMoveEvent {
            position: point(px(x), px(10.)),
            pressed_button,
            ..MouseMoveEvent::default()
        };
        let left = Some(MouseButton::Left);
        let mut pressed = Pressed(Some(point(px(100.), px(10.))));
        assert!(!pressed.begins(&to(102., left)));
        assert!(pressed.begins(&to(106., left)));
        assert!(!pressed.begins(&to(120., left)), "it is moving already");

        // Let go of where nothing heard it, and what is dragged now is something else.
        let mut pressed = Pressed(Some(point(px(100.), px(10.))));
        assert!(!pressed.begins(&to(200., None)));
        assert!(!pressed.begins(&to(300., left)));
    }

    /// In a maximized window the corner of the close button closes.
    #[test]
    fn a_side_that_touches_something_is_not_dragged() {
        assert_eq!(ids(Tiling::default()).len(), 8);
        assert!(ids(Tiling::tiled()).is_empty());

        // The left half of the display.
        let half = Tiling {
            right: false,
            ..Tiling::tiled()
        };
        assert_eq!(ids(half), ["resize-right"]);
        let free_top_and_right = Tiling {
            left: true,
            bottom: true,
            ..Tiling::default()
        };
        assert_eq!(
            ids(free_top_and_right),
            ["resize-top", "resize-right", "resize-top-right"]
        );
    }
}
