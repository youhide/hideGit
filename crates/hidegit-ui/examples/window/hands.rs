//! The window with somebody at it: the pointer over things, a key pressed, a menu open.
//! A screen that is right at rest can still light up over its neighbour.
//!
//! `--try <folder> <state> [setting …] [step …]`, and the steps are done in order:
//!
//! | | |
//! |---|---|
//! | `size=900x560` `theme=alucard` `lang=pt` `scale=1` | Before it opens. A picture is twice the size |
//! | `column=160` `long` | How wide the column is, and names that go on |
//! | `move=x,y` `press=x,y` `click=x,y` `right=x,y` | The pointer. `press` holds the button |
//! | `drag=x,y,x,y` `scroll=x,y,lines` | |
//! | `keys=tab,shift-tab,down` `type=text` | The keyboard |
//! | `wait=700` | Milliseconds, after which a tooltip is there |
//! | `shot=name` `shot=name,x,y,w,h` | A picture, or a part of it twice as large again |
//! | `sweep=name,x,y,w,h` | Moves over a part and says what lights up, and where |
//! | `tabs=name,20` | Says where the focus is after each press of Tab |

use std::path::Path;

use gpui::{
    AnyWindowHandle, HeadlessAppContext, InputEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, point,
    px,
};
use hidegit_app::Hidegit;
use hidegit_app::i18n::Catalogue;
use hidegit_app::layout::Layout;
use hidegit_app::state::DetailPane;
use image::{Rgba, RgbaImage, imageops};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// A part of a picture, in its own pixels: left, top, right, bottom.
type Part = (u32, u32, u32, u32);

pub struct Settings {
    pub size: (f32, f32),
    pub theme: String,
    scale: f32,
    column: Option<f32>,
    is_portuguese: bool,
    is_long: bool,
}

impl Settings {
    /// Takes the settings from the front of what was asked, and leaves the steps.
    pub fn take(asked: &mut Vec<String>) -> Fallible<Self> {
        let mut it = Self {
            size: (1040., 660.),
            theme: "dracula".to_owned(),
            scale: 2.,
            column: None,
            is_portuguese: false,
            is_long: false,
        };
        let mut steps = Vec::new();
        for one in asked.drain(..) {
            match one.split_once('=').unwrap_or((&one, "")) {
                ("size", size) => {
                    let (w, h) = size.split_once('x').ok_or("a size is 900x560")?;
                    it.size = (w.parse()?, h.parse()?);
                }
                ("theme", theme) => theme.clone_into(&mut it.theme),
                ("scale", scale) => it.scale = scale.parse()?,
                ("column", width) => it.column = Some(width.parse()?),
                ("lang", lang) => it.is_portuguese = lang.starts_with("pt"),
                ("long", _) => it.is_long = true,
                _ => steps.push(one),
            }
        }
        *asked = steps;
        Ok(it)
    }

    pub fn apply(&self, state: &mut Hidegit) {
        if self.is_portuguese {
            state.app.text = Catalogue::for_locale("pt-BR");
        }
        if let Some(width) = self.column {
            state.app.layout = Layout::restore(width, Layout::FILES);
        }
        if self.is_long {
            stretch(state);
        }
    }
}

/// Names as long as they are in a repository that nobody made up.
fn stretch(state: &mut Hidegit) {
    const BRANCH: &str = "feature/TICKET-1234-keep-the-lane-of-a-branch-that-was-merged-long-ago";
    let mut paths = Vec::new();
    for repo in &mut state.app.repos {
        let name = "a-service-with-a-name-that-says-everything-it-does";
        paths.push((repo.path.clone(), repo.path.with_file_name(name)));
        repo.path = repo.path.with_file_name(name);
        let short = match &repo.head {
            hidegit_core::model::Head::Branch { name, .. } => name.short.clone(),
            _ => continue,
        };
        let refs = &mut repo.refs;
        for one in refs.locals.iter_mut().chain(&mut refs.remotes) {
            if one.name.short == short {
                one.name.short = BRANCH.to_owned();
            } else {
                one.name.short += "-and-more-words-than-there-is-room-for-in-a-row";
            }
        }
        if let hidegit_core::model::Head::Branch { name, .. } = &mut repo.head {
            name.short = BRANCH.to_owned();
        }
        for commit in &mut repo.graph.commits {
            commit.summary += ", and say at length why it was done in this way and not another";
        }
        let longer = |path: &mut std::path::PathBuf| {
            let folder = "crates/a_folder_with_a_long_name/generated/for_the_platform";
            *path = Path::new(folder).join(path.as_path());
        };
        let status = &mut *repo.status;
        let changes = status.staged.iter_mut().chain(&mut status.unstaged);
        changes.for_each(|change| longer(&mut change.path));
        status.untracked.iter_mut().for_each(longer);
        if let DetailPane::Commit { diff, .. } = &mut repo.detail {
            diff.files
                .iter_mut()
                .for_each(|file| longer(&mut file.path));
        }
        for pull in &mut repo.prs.items {
            pull.title += " and do the same for every other place where it is wrong";
        }
    }
    for workspace in &mut state.app.workspaces {
        for (old, new) in &paths {
            if workspace.root.path == *old {
                workspace.root.path.clone_from(new);
            }
        }
    }
}

pub struct Hands<'a> {
    pub cx: &'a mut HeadlessAppContext,
    pub window: AnyWindowHandle,
    pub folder: &'a Path,
}

impl Hands<'_> {
    pub fn follow(&mut self, settings: &Settings, steps: &[String]) -> Fallible<()> {
        if settings.scale != 2. {
            let cx = &mut *self.cx;
            cx.simulate_window_scale_factor_change(self.window, settings.scale);
        }
        self.cx.run_until_parked();
        for step in steps {
            let (what, how) = step.split_once('=').unwrap_or((step, ""));
            let parts: Vec<&str> = how.split(',').collect();
            let numbers: Vec<f32> = parts.iter().filter_map(|one| one.parse().ok()).collect();
            let at = |from: usize| -> Fallible<Point<Pixels>> {
                match numbers[from.min(numbers.len())..] {
                    [x, y, ..] => Ok(point(px(x), px(y))),
                    _ => Err(format!("{step} needs a place").into()),
                }
            };
            match what {
                "move" => self.move_to(at(0)?),
                "press" => self.button(MouseButton::Left, at(0)?, false),
                "click" => self.button(MouseButton::Left, at(0)?, true),
                "right" => self.button(MouseButton::Right, at(0)?, true),
                "drag" => {
                    self.button(MouseButton::Left, at(0)?, false);
                    let (from, to) = (at(0)?, at(2)?);
                    for part in 1..=8 {
                        let position = from + (to - from) * (part as f32 / 8.);
                        self.send(MouseMoveEvent {
                            position,
                            pressed_button: Some(MouseButton::Left),
                            modifiers: Modifiers::default(),
                        });
                    }
                }
                "scroll" => {
                    let lines = numbers.get(2).copied().unwrap_or(3.);
                    self.send(ScrollEvent {
                        position: at(0)?,
                        delta: ScrollDelta::Lines(point(0., -lines)),
                        ..Default::default()
                    });
                }
                "keys" => {
                    for key in &parts {
                        self.key(keystroke(key)?);
                    }
                }
                "type" => {
                    for letter in how.chars() {
                        self.key(Keystroke {
                            modifiers: Modifiers::default(),
                            key: letter.to_string(),
                            key_char: Some(letter.to_string()),
                        });
                    }
                }
                "wait" => {
                    let time = std::time::Duration::from_millis(how.parse()?);
                    self.cx.advance_clock(time);
                    self.cx.run_until_parked();
                }
                "shot" => {
                    let picture = self.picture()?;
                    let picture = match numbers[..] {
                        [x, y, w, h] => {
                            let s = settings.scale;
                            let (w, h) = ((w * s) as u32, (h * s) as u32);
                            let (x, y) = ((x * s) as u32, (y * s) as u32);
                            let part = imageops::crop_imm(&picture, x, y, w, h).to_image();
                            let near = imageops::FilterType::Nearest;
                            imageops::resize(&part, w * 2, h * 2, near)
                        }
                        _ => picture,
                    };
                    picture.save(self.folder.join(format!("{}.png", parts[0])))?;
                }
                "sweep" => self.sweep(parts[0], &numbers, settings)?,
                "tabs" => {
                    let count = numbers.first().map_or(20, |count| *count as usize);
                    self.tabs(parts[0], count, settings.scale)?;
                }
                _ => return Err(format!("there is no step called {what}").into()),
            }
        }
        Ok(())
    }

    fn send(&mut self, event: impl InputEvent) {
        let event = event.to_platform_input();
        let sent = self.cx.update_window(self.window, |_, window, cx| {
            window.dispatch_event(event, cx);
        });
        sent.expect("the window is open");
        self.cx.run_until_parked();
    }

    fn key(&mut self, key: Keystroke) {
        let sent = self.cx.update_window(self.window, |_, window, cx| {
            window.dispatch_keystroke(key, cx);
        });
        sent.expect("the window is open");
        self.cx.run_until_parked();
    }

    fn move_to(&mut self, position: Point<Pixels>) {
        self.send(MouseMoveEvent {
            position,
            ..Default::default()
        });
    }

    fn button(&mut self, button: MouseButton, position: Point<Pixels>, lets_go: bool) {
        self.move_to(position);
        self.send(MouseDownEvent {
            button,
            position,
            click_count: 1,
            ..Default::default()
        });
        if lets_go {
            self.send(MouseUpEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            });
        }
    }

    fn picture(&mut self) -> Fallible<RgbaImage> {
        Ok(self.cx.capture_screenshot(self.window)?)
    }

    /// Everything that lights up in a part of the window, in a picture of it at rest with
    /// a frame around each, and as a list.
    fn sweep(&mut self, name: &str, part: &[f32], settings: &Settings) -> Fallible<()> {
        let (x, y, w, h) = match *part {
            [x, y, w, h, ..] => (x, y, w, h),
            _ => (0., 0., settings.size.0, settings.size.1),
        };
        let every = part.get(4).copied().unwrap_or(10.);
        self.move_to(point(px(-10.), px(-10.)));
        let rest = self.picture()?;
        let mut found: Vec<Part> = Vec::new();
        let mut down = y + every / 2.;
        while down < y + h {
            let mut across = x + every / 2.;
            while across < x + w {
                // What is under it is known, if it did not light up over something else.
                let here = (across * settings.scale, down * settings.scale);
                let is_known = |one: &Part| {
                    let (l, t, r, b) = *one;
                    let wide = here.0 >= l as f32 && here.0 < r as f32;
                    wide && here.1 >= t as f32 && here.1 < b as f32
                };
                if found.iter().any(is_known) {
                    across += every;
                    continue;
                }
                self.move_to(point(px(across), px(down)));
                let now = self.picture()?;
                if let Some(lit) = difference(&rest, &now)
                    && !found.contains(&lit)
                {
                    found.push(lit);
                }
                across += every;
            }
            down += every;
        }
        found.sort_by_key(|(l, t, ..)| (*t, *l));
        let mut picture = rest;
        println!("{name}: what lights up, as x y width height");
        for one in &found {
            println!("  {}", said(*one, settings.scale));
            frame(&mut picture, *one, Rgba([255, 0, 200, 255]));
        }
        picture.save(self.folder.join(format!("{name}.png")))?;
        Ok(())
    }

    /// Where the focus goes, with a frame around what changed at each press of Tab.
    fn tabs(&mut self, name: &str, count: usize, scale: f32) -> Fallible<()> {
        let rest = self.picture()?;
        let mut picture = rest.clone();
        println!("{name}: where the focus is, as x y width height");
        for at in 1..=count {
            self.key(keystroke("tab")?);
            let now = self.picture()?;
            match difference(&rest, &now) {
                Some(part) => {
                    println!("  {at}: {}", said(part, scale));
                    frame(&mut picture, part, Rgba([0, 230, 255, 255]));
                }
                None => println!("  {at}: nothing shows it"),
            }
        }
        picture.save(self.folder.join(format!("{name}.png")))?;
        Ok(())
    }
}

fn keystroke(key: &str) -> Fallible<Keystroke> {
    // GPUI takes only what lives as long as the program, which this does.
    Keystroke::parse(key.to_owned().leak())
        .map_err(|_| format!("there is no key called {key}").into())
}

/// The smallest part that holds all that is not the same.
fn difference(a: &RgbaImage, b: &RgbaImage) -> Option<Part> {
    let mut part: Option<Part> = None;
    let width = a.width() as usize * 4;
    let rows = a.as_raw().chunks(width).zip(b.as_raw().chunks(width));
    for (y, (one, other)) in rows.enumerate().filter(|(_, (one, other))| one != other) {
        let pixels = one.chunks(4).zip(other.chunks(4)).enumerate();
        for (x, _) in pixels.filter(|(_, (one, other))| one != other) {
            let (x, y) = (x as u32, y as u32);
            let (l, t, r, b) = part.unwrap_or((x, y, x + 1, y + 1));
            part = Some((l.min(x), t.min(y), r.max(x + 1), b.max(y + 1)));
        }
    }
    part
}

/// A part as the window measures it: left, top, width, height.
fn said((l, t, r, b): Part, scale: f32) -> String {
    let [l, t, w, h] = [l, t, r - l, b - t].map(|one| one as f32 / scale);
    format!("{l} {t} {w} {h}")
}

fn frame(picture: &mut RgbaImage, (l, t, r, b): Part, color: Rgba<u8>) {
    for x in l..r {
        picture.put_pixel(x, t, color);
        picture.put_pixel(x, b - 1, color);
    }
    for y in t..b {
        picture.put_pixel(l, y, color);
        picture.put_pixel(r - 1, y, color);
    }
}
