//! What holds for every screen, tried on all of them with the pointer and the keyboard.
//!
//! A cell of the bar once lit up over the window button beside it. Nothing had shown it,
//! because each test and each picture was of a window that nobody touched.

use std::sync::{Arc, Mutex};

use gpui::{
    AnyWindowHandle, App, Bounds, HeadlessAppContext, InputEvent as _, Keystroke, MouseMoveEvent,
    Pixels, PlatformTextSystem, Quad, Window, point, prelude::*, px, size,
};

use crate::icons::Assets;
use crate::model::Model;
use crate::shell::Shell;
use crate::theme::{Palette, Theme};

/// The smallest window there is. Where there is room for it here, there is anywhere.
const SMALLEST: (f32, f32) = (900., 560.);

/// How far apart the places are that the pointer is moved to.
const STEP: f32 = 12.;

struct Touched<'a> {
    cx: &'a mut HeadlessAppContext,
    window: AnyWindowHandle,
}

/// The letters of the platform, which on macOS can only be had on the main thread.
fn letters() -> Arc<dyn PlatformTextSystem> {
    match cfg!(target_os = "macos") {
        true => Arc::new(gpui::NoopTextSystem::new()),
        false => gpui_platform::current_platform(true).text_system(),
    }
}

/// Where windows are opened. It reads all fonts, which takes longer than a screen does.
fn headless() -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_asset_source(letters(), Arc::new(Assets));
    cx.update(|cx| {
        crate::init(cx);
        cx.set_global(Theme::new(&Palette::DRACULA));
    });
    cx
}

impl<'a> Touched<'a> {
    fn new(cx: &'a mut HeadlessAppContext, (_, state, pose): super::Screen) -> Self {
        let (width, height) = SMALLEST;
        let window = cx.open_window(size(px(width), px(height)), |window, cx| {
            let model = cx.new(|cx| Model::fixed(state, cx));
            let shell = cx.new(|cx| Shell::new(model, window, cx));
            let bar = shell.read(cx).bar().clone();
            bar.update(cx, |bar, cx| pose(bar, window, cx));
            shell
        });
        let window = window.expect("a window").into();
        cx.run_until_parked();
        Self { cx, window }
    }

    fn with<R>(&mut self, what: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let done = self
            .cx
            .update_window(self.window, |_, window, cx| what(window, cx));
        self.cx.run_until_parked();
        done.expect("the window is open")
    }

    fn quads(&mut self) -> Vec<Quad> {
        self.with(|window, _| window.painted_quads())
    }

    fn move_to(&mut self, x: f32, y: f32) {
        let event = MouseMoveEvent {
            position: point(px(x), px(y)),
            ..Default::default()
        };
        self.with(|window, cx| window.dispatch_event(event.to_platform_input(), cx));
    }

    /// The box of each thing that lights up while the pointer is over it.
    fn lit(&mut self) -> Vec<Lit> {
        self.move_to(-9., -9.);
        let rest = self.quads();
        // What is lit stays marked in a menu that the pointer has left, so the place
        // before counts as well as the window at rest.
        let mut before = rest.clone();
        let mut all: Vec<Lit> = Vec::new();
        let (width, height) = SMALLEST;
        let mut y = STEP / 2.;
        while y < height {
            let mut x = STEP / 2.;
            while x < width {
                let here = point(px(x), px(y));
                if let Some(known) = all.iter().find(|one| one.bounds.contains(&here)) {
                    x = f32::from(known.bounds.right()) + 1.;
                    continue;
                }
                self.move_to(x, y);
                let now = self.quads();
                let is_lit = |quad: &&Quad| is_new(quad, &rest) && is_new(quad, &before);
                let lit = now.iter().filter(is_lit).map(|quad| Lit {
                    bounds: seen(quad),
                    order: quad.order,
                });
                all.extend(lit.reduce(|a, b| Lit {
                    bounds: a.bounds.union(&b.bounds),
                    order: a.order.min(b.order),
                }));
                before = now;
                x += STEP;
            }
            y += STEP;
        }
        all
    }
}

struct Lit {
    bounds: Bounds<Pixels>,
    order: u32,
}

impl Lit {
    /// Whether one of them is in a panel that is over the other.
    fn is_apart(&self, other: &Self, quads: &[Quad]) -> bool {
        let (above, below) = match self.order > other.order {
            true => (self, other),
            false => (other, self),
        };
        quads.iter().any(|panel| {
            // All of it: one with round corners is drawn in parts.
            let whole = panel.bounds.map(|one| px(one.0 / 2.));
            let holds = |one: &Bounds<Pixels>| whole.union(one) == whole;
            let is_between = panel.order > below.order && panel.order <= above.order;
            is_between && holds(&above.bounds) && !holds(&below.bounds)
        })
    }
}

fn is_new(quad: &Quad, rest: &[Quad]) -> bool {
    let same = |one: &Quad| {
        let is_there = one.bounds == quad.bounds && one.content_mask == quad.content_mask;
        is_there && one.background == quad.background && one.border_color == quad.border_color
    };
    !rest.iter().any(same)
}

/// What of it is on the screen, as the window measures it.
fn seen(quad: &Quad) -> Bounds<Pixels> {
    let part = quad.bounds.intersect(&quad.content_mask.bounds);
    part.map(|one| px(one.0 / 2.))
}

/// Runs `rule` on every screen, and says all that is wrong at once.
fn on_every_screen(rule: fn(&mut Touched<'_>) -> Vec<String>) {
    let all = super::all();
    assert!(all.len() > 70, "there are fewer screens than there were");
    let left = Mutex::new(all);
    let look = || {
        let mut cx = headless();
        let mut wrong = Vec::new();
        loop {
            let next = left.lock().expect("nobody failed").pop();
            let Some(screen) = next else {
                return wrong;
            };
            let name = screen.0;
            let mut touched = Touched::new(&mut cx, screen);
            let found = rule(&mut touched);
            touched.with(|window, _| window.remove_window());
            wrong.extend(found.into_iter().map(|what| format!("{name}: {what}")));
        }
    };
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let all: Vec<_> = (0..4).map(|_| scope.spawn(look)).collect();
        let all = all.into_iter();
        all.flat_map(|one| one.join().expect("it was looked at"))
            .collect()
    });
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

fn said(one: &Bounds<Pixels>) -> String {
    let [x, y, w, h] = [one.left(), one.top(), one.size.width, one.size.height].map(f32::from);
    format!("{x:.1} {y:.1} {w:.1}×{h:.1}")
}

#[test]
fn nothing_that_lights_up_touches_what_is_beside_it() {
    on_every_screen(|screen| {
        let all = screen.lit();
        let quads = screen.quads();
        let mut wrong = Vec::new();
        for (at, one) in all.iter().enumerate() {
            for other in &all[at + 1..] {
                let (a, b) = (&one.bounds, &other.bounds);
                let is_inside = a.union(b) == *a || a.union(b) == *b;
                // The rows of a list are one below the other, with nothing between them.
                let is_stacked = a.left() == b.left() && a.right() == b.right();
                let across = a.left().max(b.left()) - a.right().min(b.right());
                let down = a.top().max(b.top()) - a.bottom().min(b.bottom());
                let is_beside = across.max(down) >= px(1.);
                // The next step and the arrow with the others are one control of the bar.
                let is_split = b.size == size(px(28.), px(51.)) && a.right() == b.left();
                // Windows has its caption buttons side by side, and so has every window on it.
                let is_caption = |one: &Bounds<Pixels>| one.size == size(px(46.), px(51.));
                let are_captions = cfg!(target_os = "windows") && is_caption(a) && is_caption(b);
                if !(is_inside
                    || is_stacked
                    || is_split
                    || are_captions
                    || is_beside
                    || one.is_apart(other, &quads))
                {
                    wrong.push(format!("{} and {}", said(a), said(b)));
                }
            }
        }
        wrong
    });
}

#[test]
fn no_ring_of_the_focus_is_cut() {
    on_every_screen(|screen| {
        let accent = Theme::new(&Palette::DRACULA).accent;
        let mut wrong = Vec::new();
        let rest = screen.quads();
        for at in 1..=40 {
            screen.with(|window, cx| {
                window.dispatch_keystroke(Keystroke::parse("tab").unwrap(), cx);
            });
            let now = screen.quads();
            // What only moved, because its list scrolled, has not got the edge. A box that is
            // ticked has it always. It is filled, and its edge is drawn with none of the fill.
            let is_ring = |quad: &&Quad| {
                let fill = [1., 0.].map(|much| accent.opacity(much).into());
                let is_filled = fill.contains(&quad.background);
                is_new(quad, &rest) && quad.border_color == accent && !is_filled
            };
            let new: Vec<_> = now.iter().filter(is_ring).collect();
            for quad in &new {
                // One with round corners is drawn in parts.
                let of_it = new.iter().filter(|one| one.bounds == quad.bounds);
                let part = of_it.map(|one| seen(one)).reduce(|a, b| a.union(&b));
                let whole = quad.bounds.map(|one| px(one.0 / 2.));
                let part = part.unwrap_or_default();
                let is_cut = (whole.size.width - part.size.width)
                    .max(whole.size.height - part.size.height)
                    > px(0.1);
                let line = format!("{} of {} after {at}", said(&part), said(&whole));
                if is_cut && !wrong.contains(&line) {
                    wrong.push(line);
                }
            }
        }
        wrong
    });
}
