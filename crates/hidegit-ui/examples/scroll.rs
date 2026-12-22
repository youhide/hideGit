//! How long a frame takes while a long history scrolls.
//!
//! `cargo run --release -p hidegit-ui --features fixtures --example scroll`
//! opens the window over 100,000 commits, scrolls each form of the history from
//! end to end, prints the numbers and closes. Another count can follow `--`, and
//! after it `distinct`, for a history in which no two summaries are the same: the
//! sample has eight of them, and GPUI keeps the text it has shaped while it is on
//! screen.
//!
//! Two are printed. *Work* is what hideGit and GPUI do to describe a frame, and
//! says how much room is left. *Between frames* is what somebody sees: it cannot
//! be shorter than the screen's own interval, and one that is much longer is a
//! frame that was missed. The window has to have the focus for that: without it,
//! GPUI draws no more than 30 frames a second.

use std::time::{Duration, Instant};

use gpui::{App, Bounds, Entity, Window, WindowBounds, WindowOptions, prelude::*, px, size};
use hidegit_app::message::{LayoutMessage, Message, RepoMessage};
use hidegit_ui::icons::Assets;
use hidegit_ui::model::Model;
use hidegit_ui::sample;
use hidegit_ui::shell::Shell;
use hidegit_ui::theme::{Palette, Theme};

const FRAMES: usize = 600;
/// Drawn before counting starts, while the window opens and shaders compile.
const SETTLE: usize = 60;
const BUDGET: Duration = Duration::from_micros(16_667);

/// What a pass over the history measures. Not both at once: timing the work means
/// doing it a second time, which the interval would then include.
#[derive(Clone, Copy, Debug)]
enum Measure {
    Interval,
    Work,
}

const PASSES: [(bool, Measure); 4] = [
    (false, Measure::Interval),
    (false, Measure::Work),
    (true, Measure::Interval),
    (true, Measure::Work),
];

struct Run {
    model: Entity<Model>,
    pass: usize,
    frame: usize,
    last: Option<Instant>,
    times: Vec<Duration>,
}

impl Run {
    fn send(&self, message: Message, window: &mut Window, cx: &mut App) {
        self.model
            .update(cx, |model, cx| model.send(message, window, cx));
    }

    fn step(mut self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        let last = self.last.replace(now);
        if self.frame == SETTLE + FRAMES {
            let (wide, measure) = PASSES[self.pass];
            let form = if wide { "wide" } else { "column" };
            let what = match measure {
                Measure::Interval => "between frames",
                Measure::Work => "work",
            };
            let times = std::mem::take(&mut self.times);
            println!("{form:<7} {what:<15} {}", summary(times));
            if matches!(measure, Measure::Interval) && !window.is_window_active() {
                println!("        the window has no focus, and gets half of its frames");
            }
            self.pass += 1;
            self.frame = 0;
        }
        let Some(&(wide, measure)) = PASSES.get(self.pass) else {
            return cx.quit();
        };
        if self.frame == 0 {
            let form = LayoutMessage::HistoryWidened(wide);
            self.send(Message::Layout(form), window, cx);
        }

        // From one end to the other, so every frame has rows nobody has measured
        // yet, and never stopping at the edge of a row.
        let far = self.frame as f32 / (SETTLE + FRAMES) as f32;
        let to = RepoMessage::GraphScrolledTo(far);
        self.send(Message::Repo(0, to), window, cx);
        let by = RepoMessage::GraphScrolled(0.11 * (self.frame % 9) as f32);
        self.send(Message::Repo(0, by), window, cx);

        let counts = self.frame > SETTLE;
        match measure {
            Measure::Interval => {
                if let Some(last) = last.filter(|_| counts) {
                    self.times.push(now - last);
                }
            }
            Measure::Work => {
                let started = Instant::now();
                window.draw(cx).clear(cx);
                if counts {
                    self.times.push(started.elapsed());
                }
            }
        }
        self.frame += 1;
        window.refresh();
        window.on_next_frame(move |window, cx| self.step(window, cx));
    }
}

fn summary(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let at = |share: f64| {
        let last = times.len().saturating_sub(1);
        times
            .get((last as f64 * share) as usize)
            .copied()
            .unwrap_or_default()
    };
    // Half as long again as a 60 Hz frame: a missed one, and not a late one.
    let missed = times.iter().filter(|&&time| time > BUDGET * 3 / 2).count();
    format!(
        "median {:>6.2} ms   95% {:>6.2} ms   worst {:>6.2} ms   over 25 ms: {missed}",
        at(0.5).as_secs_f64() * 1e3,
        at(0.95).as_secs_f64() * 1e3,
        at(1.0).as_secs_f64() * 1e3,
    )
}

fn main() {
    let commits = std::env::args().nth(1).and_then(|count| count.parse().ok());
    let commits = commits.unwrap_or(100_000);
    let distinct = std::env::args().nth(2).is_some_and(|arg| arg == "distinct");
    let which = if distinct { ", none alike" } else { "" };
    println!("{commits} commits{which}, {FRAMES} frames a line");
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            hidegit_ui::init(cx);
            cx.set_global(Theme::new(&Palette::DRACULA));
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            cx.open_window(options, move |window, cx| {
                let mut state = sample::history(commits);
                if distinct {
                    let commits = &mut state.app.repos[0].graph.commits;
                    for (at, commit) in commits.iter_mut().enumerate() {
                        commit.summary = format!("{at} {}", commit.summary);
                    }
                }
                let model = cx.new(|cx| Model::fixed(state, cx));
                let run = Run {
                    model: model.clone(),
                    pass: 0,
                    frame: 0,
                    last: None,
                    times: Vec::new(),
                };
                window.on_next_frame(move |window, cx| run.step(window, cx));
                cx.new(|cx| Shell::new(model, window, cx))
            })
            .detach();
            cx.activate(true);
        });
}
