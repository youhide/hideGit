//! The controls every screen is built from, with hideTerm's measurements.
//!
//! Each one is a plain value that draws itself from the active [`Theme`], takes
//! the keyboard through the tab order, and tells assistive technology what it
//! is. Labels are parameters throughout: the words come from the catalogue, not
//! from here.

// Most of these hold a handler, which has nothing to print, and none of them
// outlives the frame it is drawn in.
#![allow(missing_debug_implementations)]

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::accesskit::Live;
use gpui::{
    AnyElement, App, Bounds, BoxShadow, ClickEvent, ClipboardItem, Context, Div, ElementId, Entity,
    FontWeight, Hsla, IntoElement, Pixels, Point, RenderOnce, Role, SharedString, Stateful,
    StyleRefinement, StyledText, Task, Toggled, Window, canvas, div, point, prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::motion;
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

/// How long a button says that it copied something.
pub(crate) const COPIED: Duration = Duration::from_secs(2);

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnChange<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// Puts `element` in the tab order and outlines it while the keyboard is on it.
///
/// The outline replaces the colour of a border that is already there, so taking
/// focus never moves anything.
fn keyboard_reachable(element: Stateful<Div>, theme: Theme) -> Stateful<Div> {
    element
        .tab_index(0)
        .focus_visible(move |style| style.border_color(theme.accent))
}

/// The ring of the keyboard round what is filled, where an outline of its own edge would
/// not be seen. It takes no room.
fn ring(theme: Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: theme.text,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }]
}

/// What pressing a button means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Secondary,
    Primary,
    Danger,
    /// No box until the pointer is over it.
    Quiet,
}

/// A push button, 28px high.
#[derive(IntoElement)]
#[must_use]
pub struct Button {
    id: ElementId,
    label: SharedString,
    icon: Option<Icon>,
    kind: Kind,
    disabled: bool,
    full_width: bool,
    compact: bool,
    copied: Option<SharedString>,
    busy: bool,
    on_click: Option<OnClick>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            kind: Kind::default(),
            disabled: false,
            full_width: false,
            compact: false,
            copied: None,
            busy: false,
            on_click: None,
        }
    }

    /// The one action a surface is for. At most one per surface.
    pub fn primary(mut self) -> Self {
        self.kind = Kind::Primary;
        self
    }

    /// An action that loses something.
    pub fn danger(mut self) -> Self {
        self.kind = Kind::Danger;
        self
    }

    pub fn quiet(mut self) -> Self {
        self.kind = Kind::Quiet;
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What it is for is under way. It turns where the icon is, and is not pressed again.
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self.disabled |= busy;
        self
    }

    /// Six pixels shorter, for a button inside a row of text.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// For a button that copies something, which nothing else would show. Once pressed it
    /// says `copied` for a moment, in the room its own words have.
    pub fn copies(mut self, copied: impl Into<SharedString>) -> Self {
        self.copied = Some(copied.into());
        self
    }

    /// Fills the width it is given, with the label centred.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let copies = self.copied.is_some();
        // What takes the word away again, while it is there.
        let waits = copies.then(|| {
            let key = ElementId::from((self.id.clone(), "copied"));
            window.use_keyed_state(key, cx, |_, _| None::<Task<()>>)
        });
        let is_copied = waits.as_ref().is_some_and(|waits| waits.read(cx).is_some());
        let copied = self.copied.filter(|_| is_copied);
        let name = self.id.to_string();
        let said = copied.clone().unwrap_or_else(|| self.label.clone());
        let clear = gpui::transparent_black();
        let filled_with = |fill: Hsla, ink| (fill, fill.opacity(0.88), fill.opacity(0.76), ink);
        let (fill, hover, pressed, ink): (Hsla, Hsla, Hsla, Hsla) = match self.kind {
            Kind::Secondary => (theme.card, theme.hover, theme.border, theme.text),
            Kind::Primary => filled_with(theme.accent, theme.on_accent),
            Kind::Danger => filled_with(theme.danger, theme.on_danger),
            Kind::Quiet => (clear, theme.hover, theme.border, theme.text),
        };
        let border = match self.kind {
            Kind::Secondary => theme.border,
            _ => clear,
        };
        let filled = matches!(self.kind, Kind::Primary | Kind::Danger);
        let selector = name.clone();

        div()
            .id(self.id)
            .debug_selector(|| selector)
            .role(Role::Button)
            .aria_label(said)
            .when(copies, Accessible::announced)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap_1p5()
            .map(|button| {
                if self.compact {
                    button.h(px(22.)).px_2()
                } else {
                    button.h(px(28.)).px_3()
                }
            })
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(fill)
            .text_xs()
            .whitespace_nowrap()
            .when(filled, |button| button.font_weight(FontWeight::SEMIBOLD))
            .when(self.full_width, |button| button.w_full().min_w_0())
            .off(self.disabled)
            .when(self.disabled && !self.busy, |button| button.opacity(0.45))
            .when(!self.disabled, |button| {
                keyboard_reachable(button, theme)
                    .when(filled, |button| {
                        button.focus_visible(move |style| style.shadow(ring(theme)))
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .active(move |style| style.bg(pressed))
                    .when_some(self.on_click, |button, on_click| {
                        button.on_click(move |event, window, cx| {
                            on_click(event, window, cx);
                            if let Some(waits) = &waits {
                                waits.update(cx, say_copied);
                            }
                        })
                    })
            })
            // Its own words go on taking their room, so that nothing beside it moves.
            .text_color(if copied.is_some() { clear } else { ink })
            .when(self.busy, |button| {
                button.child(motion::spinner(px(14.), ink).flex_none())
            })
            .children(self.icon.filter(|_| !self.busy).map(|glyph| {
                let ink = if copied.is_some() { clear } else { ink };
                icon(glyph, px(14.), ink).flex_none()
            }))
            .map(|button| match self.full_width {
                true => button.child(Cut::new("label", self.label).min_w_0()),
                false => button.child(self.label),
            })
            .children(copied.map(|copied| {
                div()
                    .debug_selector(|| format!("{name}-copied"))
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .text_color(ink)
                    .child(icon(Icon::Check, px(14.), ink).flex_none())
                    .child(copied)
            }))
    }
}

/// Notes that something was copied, and forgets it after a moment.
fn say_copied(waits: &mut Option<Task<()>>, cx: &mut Context<Option<Task<()>>>) {
    *waits = Some(cx.spawn(async move |waits, cx| {
        cx.background_executor().timer(COPIED).await;
        // Nothing to do when the button has gone.
        let _ = waits.update(cx, |waits, cx| {
            *waits = None;
            cx.notify();
        });
    }));
    cx.notify();
}

/// A square button that shows only an icon. Its label is its tooltip and what a
/// screen reader says, so it is not optional.
#[derive(IntoElement)]
#[must_use]
pub struct IconButton {
    id: ElementId,
    icon: Icon,
    label: SharedString,
    disabled: bool,
    open: bool,
    danger: bool,
    busy: bool,
    count: Option<SharedString>,
    on_click: Option<OnClick>,
    opens: Option<OnChange<Point<Pixels>>>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: Icon, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            disabled: false,
            open: false,
            danger: false,
            busy: false,
            count: None,
            on_click: None,
            opens: None,
        }
    }

    /// For what loses something: red under the pointer, and quiet until then.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// While what it asked for is under way: a ring turns where its icon is.
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    /// For a button that opens a menu: `open` is given where the menu belongs, below the
    /// button and level with its left edge, wherever the pointer or the keyboard is.
    pub fn opens(mut self, open: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static) -> Self {
        self.opens = Some(Rc::new(open));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// How many there are of what it opens, beside the icon. The label says it too.
    pub fn count(mut self, count: Option<usize>) -> Self {
        self.count = count.map(|count| count.to_string().into());
        self
    }

    /// Whether the menu it opens is open. The tooltip would be drawn over it.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let selector = self.id.to_string();
        let place = SharedString::from(format!("{selector}-place"));
        let place = window.use_keyed_state(place, cx, |_, _| Bounds::<Pixels>::default());
        let group = SharedString::from(format!("icon-button-{selector}"));
        let label = self.label.clone();
        div()
            .id(self.id)
            .group(group.clone())
            .debug_selector(|| selector)
            .role(Role::Button)
            .aria_label(self.label)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .relative()
            .h(px(28.))
            .map(|button| match self.count {
                Some(_) => button.px_1p5().gap_1(),
                None => button.w(px(28.)),
            })
            .rounded_md()
            .border_1()
            .border_color(gpui::transparent_black())
            .when(self.open, |button| button.bg(theme.hover))
            .when(!self.open, |button| {
                button.tooltip(move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into())
            })
            .off(self.disabled)
            .when(self.disabled, |button| button.opacity(0.45))
            .when(!self.disabled, |button| {
                keyboard_reachable(button, theme)
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .active(move |style| style.bg(theme.border))
                    .when_some(self.on_click, |button, on_click| {
                        button.on_click(move |event, window, cx| on_click(event, window, cx))
                    })
                    .when_some(self.opens, |button, open| {
                        let at = place.clone();
                        button.on_click(move |_, window, cx| {
                            let below = at.read(cx).bottom_left() + point(px(0.), px(4.));
                            open(below, window, cx);
                        })
                    })
            })
            .child(measured(place))
            .child(match self.busy {
                true => motion::spinner(px(14.), theme.accent),
                false => icon(self.icon, px(14.), theme.muted).group_hover(group, move |icon| {
                    icon.text_color(if self.danger {
                        theme.danger
                    } else {
                        theme.text
                    })
                }),
            })
            .children(self.count.map(Badge::new))
    }
}

/// An on/off switch.
#[derive(IntoElement)]
#[must_use]
pub struct Toggle {
    id: ElementId,
    label: SharedString,
    on: bool,
    on_change: OnChange<bool>,
}

impl Toggle {
    /// `label` names the switch for a screen reader; the visible words sit
    /// beside it.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on: bool,
        on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            on,
            on_change: Rc::new(on_change),
        }
    }
}

impl RenderOnce for Toggle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let on = self.on;
        let selector = self.id.to_string();
        let switch = div()
            .id(self.id)
            .debug_selector(|| selector)
            .role(Role::Switch)
            .aria_label(self.label)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex()
            .flex_none()
            .map(|div| track(div, on, theme))
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| style.shadow(ring(theme)));
        switch
            .on_click(move |_, window, cx| {
                // The words beside it do the same, and are around it.
                cx.stop_propagation();
                (self.on_change)(!on, window, cx);
            })
            .child(motion::glides(
                "knob",
                on,
                knob(on, theme).shadow_sm(),
                // What the track leaves inside its border and padding.
                |knob, at| knob.ml(px(18. * at)),
            ))
    }
}

/// What the knob of a switch goes along. That it is off is said by its edge, and by the
/// side the knob is on.
pub(crate) fn track<E: Styled>(element: E, on: bool, theme: Theme) -> E {
    let (track, edge) = match on {
        true => (theme.accent, theme.accent),
        false => (theme.divider, theme.control),
    };
    element
        .w(px(40.))
        .h(px(22.))
        .p(px(1.))
        .rounded_full()
        .border_1()
        .border_color(edge)
        .bg(track)
}

/// White in both themes. On the light one's quiet track that needs an edge.
pub(crate) fn knob(on: bool, theme: Theme) -> Div {
    let knob = div().size(px(18.)).rounded_full().bg(gpui::white());
    match on || !theme.is_light {
        true => knob,
        false => knob.border_1().border_color(theme.control),
    }
}

/// How much of what a [`Checkbox`] stands for is included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    No,
    /// Some of it, as when a file has only some of its lines staged.
    Partly,
    Yes,
}

/// A checkbox with a third state for "some of it".
#[derive(IntoElement)]
#[must_use]
pub struct Checkbox {
    id: ElementId,
    label: SharedString,
    checked: Checked,
    on_change: OnChange<bool>,
}

impl Checkbox {
    /// Calls `on_change` with whether everything should now be included. From
    /// [`Checked::Partly`] that is yes: a press completes a selection before it
    /// clears one.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: Checked,
        on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            on_change: Rc::new(on_change),
        }
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let checked = self.checked;
        let selector = self.id.to_string();
        let mark = match checked {
            Checked::No => None,
            Checked::Partly => Some(Icon::Minus),
            Checked::Yes => Some(Icon::Check),
        };
        div()
            .id(self.id)
            .debug_selector(|| selector)
            .role(Role::CheckBox)
            .aria_label(self.label)
            .aria_toggled(match checked {
                Checked::No => Toggled::False,
                Checked::Partly => Toggled::Mixed,
                Checked::Yes => Toggled::True,
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded_sm()
            .border_1()
            .cursor_pointer()
            .border_color(if mark.is_some() {
                theme.accent
            } else {
                theme.control
            })
            .when(mark.is_some(), |square| square.bg(theme.accent))
            .when(mark.is_none(), |square| {
                square.hover(move |style| style.border_color(theme.accent))
            })
            .tab_index(0)
            .focus_visible(move |style| match mark {
                Some(_) => style.shadow(ring(theme)),
                // The ring is drawn under the box too, and would fill it.
                None => style.shadow(ring(theme)).bg(theme.window),
            })
            .on_click(move |_, window, cx| {
                // A row under the checkbox selects on click; this is not that.
                cx.stop_propagation();
                (self.on_change)(checked != Checked::Yes, window, cx);
            })
            .children(mark.map(|glyph| icon(glyph, px(12.), theme.on_accent)))
    }
}

/// A row of choices of which one is taken.
#[derive(IntoElement)]
#[must_use]
pub struct Segmented {
    id: SharedString,
    labels: Vec<SharedString>,
    selected: usize,
    full_width: bool,
    by_content: bool,
    again: bool,
    icons: Vec<Icon>,
    on_change: OnChange<usize>,
}

impl Segmented {
    pub fn new(
        id: impl Into<SharedString>,
        labels: impl IntoIterator<Item = impl Into<SharedString>>,
        selected: usize,
        on_change: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            labels: labels.into_iter().map(Into::into).collect(),
            selected,
            full_width: false,
            by_content: false,
            again: false,
            icons: Vec::new(),
            on_change: Rc::new(on_change),
        }
    }

    /// Gives a choice with more to say more of the width, where equal shares would
    /// cut it.
    pub fn by_content(mut self) -> Self {
        self.by_content = true;
        self
    }

    /// Whether the one that is chosen does something too, because there is something in
    /// front of what it shows.
    pub fn again(mut self, again: bool) -> Self {
        self.again = again;
        self
    }

    /// Draws these where there is no room for the words, which are then what a tooltip
    /// says.
    pub fn icons(mut self, icons: impl IntoIterator<Item = Icon>) -> Self {
        self.icons = icons.into_iter().collect();
        self
    }

    /// Shares the width it is given equally between the choices.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let (selected, full_width) = (self.selected, self.full_width);
        let (by_content, icons, again) = (self.by_content, self.icons, self.again);
        let count = self.labels.len();
        // Where each choice was drawn last, for the mark to glide between them.
        let key = SharedString::from(format!("{}-places", self.id));
        let places = window.use_keyed_state(key, cx, |_, _| Vec::<Bounds<Pixels>>::new());
        let known = places.read(cx).clone();
        let glides = known.len() == count && selected < count;
        div()
            .on_children_prepainted(move |now, _, cx| {
                // The mark is drawn first, and is none of them.
                let now = now[now.len().saturating_sub(count)..].to_vec();
                if *places.read(cx) != now {
                    let places = places.clone();
                    cx.defer(move |cx| {
                        places.update(cx, |places, cx| {
                            *places = now;
                            cx.notify();
                        });
                    });
                }
            })
            .id(self.id.clone())
            .relative()
            .role(Role::TabList)
            .flex()
            .when(!full_width, |row| row.flex_none())
            .when(full_width, |row| row.w_full())
            .p(px(3.))
            .gap(px(2.))
            .rounded_lg()
            .bg(theme.card)
            .border_1()
            .border_color(theme.border)
            .when(glides, |row| {
                let name = format!("{}-chosen", self.id);
                let mark = div().debug_selector(|| name);
                let mark = mark.absolute().top(px(3.)).h(px(26.));
                row.child(motion::moves(
                    "chosen",
                    selected,
                    mark.rounded_md().bg(theme.accent),
                    move |mark, at| {
                        let (left, width) = between(&known, at);
                        mark.left(px(3.) + left).w(width)
                    },
                ))
            })
            .children(self.labels.into_iter().enumerate().map(|(i, label)| {
                let chosen = i == selected;
                let on_change = self.on_change.clone();
                let id = SharedString::from(format!("{}-{i}", self.id));
                let segment = div()
                    .id(id.clone())
                    .debug_selector(|| id.to_string())
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(chosen)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(full_width && !by_content, |segment| segment.flex_1())
                    .when(full_width && by_content, |segment| segment.flex_auto())
                    .h(px(26.))
                    .map(|segment| match by_content {
                        true => segment.px_2(),
                        false => segment.px_3(),
                    })
                    .rounded_md()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .text_xs()
                    .whitespace_nowrap()
                    .tab_index(0)
                    .focus_visible(move |style| match chosen {
                        // The mark below it is not its own, and the ring would show through.
                        true => style.bg(theme.accent).shadow(ring(theme)),
                        false => style.border_color(theme.accent),
                    })
                    .when(chosen, |segment| {
                        segment
                            .when(!glides, |segment| segment.bg(theme.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!chosen, |segment| {
                        segment.hover(move |style| style.bg(theme.hover).text_color(theme.text))
                    })
                    .when(!chosen || again, |segment| {
                        segment.on_click(move |_, window, cx| on_change(i, window, cx))
                    })
                    .map(|segment| match icons.get(i) {
                        Some(glyph) => {
                            let color = if chosen { theme.on_accent } else { theme.muted };
                            segment
                                .tooltip(move |_, cx| {
                                    cx.new(|_| Tooltip::new(label.clone())).into()
                                })
                                .child(icon(*glyph, px(14.), color))
                        }
                        None => segment.child(label),
                    });
                // Its colour follows the mark, or it would be dark before that is there.
                motion::moves(("segment", i), selected, segment, move |segment, at| {
                    #[allow(clippy::cast_precision_loss)]
                    let under = 1. - (at - i as f32).abs().min(1.);
                    segment.text_color(blend(theme.muted, theme.on_accent, under))
                })
            }))
    }
}

/// The colour `part` of the way from one to the other.
fn blend(from: Hsla, to: Hsla, part: f32) -> Hsla {
    let (from, to) = (from.to_rgb(), to.to_rgb());
    let mix = |from: f32, to: f32| from + (to - from) * part;
    gpui::Rgba {
        r: mix(from.r, to.r),
        g: mix(from.g, to.g),
        b: mix(from.b, to.b),
        a: mix(from.a, to.a),
    }
    .into()
}

/// How far from the first of `places` the mark is, and how wide, `at` being the number
/// of a place or on the way from one to the next.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn between(places: &[Bounds<Pixels>], at: f32) -> (Pixels, Pixels) {
    let Some(last) = places.len().checked_sub(1) else {
        return (px(0.), px(0.));
    };
    let at = at.clamp(0., last as f32);
    let (from, to) = (places[at.floor() as usize], places[at.ceil() as usize]);
    let part = at.fract();
    let mix = |from: Pixels, to: Pixels| from + (to - from) * part;
    let left = mix(from.origin.x, to.origin.x) - places[0].origin.x;
    (left, mix(from.size.width, to.size.width))
}

/// `−  value  +`.
#[derive(IntoElement)]
#[must_use]
pub struct Stepper {
    id: SharedString,
    value: SharedString,
    decrease: SharedString,
    increase: SharedString,
    on_step: OnChange<i32>,
}

impl Stepper {
    /// `decrease` and `increase` say what the two buttons do, for a tooltip and
    /// a screen reader. `on_step` receives -1 or 1.
    pub fn new(
        id: impl Into<SharedString>,
        value: impl Into<SharedString>,
        decrease: impl Into<SharedString>,
        increase: impl Into<SharedString>,
        on_step: impl Fn(i32, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            value: value.into(),
            decrease: decrease.into(),
            increase: increase.into(),
            on_step: Rc::new(on_step),
        }
    }
}

impl RenderOnce for Stepper {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let step = |suffix: &str, glyph, label: SharedString, by: i32| {
            let on_step = self.on_step.clone();
            let id = SharedString::from(format!("{}-{suffix}", self.id));
            IconButton::new(id, glyph, label).on_click(move |_, window, cx| on_step(by, window, cx))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.window)
            .child(step("less", Icon::Minus, self.decrease.clone(), -1))
            .child(
                div()
                    .w(px(76.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_x_1()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.text)
                    .child(self.value.clone()),
            )
            .child(step("more", Icon::Plus, self.increase.clone(), 1))
    }
}

/// Keys, as they are drawn next to what they do.
#[derive(IntoElement, Debug)]
#[must_use]
pub struct KeyChip(SharedString);

impl KeyChip {
    pub fn new(keys: impl Into<SharedString>) -> Self {
        Self(keys.into())
    }
}

impl RenderOnce for KeyChip {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex_none()
            .px_2()
            .py_0p5()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.card)
            .text_xs()
            .text_color(theme.text)
            .child(self.0)
    }
}

/// What a [`Notice`] or a [`Badge`] is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Success,
    Warning,
    Danger,
}

impl Tone {
    pub fn color(self, theme: &Theme) -> Hsla {
        match self {
            Self::Neutral => theme.accent,
            Self::Success => theme.success,
            Self::Warning => theme.warning,
            Self::Danger => theme.danger,
        }
    }
}

/// A count or a short state, such as the number of changed files.
#[derive(IntoElement, Debug)]
#[must_use]
pub struct Badge {
    label: SharedString,
    tone: Tone,
}

impl Badge {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            tone: Tone::Neutral,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Badge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex_none()
            .px_1p5()
            .rounded_full()
            .bg(self.tone.color(&theme).opacity(0.18))
            .text_xs()
            .text_color(theme.text)
            .child(self.label)
    }
}

/// A highlighted note above the content it is about.
#[derive(IntoElement)]
#[must_use]
pub struct Notice {
    text: SharedString,
    tone: Tone,
    action: Option<AnyElement>,
}

impl Notice {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Neutral,
            action: None,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// Something to press, at the end of the note.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for Notice {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let color = self.tone.color(&theme);
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(color.opacity(0.5))
            .bg(color.opacity(0.14))
            .text_sm()
            .text_color(theme.text)
            // There can be two at a time, that do not say the same.
            .child(div().flex_1().min_w_0().reads(self.text.clone(), self.text))
            .children(self.action)
    }
}

/// Marks the row of a list or a menu that Enter would take, where the pointer or the
/// arrows are. Not what is selected, which is in [`Theme::selection`].
pub fn marked<E: IntoElement + Styled + ParentElement>(row: E, theme: Theme) -> E {
    let bar = div().absolute().left(px(1.)).top(px(5.)).bottom(px(5.));
    let bar = bar.w(px(3.)).rounded_full().bg(theme.accent);
    row.relative().bg(theme.hover).child(bar)
}

/// Says where it is drawn, for what opens beside it.
fn measured(place: Entity<Bounds<Pixels>>) -> impl IntoElement {
    let keep = move |bounds: Bounds<Pixels>, _: &mut Window, cx: &mut App| {
        // Nothing drawn depends on it, so nobody is told.
        place.update(cx, |place, _| *place = bounds);
    };
    canvas(keep, |_, (), _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

/// Words in one line, cut where there is no room for all of them. Then, and only then,
/// all of them are in a tooltip.
#[derive(IntoElement)]
#[must_use]
pub struct Cut {
    id: ElementId,
    base: Div,
    text: SharedString,
    drawn: Option<AnyElement>,
}

impl Cut {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            base: div(),
            text: text.into(),
            drawn: None,
        }
    }

    /// Draws `element`, with the same words in more than one colour.
    pub fn drawn(mut self, element: impl IntoElement) -> Self {
        self.drawn = Some(element.into_any_element());
        self
    }
}

impl Styled for Cut {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl RenderOnce for Cut {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = ElementId::from((self.id.clone(), "is-cut"));
        let is_cut = window.use_keyed_state(key, cx, |_, _| false);
        let text = self.text.clone();
        let look = {
            let is_cut = is_cut.clone();
            move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                let line = SharedString::from(text.replace('\n', " "));
                let style = window.text_style();
                let size = style.font_size.to_pixels(window.rem_size());
                let run = style.to_run(line.len());
                let line = window.text_system().shape_line(line, size, &[run], None);
                let now = line.width > bounds.size.width + px(0.5);
                if *is_cut.read(cx) != now {
                    let is_cut = is_cut.clone();
                    cx.defer(move |cx| {
                        is_cut.update(cx, |is_cut, cx| {
                            *is_cut = now;
                            cx.notify();
                        });
                    });
                }
            }
        };
        let whole = self.text.clone();
        self.base
            .id(self.id)
            .relative()
            .truncate()
            .when(*is_cut.read(cx), |cut| {
                cut.tooltip(move |_, cx| cx.new(|_| Tooltip::new(whole.clone())).into())
            })
            .child(self.drawn.unwrap_or_else(|| self.text.into_any_element()))
            .child(
                canvas(look, |_, (), _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
    }
}

/// A checkbox or a switch with its words, which do the same when they are pressed. The
/// control has the name and the keyboard, so a screen reader is not told twice.
pub fn worded(
    id: impl Into<ElementId>,
    control: impl IntoElement,
    words: impl IntoElement,
    press: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(move |_, window, cx| press(window, cx))
        .child(control)
        .child(words)
}

/// For a button that copies `what`: whether it did so a moment ago, for it to say, and
/// what is to happen when it is pressed. The id must be unique in the window, and
/// another one for another `what`.
pub fn copying(
    id: ElementId,
    what: String,
    window: &mut Window,
    cx: &mut App,
) -> (
    bool,
    impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<>,
) {
    let copied = window.use_keyed_state(id, cx, |_, _| None::<Task<()>>);
    let is_copied = copied.read(cx).is_some();
    let press = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
        cx.write_to_clipboard(ClipboardItem::new_string(what.clone()));
        copied.update(cx, |copied, cx| {
            // In place of one that still waits, which ends with that.
            *copied = Some(cx.spawn(async move |copied, cx| {
                cx.background_executor().timer(COPIED).await;
                let over = copied.update(cx, |copied, cx| {
                    *copied = None;
                    cx.notify();
                });
                over.ok();
            }));
            cx.notify();
        });
    };
    (is_copied, press)
}

/// The small heading above a group of rows.
pub fn caption(text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(text.clone())
        .role(Role::Heading)
        .aria_label(text.clone())
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted)
        .child(text)
}

/// Text that a screen reader reads too. What is only drawn does not exist for it, so
/// this is for all that somebody has to know before they press a button.
pub fn spoken(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    div().reads(id, text)
}

/// The same, for an element that has its looks already.
pub trait Reads {
    fn reads(self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div>;
}

impl Reads for Div {
    fn reads(self, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
        let text = text.into();
        let said = self.id(id).role(Role::Label).aria_value(text.clone());
        said.child(text)
    }
}

/// What the toolkit has no method for.
pub trait Accessible {
    /// Is read out when it appears or changes, wherever the keyboard is.
    fn announced(self) -> Self;
    /// Nothing behind it can be used while it is there.
    fn modal(self) -> Self;
    /// Is there and cannot be used. Fading it says so only to who sees it.
    fn off(self, off: bool) -> Self;
}

impl Accessible for Stateful<Div> {
    fn announced(self) -> Self {
        self.a11y_synthetic_children(|node| node.parent_node().set_live(Live::Polite))
    }

    fn modal(self) -> Self {
        self.a11y_synthetic_children(|node| node.parent_node().set_modal())
    }

    fn off(self, off: bool) -> Self {
        if !off {
            return self;
        }
        self.a11y_synthetic_children(|node| node.parent_node().set_disabled())
    }
}

/// Is only read out, and not drawn: what a list has selected while the keyboard is in
/// the field above it.
pub fn heard(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let said = div().absolute().id(id).role(Role::Label);
    said.aria_value(text).announced()
}

/// A sentence of the catalogue, with what it has between backticks drawn as code.
///
/// Not for one that lists files: a backtick can be part of a name.
pub fn prose(text: &str, cx: &App) -> StyledText {
    let (plain, code) = commands(text);
    let color = cx.theme().text;
    let ranges = code.iter().cloned();
    let fonts: Vec<_> = ranges.map(|range| (range, MONOSPACE.into())).collect();
    StyledText::new(plain)
        .with_highlights(code.into_iter().map(|range| (range, color.into())))
        .with_font_family_overrides(fonts)
}

/// `text` without its pairs of backticks, and where what was between them is.
fn commands(text: &str) -> (String, Vec<Range<usize>>) {
    let (mut plain, mut code) = (String::new(), Vec::new());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('`')
        && let Some((command, end)) = after.split_once('`')
    {
        plain.push_str(before);
        let start = plain.len();
        plain.push_str(command);
        if !command.is_empty() {
            code.push(start..plain.len());
        }
        rest = end;
    }
    plain.push_str(rest);
    (plain, code)
}

#[cfg(test)]
mod prose_tests {
    use super::commands;

    #[test]
    fn a_command_loses_its_backticks_and_nothing_else_does() {
        let (plain, code) = commands("Execução: `git fetch` or `ssh-add`.");
        assert_eq!(plain, "Execução: git fetch or ssh-add.");
        let found: Vec<_> = code.into_iter().map(|range| &plain[range]).collect();
        assert_eq!(found, ["git fetch", "ssh-add"]);
        assert_eq!(commands("one ` only"), ("one ` only".to_owned(), vec![]));
    }
}

/// What appears when the pointer rests on something.
#[derive(Debug)]
pub struct Tooltip {
    text: SharedString,
    keys: Option<SharedString>,
}

impl Tooltip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            keys: None,
        }
    }

    /// The shortcut for the same thing, so the pointer teaches the keyboard.
    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }
}

impl gpui::Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.divider)
            .bg(theme.bar)
            .shadow_md()
            .text_xs()
            .text_color(theme.text)
            .child(self.text.clone())
            .children(self.keys.clone().map(KeyChip::new))
    }
}
