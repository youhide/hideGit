//! The window over a made-up repository, for looking at a screen without Git.
//!
//! `cargo run -p hidegit-ui --features fixtures --example window` opens it.
//! Adding `-- --shot <folder>` writes a picture of each state in each theme
//! instead, or only of the states named after the folder, such as `history`.
//! `--try` draws one with the pointer and the keyboard at it, see `hands.rs`.

mod hands;

use std::ffi::OsString;
use std::fmt::Display;
use std::sync::Arc;

use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, HeadlessAppContext, TitlebarOptions, Window,
    WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use hidegit_app::Hidegit;
use hidegit_app::asking::Asking;
use hidegit_app::conflicts::{OnDisk, Version};
use hidegit_app::i18n::Catalogue;
use hidegit_app::keymap::Keymap;
use hidegit_app::message::{Message, RepoMessage, UiError};
use hidegit_app::state::{
    DetailPane, DiffMode, Offer, Operation, PrState, Prompt, PromptField, PromptKind, Selection,
    Toast,
};
use hidegit_core::ask::{Question, Wanted};
use hidegit_core::conflict::Resolution;
use hidegit_core::model::{ConflictKind, RepoState, Submodule, Worktree};
use hidegit_core::ops::CancelToken;
use hidegit_core::ops::ProgressUpdate;
use hidegit_core::ops::RebaseAction;
use hidegit_core::ops::{SearchField, SearchHit};
use hidegit_core::{AuthError, AuthProblem, GitError, SigningError, SigningProblem};
use hidegit_forge::DeviceCode;
use hidegit_ui::about::{self, About};
use hidegit_ui::bar::Bar;
use hidegit_ui::icons::Assets;
use hidegit_ui::keys;
use hidegit_ui::layers::settings::Settings;
use hidegit_ui::model::Model;
use hidegit_ui::sample;
use hidegit_ui::shell::Shell;
use hidegit_ui::theme::{Palette, Theme};

fn shell(state: Hidegit, window: &mut Window, cx: &mut App) -> Entity<Shell> {
    let model = cx.new(|cx| Model::fixed(state, cx));
    cx.new(|cx| Shell::new(model, window, cx))
}

fn headless(palette: &Palette) -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        hidegit_ui::init(cx);
        cx.set_global(Theme::new(palette));
    });
    cx
}

fn shoot(folder: &std::path::Path, only: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(folder)?;
    let wanted = |name: &str| only.is_empty() || only.iter().any(|one| one == name);
    for (theme, palette) in [
        ("dracula", &Palette::DRACULA),
        ("alucard", &Palette::ALUCARD),
    ] {
        for (name, state, pose) in screens::all() {
            if !wanted(name) {
                continue;
            }
            let mut cx = headless(palette);
            let window = cx.open_window(size(px(1100.), px(560.)), |window, cx| {
                let shell = shell(state, window, cx);
                let bar = shell.read(cx).bar().clone();
                bar.update(cx, |bar, cx| pose(bar, window, cx));
                shell
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("window-{name}-{theme}.png")))?;
        }
        for (section, name) in ["appearance", "tools", "window", "alerts", "diagnostics"]
            .into_iter()
            .enumerate()
        {
            if !wanted(name) {
                continue;
            }
            let mut cx = headless(palette);
            let window = cx.open_window(size(px(760.), px(560.)), |window, cx| {
                let mut state = sample::changed();
                state.app.alerts.quiet_hours.enabled = true;
                let model = cx.new(|cx| Model::fixed(state, cx));
                cx.new(|cx| {
                    let mut settings = Settings::new(model, window, cx);
                    settings.show(section, cx);
                    settings
                })
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("settings-{name}-{theme}.png")))?;
        }
        for (name, state) in [
            ("about", sample::changed()),
            ("about-pt", screens::in_portuguese(sample::changed())),
        ] {
            if !wanted(name) {
                continue;
            }
            let mut cx = headless(palette);
            let (width, height) = about::SIZE;
            let window = cx.open_window(size(px(width), px(height)), |window, cx| {
                let model = cx.new(|cx| Model::fixed(state, cx));
                let licences = Some("LICENSES.txt".to_owned());
                cx.new(|cx| About::new(model, licences, window, cx))
            })?;
            cx.run_until_parked();
            cx.capture_screenshot(window.into())?
                .save(folder.join(format!("window-{name}-{theme}.png")))?;
        }
    }
    Ok(())
}

/// One state in one theme, with the steps of `hands.rs`.
fn touch(asked: impl Iterator<Item = String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut asked: Vec<String> = asked.collect();
    if asked.len() < 2 {
        let names: Vec<_> = screens::all().into_iter().map(|(name, ..)| name).collect();
        println!("{}\nsettings-0 … settings-4\nabout", names.join("\n"));
        return Ok(());
    }
    let (folder, name) = (asked.remove(0), asked.remove(0));
    std::fs::create_dir_all(&folder)?;
    let settings = hands::Settings::take(&mut asked)?;
    let palette = match settings.theme.as_str() {
        "alucard" => &Palette::ALUCARD,
        _ => &Palette::DRACULA,
    };
    let mut cx = headless(palette);
    cx.update(|cx| keys::bind(&Keymap::default(), cx));
    let (width, height) = settings.size;
    let size = size(px(width), px(height));
    let window: AnyWindowHandle = if let Some(section) = name.strip_prefix("settings-") {
        let section = section.parse()?;
        let mut state = sample::changed();
        state.app.alerts.quiet_hours.enabled = true;
        settings.apply(&mut state);
        let open = cx.open_window(size, |window, cx| {
            let model = cx.new(|cx| Model::fixed(state, cx));
            cx.new(|cx| {
                let mut settings = Settings::new(model, window, cx);
                settings.show(section, cx);
                settings
            })
        });
        open?.into()
    } else if name == "about" {
        let mut state = sample::changed();
        settings.apply(&mut state);
        let open = cx.open_window(size, |window, cx| {
            let model = cx.new(|cx| Model::fixed(state, cx));
            let licences = Some("LICENSES.txt".to_owned());
            cx.new(|cx| About::new(model, licences, window, cx))
        });
        open?.into()
    } else {
        let mut all = screens::all().into_iter();
        let found = all.find(|(one, ..)| *one == name);
        let (_, mut state, pose) = found.ok_or("there is no such state")?;
        settings.apply(&mut state);
        let open = cx.open_window(size, |window, cx| {
            let shell = shell(state, window, cx);
            let bar = shell.read(cx).bar().clone();
            bar.update(cx, |bar, cx| pose(bar, window, cx));
            shell
        });
        open?.into()
    };
    let mut hands = hands::Hands {
        cx: &mut cx,
        window,
        folder: folder.as_ref(),
    };
    hands.follow(&settings, &asked)
}

fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|arg| arg == "--try").is_some() {
        let asked = args.map(|arg| arg.to_string_lossy().into_owned());
        if let Err(error) = touch(asked) {
            eprintln!("could not try it: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.next().is_some_and(|arg| arg == "--shot") {
        let folder = args.next().unwrap_or_else(|| ".".into());
        if let Err(error) = shoot(folder.as_ref(), &args.collect::<Vec<_>>()) {
            eprintln!("could not draw the window: {error}");
            std::process::exit(1);
        }
        return;
    }

    gpui_platform::application()
        .with_assets(Assets)
        .run(|cx: &mut App| {
            hidegit_ui::init(cx);
            cx.set_reduce_motion(false);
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
                |window, cx| shell(sample::changed(), window, cx),
            )
            .detach();
            cx.activate(true);
        });
}
