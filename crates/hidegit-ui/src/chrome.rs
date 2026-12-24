//! The parts of a window's frame hideGit draws itself: the caption buttons on
//! Windows, and on Linux the whole frame when the compositor draws none, as
//! GNOME's does not on Wayland. macOS draws its own traffic lights.

use gpui::{
    App, ClickEvent, CursorStyle, Decorations, Div, ElementId, Hsla, IntoElement, MouseButton,
    ResizeEdge, Role, SharedString, Stateful, Tiling, Window, WindowControlArea, deferred, div,
    prelude::*, px,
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
const PRIORITY: usize = crate::layers::PRIORITY + 3;

/// How far from an edge a press resizes the window.
const RESIZE_MARGIN: f32 = 5.;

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
        .child(caption(
            Caption::Close,
            Icon::CaptionClose,
            label("window.close"),
            theme,
        ));
    Some(deferred(buttons).priority(PRIORITY))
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

/// Makes `area` move the window when dragged and zoom it on a double click, as
/// a title bar does.
pub fn drag_area(id: impl Into<ElementId>, area: Div) -> Stateful<Div> {
    area.id(id)
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _: &mut App| {
            // Windows moves the window itself, from the area above.
            if cfg!(target_os = "windows") {
                return;
            }
            if event.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

/// The title bar of a window that has nothing of its own to put there.
pub fn title_bar(
    title: String,
    window: &Window,
    theme: Theme,
    text: &Catalogue,
) -> impl IntoElement {
    drag_area("title-bar", div())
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
        .child(caption(Caption::Close, Icon::CaptionClose, close, theme));
    Some(bar.debug_selector(|| "closing-bar".into()))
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

/// What a window that draws its own frame has round it: a line, so that it ends somewhere
/// on a dark background, and the edges and corners that resize it. `None` where the
/// system draws the frame.
pub fn frame(window: &Window, theme: Theme) -> Option<impl IntoElement> {
    if !draws_frame(window) {
        return None;
    }
    let free = free_sides(window);
    let line = div()
        .absolute()
        .inset_0()
        .border_color(theme.divider)
        .when(free.top, |line| line.border_t_1())
        .when(free.left, |line| line.border_l_1())
        .when(free.right, |line| line.border_r_1())
        .when(free.bottom, |line| line.border_b_1());
    let handles = handles(free).into_iter().map(|(id, edge, cursor)| {
        let margin = px(RESIZE_MARGIN);
        let corner = px(RESIZE_MARGIN * 2.);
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
    Some(div().absolute().inset_0().child(line).children(handles))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(tiled: Tiling) -> Vec<&'static str> {
        handles(free(tiled))
            .into_iter()
            .map(|(id, ..)| id)
            .collect()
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
