//! The window over a made-up repository, for looking at a screen without Git.
//!
//! `cargo run -p hidegit-gpui --features fixtures --example window` opens it.
//! Adding `-- --shot <folder>` writes a picture of each state in each theme
//! instead.

use std::sync::Arc;

use gpui::{
    App, Bounds, Context, Entity, HeadlessAppContext, Render, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, point, prelude::*, px, size,
};
use hidegit_app::Hidegit;
use hidegit_app::i18n::Catalogue;
use hidegit_app::state::Operation;
use hidegit_core::ops::CancelToken;
use hidegit_core::ops::ProgressUpdate;
use hidegit_gpui::bar::Bar;
use hidegit_gpui::changes::Changes;
use hidegit_gpui::icons::Assets;
use hidegit_gpui::model::Model;
use hidegit_gpui::sample;
use hidegit_gpui::theme::{ActiveTheme, Palette, Theme};

struct Frame {
    bar: Entity<Bar>,
    changes: Entity<Changes>,
}

impl Frame {
    fn new(state: Hidegit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = cx.new(|cx| Model::fixed(state, cx));
        Self {
            bar: cx.new(|cx| Bar::new(model.clone(), cx)),
            changes: cx.new(|cx| Changes::new(model, window, cx)),
        }
    }
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().window)
            .child(self.bar.clone())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w(px(300.))
                    .bg(cx.theme().sidebar)
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(self.changes.clone()),
            )
    }
}

type Pose = fn(&mut Bar, &mut Window, &mut Context<Bar>);

/// Each state worth a picture: its name, the repository, and what is open.
fn states() -> Vec<(&'static str, Hidegit, Pose)> {
    let mut pushing = sample::repository();
    pushing.app.repos[0].pending = Some(Operation {
        id: 1,
        label: "Pushing to origin".to_owned(),
        cancel: CancelToken::new(),
        progress: Some(ProgressUpdate {
            phase: "Writing objects".to_owned(),
            done: 6,
            total: Some(10),
        }),
    });
    let mut portuguese = sample::changed();
    portuguese.app.text = Catalogue::for_locale("pt-BR");
    vec![
        ("branches", sample::repository(), |bar, window, cx| {
            bar.open_branches(0, window, cx);
        }),
        ("repositories", sample::repository(), |bar, window, cx| {
            bar.open_repositories(window, cx);
        }),
        ("sync", portuguese, |bar, window, cx| {
            bar.open_sync(window, cx);
        }),
        ("pushing", pushing, |_, _, _| {}),
        ("changes", sample::changed(), |_, _, _| {}),
    ]
}

fn shoot(folder: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(folder)?;
    for (theme, palette) in [
        ("dracula", &Palette::DRACULA),
        ("alucard", &Palette::ALUCARD),
    ] {
        for (name, state, pose) in states() {
            let mut cx = HeadlessAppContext::with_platform(
                gpui_platform::current_platform(true).text_system(),
                Arc::new(Assets),
                gpui_platform::current_headless_renderer,
            );
            cx.update(|cx| {
                hidegit_gpui::init(cx);
                cx.set_global(Theme::new(palette));
            });
            let window = cx.open_window(size(px(1100.), px(560.)), |window, cx| {
                cx.new(|cx| {
                    let frame = Frame::new(state, window, cx);
                    frame.bar.update(cx, |bar, cx| pose(bar, window, cx));
                    frame
                })
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("window-{name}-{theme}.png")))?;
        }
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--shot") {
        let folder = args.next().unwrap_or_else(|| ".".into());
        if let Err(error) = shoot(folder.as_ref()) {
            eprintln!("could not draw the window: {error}");
            std::process::exit(1);
        }
        return;
    }

    gpui_platform::application()
        .with_assets(Assets)
        .run(|cx: &mut App| {
            hidegit_gpui::init(cx);
            cx.set_global(Theme::new(&Palette::DRACULA));
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("hideGit".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(18.), px(19.))),
                    }),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Frame::new(sample::changed(), window, cx)),
            )
            .detach();
            cx.activate(true);
        });
}
