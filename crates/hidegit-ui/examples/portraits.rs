//! The pictures the README and the site show: the application itself, running
//! over a real repository, drawn into files instead of a window.
//!
//! `scripts/pictures.sh` prepares the repositories and runs this. It takes the
//! folder they are in and the folder for the pictures.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, Entity, HeadlessAppContext, Window, prelude::*, px, size};
use hidegit_app::keymap::Keymap;
use hidegit_app::message::LayoutMessage;
use hidegit_app::state::{DetailPane, OpenRepo, Section, Selection, StagingRow};
use hidegit_app::theme::Custom;
use hidegit_app::workspaces::tasks::TaskMessage;
use hidegit_app::{Hidegit, Message, RepoMessage, i18n::Catalogue};
use hidegit_core::conflict::Resolution;
use hidegit_core::ops::RebaseAction;
use hidegit_ui::bar::Bar;
use hidegit_ui::icons::Assets;
use hidegit_ui::model::Model;
use hidegit_ui::shell::Shell;
use hidegit_ui::theme::{Palette, Theme};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{DynamicImage, RgbaImage};

/// What `config.toml` calls the dark theme.
const DARK: &str = "hidegit-dark";

/// The window's own buttons, which the system draws and a picture made off screen
/// does not have: where the application asks for them, from the left.
const BUTTONS: [[u8; 3]; 3] = [[0xff, 0x5f, 0x57], [0xfe, 0xbc, 0x2e], [0x28, 0xc8, 0x40]];

fn add_buttons(picture: &mut RgbaImage) {
    for (at, colour) in (0_u8..).zip(BUTTONS) {
        let (x, y) = (50. + 40. * f32::from(at), 52.);
        for (left, top, pixel) in picture
            .enumerate_pixels_mut()
            .filter(|(_, top, _)| *top < 80)
        {
            #[expect(clippy::cast_precision_loss, reason = "a picture is not that large")]
            let away = (left as f32 + 0.5 - x).hypot(top as f32 + 0.5 - y);
            let inside = (12.5 - away).clamp(0., 1.);
            for (under, over) in pixel.0.iter_mut().zip(colour) {
                let mixed = f32::from(*under) * (1. - inside) + f32::from(over) * inside;
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "0 to 255"
                )]
                {
                    *under = mixed.round() as u8;
                }
            }
        }
    }
}

type Failure = Box<dyn std::error::Error>;

struct Portrait {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    model: Entity<Model>,
}

impl Portrait {
    /// Opens the repository at `path`, and waits until it is on screen.
    fn open(path: PathBuf, theme: &str, palette: &Palette) -> Result<Self, Failure> {
        Self::open_all(vec![path], theme, palette)
    }

    /// Opens all of `paths`, with the last of them on screen.
    fn open_all(paths: Vec<PathBuf>, theme: &str, palette: &Palette) -> Result<Self, Failure> {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_platform::current_headless_renderer,
        );
        cx.allow_parking();
        cx.update(|cx| {
            hidegit_ui::init(cx);
            cx.set_global(Theme::new(palette));
        });

        let mut model = None;
        let window = cx.open_window(size(px(1040.), px(660.)), |window, cx| {
            let (state, task) = Hidegit::new(
                paths,
                Vec::new(),
                hidegit_forge::AlertPrefs::default(),
                theme,
                Custom::default(),
                Keymap::default(),
                Catalogue::for_locale("en"),
            );
            let live = cx.new(|cx| Model::new(state, task, window, cx).expect("tokio starts"));
            model = Some(live.clone());
            cx.new(|cx| Shell::new(live, window, cx))
        })?;
        let shell = window.root(&mut cx)?;
        let mut portrait = Self {
            cx,
            window: window.into(),
            shell,
            model: model.expect("set as the window opened"),
        };
        portrait.until("the repository", |repo| {
            !repo.graph.commits.is_empty() && !matches!(repo.detail, DetailPane::Loading)
        })?;
        Ok(portrait)
    }

    fn repo<T>(&mut self, read: impl FnOnce(Option<&OpenRepo>) -> T) -> T {
        let model = self.model.clone();
        self.cx
            .update(|cx| read(model.read(cx).state().app.active_repo()))
    }

    /// Waits for what happens on tokio's threads.
    fn until(&mut self, what: &str, is_so: impl Fn(&OpenRepo) -> bool) -> Result<(), Failure> {
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            self.cx.run_until_parked();
            if self.repo(|repo| repo.is_some_and(&is_so)) {
                return Ok(());
            }
            if Instant::now() > give_up {
                return Err(format!("never happened: {what}").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn whole_workspace(&mut self, count: usize) -> Result<(), Failure> {
        self.whole_workspaces(&[count])
    }

    /// Waits until each of so many repositories of each workspace was read.
    fn whole_workspaces(&mut self, counts: &[usize]) -> Result<(), Failure> {
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            self.cx.run_until_parked();
            let model = self.model.clone();
            let read: Vec<usize> = self.cx.update(|cx| {
                let all = model.read(cx).state().app.workspaces.iter();
                all.map(|one| {
                    let members = one.members.iter();
                    members.filter(|one| one.summary.is_some()).count()
                })
                .collect()
            });
            if read == counts {
                return Ok(());
            }
            if Instant::now() > give_up {
                return Err(format!("only {read:?} repositories were read").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn send(&mut self, message: Message) -> Result<(), Failure> {
        let model = self.model.clone();
        self.cx.update_window(self.window, |_, window, cx| {
            model.update(cx, |model, cx| model.send(message, window, cx));
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    fn ask(&mut self, message: RepoMessage) -> Result<(), Failure> {
        self.send(Message::Repo(0, message))
    }

    fn bar(
        &mut self,
        pose: impl FnOnce(&mut Bar, &mut Window, &mut gpui::Context<Bar>),
    ) -> Result<(), Failure> {
        let shell = self.shell.clone();
        self.cx.update_window(self.window, |_, window, cx| {
            let bar = shell.read(cx).bar().clone();
            bar.update(cx, |bar, cx| pose(bar, window, cx));
        })?;
        Ok(())
    }

    fn picture(&mut self) -> Result<RgbaImage, Failure> {
        // What is still on its way, such as a file's colours.
        for _ in 0..30 {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut picture = self.cx.capture_screenshot(self.window)?;
        add_buttons(&mut picture);
        Ok(picture)
    }

    /// Shows the unstaged file whose path ends in `name`.
    fn change(&mut self, name: &str) -> Result<(), Failure> {
        let ends = |repo: &OpenRepo| {
            let mut files = repo.status.unstaged.iter();
            files.position(|file| file.path.ends_with(name))
        };
        self.until(name, |repo| ends(repo).is_some())?;
        let index = self.repo(|repo| repo.and_then(ends)).unwrap_or_default();
        let section = Section::Unstaged;
        self.ask(RepoMessage::StagingRowSelected(StagingRow {
            section,
            index,
        }))
    }

    /// Shows the commit whose summary starts with `summary`.
    fn commit(&mut self, summary: &str) -> Result<(), Failure> {
        let id = self.repo(|repo| {
            let mut commits = repo?.graph.commits.iter();
            commits
                .find(|c| c.summary.starts_with(summary))
                .map(|c| c.id)
        });
        let id = id.ok_or_else(|| format!("no commit called {summary}"))?;
        self.ask(RepoMessage::Selected(Selection::Commit(id)))?;
        self.until(summary, |repo| {
            matches!(repo.detail, DetailPane::Commit { .. })
        })
    }
}

/// Saves `picture` as small as a PNG gets: whoever opens the site downloads it. A
/// window has nothing behind it, so there is no transparency to keep.
fn save(picture: &RgbaImage, to: &Path) -> Result<(), Failure> {
    let file = BufWriter::new(File::create(to)?);
    let encoder = PngEncoder::new_with_quality(file, CompressionType::Best, FilterType::Adaptive);
    DynamicImage::from(picture.clone())
        .to_rgb8()
        .write_with_encoder(encoder)?;
    Ok(())
}

/// Saves the part of `picture` that starts at `x` and `y` and is `width` wide, in the
/// shape the site's cards have.
fn card(picture: &RgbaImage, (x, y, width): (u32, u32, u32), to: &Path) -> Result<(), Failure> {
    let part = image::imageops::crop_imm(picture, x, y, width, width * 10 / 19);
    save(&part.to_image(), to)
}

fn draw(from: &Path, to: &Path) -> Result<(), Failure> {
    let working = from.join("working/hideGit");
    for (name, theme, palette) in [
        ("window", DARK, &Palette::DRACULA),
        ("window-light", "hidegit-light", &Palette::ALUCARD),
    ] {
        let mut portrait = Portrait::open(working.clone(), theme, palette)?;
        portrait.change("components.rs")?;
        // One file waits for the next commit, and so does the first of the changes here.
        let waits = vec!["crates/hidegit-ui/src/diff.rs".into()];
        portrait.ask(RepoMessage::Ticked(waits, false))?;
        let first = (0..40).map(|line| (0, line)).collect();
        portrait.ask(RepoMessage::LinesPicked(first, false))?;
        portrait.ask(RepoMessage::SubjectChanged(
            "Keep tooltips off open menus".to_owned(),
        ))?;
        let picture = portrait.picture()?;
        save(&picture, &to.join(format!("{name}.png")))?;
        if name == "window" {
            card(&picture, (602, 104, 1_478), &to.join("lines.png"))?;
        }
    }

    let mut portrait = Portrait::open(working, DARK, &Palette::DRACULA)?;
    portrait.commit("fix: say how many files")?;
    save(&portrait.picture()?, &to.join("history.png"))?;
    portrait.send(Message::Layout(LayoutMessage::HistoryWidened(true)))?;
    card(&portrait.picture()?, (0, 270, 1_520), &to.join("graph.png"))?;
    portrait.send(Message::Layout(LayoutMessage::HistoryWidened(false)))?;
    portrait.bar(|bar, window, cx| bar.open_branches(0, window, cx))?;
    save(&portrait.picture()?, &to.join("branches.png"))?;
    portrait.send(Message::PaletteRequested)?;
    save(&portrait.picture()?, &to.join("palette.png"))?;

    let mut portrait = Portrait::open(from.join("conflict/hideGit"), DARK, &Palette::DRACULA)?;
    portrait.until("the conflict", |repo| !repo.status.conflicted.is_empty())?;
    portrait.ask(RepoMessage::StagingRowSelected(StagingRow {
        section: Section::Conflicted,
        index: 0,
    }))?;
    portrait.until("the resolver", |repo| repo.resolver.is_some())?;
    portrait.ask(RepoMessage::ConflictResolved(0, Resolution::Theirs))?;
    card(
        &portrait.picture()?,
        (602, 186, 1_478),
        &to.join("resolver.png"),
    )?;

    let mut portrait = Portrait::open(from.join("rebase/hideGit"), DARK, &Palette::DRACULA)?;
    portrait.ask(RepoMessage::RebasePlanRequested("main".to_owned()))?;
    portrait.until("the plan", |repo| repo.plan.is_some())?;
    portrait.ask(RepoMessage::PlanActionChosen(2, RebaseAction::Squash))?;
    portrait.ask(RepoMessage::PlanActionChosen(3, RebaseAction::Reword))?;
    card(
        &portrait.picture()?,
        (282, 62, 1_516),
        &to.join("rebase.png"),
    )?;

    let mut portrait = Portrait::open(from.join("product"), DARK, &Palette::DRACULA)?;
    portrait.whole_workspace(5)?;
    portrait.send(TaskMessage::SubjectChanged("Sign in with a passkey".to_owned()).into())?;
    save(&portrait.picture()?, &to.join("workspace.png"))?;

    let all = ["games", "notes", "product"].map(|name| from.join(name));
    let mut portrait = Portrait::open_all(all.into(), DARK, &Palette::DRACULA)?;
    portrait.whole_workspaces(&[2, 5])?;
    portrait.bar(|bar, window, cx| bar.open_repositories(window, cx))?;
    save(&portrait.picture()?, &to.join("repositories.png"))
}

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(from), Some(to)) = (args.next(), args.next()) else {
        eprintln!("usage: portraits <repositories> <pictures>");
        std::process::exit(2);
    };
    if let Err(error) = draw(&from, &to) {
        eprintln!("could not draw them: {error}");
        std::process::exit(1);
    }
}
