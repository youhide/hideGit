//! What moves, and how fast. Everything that does is made here, so that it moves
//! alike and stops as one where the system asks for less motion.
//!
//! Motion says that something is under way, or where something came from. It never
//! holds anything up: what appears can be used from its first frame.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Div, ElementId, Hsla, IntoElement, Pixels, SpringAnimation,
    SpringConfig, Styled, Svg, TimedTransformation, Transformation, div, ease_out_quint,
    prelude::*, px, relative,
};

use crate::icons::{Icon, icon};

/// How long something takes to appear.
const APPEARS: Duration = Duration::from_millis(180);
/// One turn of what says that something is under way.
const TURN: Duration = Duration::from_millis(900);
/// One pass of a bar that does not know how far it is.
const PASS: Duration = Duration::from_millis(1400);
/// How much of such a bar the moving part takes.
const PART: f32 = 0.35;
/// Quick, and without going past where it stops.
const SPRING: SpringConfig = SpringConfig::new(420., 41., 1.);

/// For what says that something is awaited: nearly always it is there before anybody could
/// read that, and then it would only flash.
pub(crate) fn not_at_once() -> Animation {
    const WAITS: f32 = 0.5;
    let animation = Animation::new(Duration::from_millis(400));
    animation.with_easing(|at| ((at - WAITS) / (1. - WAITS)).max(0.))
}

/// A turning ring: something is under way.
///
/// GPUI turns what is already drawn, so that the window is not drawn again for it.
pub(crate) fn spinner(size: Pixels, color: Hsla) -> Svg {
    icon(Icon::Spinner, size, color).with_timed_transformation(TimedTransformation::rotation(
        TURN,
        Transformation::default(),
    ))
}

/// Fades in and comes the last few pixels from `from`: below for a positive number,
/// above for a negative one. Nothing beside it moves.
pub(crate) fn arrives<E>(id: impl Into<ElementId>, from: f32, element: E) -> impl IntoElement
where
    E: IntoElement + Styled + 'static,
{
    let animation = Animation::new(APPEARS).with_easing(ease_out_quint());
    element.with_animation(id, animation, move |element, shown| {
        let left = px(from * (1. - shown));
        element.opacity(shown).relative().top(left)
    })
}

/// A thin bar along the bottom of what it is in. It glides to how far the work is, and
/// runs from side to side while nobody knows.
pub(crate) fn progress(id: &'static str, done: Option<f32>, color: Hsla) -> Div {
    let track = div()
        .absolute()
        .bottom_0()
        .left_0()
        .w_full()
        .h(px(2.))
        .overflow_hidden();
    let part = div().debug_selector(|| id.into());
    let part = part.absolute().top_0().h_full().rounded_full().bg(color);
    match done {
        Some(done) => {
            let spring = SpringAnimation::new(SPRING).to(done.clamp(0., 1.)).from(0.);
            track.child(
                part.left_0()
                    .with_spring((id, 1_usize), spring, |part, at| {
                        part.w(relative(at.clamp(0., 1.)))
                    }),
            )
        }
        None => {
            let animation = Animation::new(PASS).repeat().with_easing(gpui::ease_in_out);
            track.child(part.w(relative(PART)).with_animation(
                (id, 0_usize),
                animation,
                |part, at| part.left(relative(at * (1. + PART) - PART)),
            ))
        }
    }
}

/// Glides between 0 and 1 when `on` changes, and is there from the start.
pub(crate) fn glides<E>(
    id: impl Into<ElementId>,
    on: bool,
    element: E,
    place: impl FnOnce(E, f32) -> E + 'static,
) -> impl IntoElement
where
    E: IntoElement + 'static,
{
    let to = if on { 1. } else { 0. };
    element.with_spring(id, SpringAnimation::new(SPRING).to(to), place)
}

/// Glides to the place of that number when it changes, and is there from the start.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn moves<E>(
    id: impl Into<ElementId>,
    to: usize,
    element: E,
    place: impl FnOnce(E, f32) -> E + 'static,
) -> impl IntoElement
where
    E: IntoElement + 'static,
{
    element.with_spring(id, SpringAnimation::new(SPRING).to(to as f32), place)
}

/// Moves nothing where the settings or the system ask for that.
pub(crate) fn follow(is_unwanted: bool, cx: &mut App) {
    cx.set_reduce_motion(is_unwanted || unwanted());
}

/// Whether the system asks for less motion. Only macOS is asked.
#[cfg(target_os = "macos")]
fn unwanted() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn unwanted() -> bool {
    false
}

#[cfg(test)]
mod tests;
