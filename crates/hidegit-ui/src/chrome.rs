//! The parts of a window's frame hideGit draws itself: the caption buttons on
//! Windows, and on Linux the whole frame when the compositor draws none, as
//! GNOME's does not on Wayland. macOS draws its own traffic lights.

use gpui::{
    App, ClickEvent, CursorStyle, Decorations, Div, ElementId, Hsla, IntoElement, MouseButton,
    ResizeEdge, Role, SharedString, Stateful, Window, WindowControlArea, div, prelude::*, px,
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

/// Minimize, maximize and close, where the system leaves them to the window.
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

    Some(
        div()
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
            )),
    )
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
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            icon(glyph, px(10.), theme.text).when(what == Caption::Close, |cross| {
                cross.group_hover(id, |cross| cross.text_color(gpui::white()))
            }),
        );

    // Windows acts on its caption buttons itself, once it knows where they are.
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

/// The edges and corners that resize a window drawing its own frame.
pub fn resize_edges() -> impl IntoElement {
    let margin = px(RESIZE_MARGIN);
    let corner = px(RESIZE_MARGIN * 2.);
    let strip = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
        div().id(id).absolute().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            },
        )
    };
    use CursorStyle::{
        ResizeLeftRight, ResizeUpDown, ResizeUpLeftDownRight, ResizeUpRightDownLeft,
    };

    div()
        .absolute()
        .inset_0()
        .child(
            strip("resize-top", ResizeEdge::Top, ResizeUpDown)
                .top_0()
                .left(corner)
                .right(corner)
                .h(margin),
        )
        .child(
            strip("resize-bottom", ResizeEdge::Bottom, ResizeUpDown)
                .bottom_0()
                .left(corner)
                .right(corner)
                .h(margin),
        )
        .child(
            strip("resize-left", ResizeEdge::Left, ResizeLeftRight)
                .left_0()
                .top(corner)
                .bottom(corner)
                .w(margin),
        )
        .child(
            strip("resize-right", ResizeEdge::Right, ResizeLeftRight)
                .right_0()
                .top(corner)
                .bottom(corner)
                .w(margin),
        )
        .child(
            strip(
                "resize-top-left",
                ResizeEdge::TopLeft,
                ResizeUpLeftDownRight,
            )
            .top_0()
            .left_0()
            .size(corner),
        )
        .child(
            strip(
                "resize-top-right",
                ResizeEdge::TopRight,
                ResizeUpRightDownLeft,
            )
            .top_0()
            .right_0()
            .size(corner),
        )
        .child(
            strip(
                "resize-bottom-left",
                ResizeEdge::BottomLeft,
                ResizeUpRightDownLeft,
            )
            .bottom_0()
            .left_0()
            .size(corner),
        )
        .child(
            strip(
                "resize-bottom-right",
                ResizeEdge::BottomRight,
                ResizeUpLeftDownRight,
            )
            .bottom_0()
            .right_0()
            .size(corner),
        )
}
