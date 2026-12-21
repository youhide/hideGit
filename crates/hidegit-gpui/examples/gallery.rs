//! Every token, icon and control in one window, in both built-in themes.
//!
//! `cargo run -p hidegit-gpui --example gallery` opens it. Adding
//! `-- --shot <folder>` writes a picture of it in each theme instead, without
//! opening a window, for reviewing a change to a control.

use std::sync::Arc;

use gpui::{
    App, Bounds, Context, DismissEvent, Entity, Focusable as _, HeadlessAppContext, KeyBinding,
    Menu as AppMenu, MenuItem as AppItem, MouseButton, MouseDownEvent, Pixels, Point, Render,
    SharedString, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div,
    point, prelude::*, px, size,
};
use hidegit_gpui::components::{
    Badge, Button, Checkbox, Checked, IconButton, KeyChip, Notice, Segmented, Stepper, Toggle,
    Tone, caption,
};
use hidegit_gpui::icons::{Assets, Icon, icon};
use hidegit_gpui::menu::{Menu, MenuItem};
use hidegit_gpui::text_field::TextField;
use hidegit_gpui::theme::{ActiveTheme, Palette, Theme};

actions!(gallery, [Quit, NextControl, PreviousControl]);

struct Gallery {
    summary: Entity<TextField>,
    description: Entity<TextField>,
    theme: usize,
    alerts: bool,
    staged: Checked,
    size: i32,
    menu: Option<(Entity<Menu>, Subscription)>,
    said: SharedString,
}

impl Gallery {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            summary: cx.new(|cx| TextField::new("Summary", window, cx)),
            description: cx.new(|cx| TextField::new("Description", window, cx).multiline()),
            theme: 0,
            alerts: true,
            staged: Checked::Partly,
            size: 14,
            menu: None,
            said: "Right-click anywhere for a menu".into(),
        }
    }

    fn say(&mut self, what: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = what.into();
        cx.notify();
    }

    fn open_menu(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu_at(event.position, window, cx);
    }

    fn open_menu_at(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let gallery = cx.entity();
        let says = |what: &'static str| {
            let gallery = gallery.clone();
            move |_: &mut Window, cx: &mut App| gallery.update(cx, |this, cx| this.say(what, cx))
        };
        let menu = cx.new(|cx| {
            Menu::new(cx)
                .at(at)
                .item(MenuItem::new("Switch to branch", says("Switch")).icon(Icon::Branch))
                .item(
                    MenuItem::new("Copy hash", says("Copy"))
                        .icon(Icon::Copy)
                        .keys("⌘C"),
                )
                .item(
                    MenuItem::new("Merge into main", |_, _| {})
                        .icon(Icon::Merge)
                        .disabled(true),
                )
                .separator()
                .item(
                    MenuItem::new("Delete branch…", says("Delete"))
                        .icon(Icon::Trash)
                        .danger(),
                )
        });
        menu.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, closed));
        cx.notify();
    }
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let this = cx.entity();
        let row = || div().flex().flex_wrap().items_center().gap_3();
        let group =
            |name: &'static str, cx: &App| div().flex().flex_col().gap_2().child(caption(name, cx));

        let swatches = [
            ("window", theme.window),
            ("sidebar", theme.sidebar),
            ("card", theme.card),
            ("bar", theme.bar),
            ("hover", theme.hover),
            ("border", theme.border),
            ("divider", theme.divider),
            ("faint", theme.faint),
            ("muted", theme.muted),
            ("text", theme.text),
            ("accent", theme.accent),
            ("danger", theme.danger),
            ("success", theme.success),
            ("warning", theme.warning),
            ("selection", theme.selection),
            ("added", theme.added),
            ("removed", theme.removed),
        ];

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_color(theme.text)
            .text_sm()
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousControl, window, cx| window.focus_prev(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_menu))
            .child(
                div()
                    .h(px(34.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.bar)
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted)
                    .child("hideGit components"),
            )
            .child(
                div()
                    .id("content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .p_5()
                    .child(
                        row()
                            .child(Segmented::new(
                                "theme",
                                ["Dracula", "Alucard"],
                                self.theme,
                                {
                                    let this = this.clone();
                                    move |chosen, _, cx| {
                                        cx.set_global(Theme::new(
                                            [&Palette::DRACULA, &Palette::ALUCARD][chosen],
                                        ));
                                        this.update(cx, |this, cx| {
                                            this.theme = chosen;
                                            cx.notify();
                                        });
                                    }
                                },
                            ))
                            .child(div().text_color(theme.muted).child(self.said.clone())),
                    )
                    .child(group("Colours", cx).child(row().children(swatches.map(
                        |(name, color)| {
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted)
                                .child(
                                    div()
                                        .size(px(36.))
                                        .rounded_md()
                                        .border_1()
                                        .border_color(theme.divider)
                                        .bg(color),
                                )
                                .child(name)
                        },
                    ))))
                    .child(
                        group("Graph lanes", cx).child(
                            row().children(
                                theme
                                    .lanes
                                    .map(|lane| div().w(px(56.)).h(px(4.)).rounded_full().bg(lane)),
                            ),
                        ),
                    )
                    .child(
                        group("Buttons", cx).child(
                            row()
                                .child(
                                    Button::new("commit", "Commit to main").primary().on_click(
                                        cx.listener(|this, _, _, cx| this.say("Commit", cx)),
                                    ),
                                )
                                .child(
                                    Button::new("fetch", "Fetch").icon(Icon::Refresh).on_click(
                                        cx.listener(|this, _, _, cx| this.say("Fetch", cx)),
                                    ),
                                )
                                .child(Button::new("discard", "Discard").danger().on_click(
                                    cx.listener(|this, _, _, cx| this.say("Discard", cx)),
                                ))
                                .child(Button::new("skip", "Not now").quiet())
                                .child(Button::new("off", "Disabled").disabled(true))
                                .child(IconButton::new("more", Icon::More, "More actions")),
                        ),
                    )
                    .child(
                        group("Controls", cx).child(
                            row()
                                .child(Toggle::new("alerts", "Alerts", self.alerts, {
                                    let this = this.clone();
                                    move |on, _, cx| {
                                        this.update(cx, |this, cx| {
                                            this.alerts = on;
                                            cx.notify();
                                        });
                                    }
                                }))
                                .child(Checkbox::new("file", "Stage file", self.staged, {
                                    let this = this.clone();
                                    move |on, _, cx| {
                                        this.update(cx, |this, cx| {
                                            this.staged =
                                                if on { Checked::Yes } else { Checked::No };
                                            cx.notify();
                                        });
                                    }
                                }))
                                .child(Checkbox::new("no", "Off", Checked::No, |_, _, _| {}))
                                .child(Stepper::new(
                                    "size",
                                    format!("{} px", self.size),
                                    "Smaller",
                                    "Larger",
                                    move |by, _, cx| {
                                        this.update(cx, |this, cx| {
                                            this.size += by;
                                            cx.notify();
                                        });
                                    },
                                ))
                                .child(KeyChip::new("⌘ ⏎"))
                                .child(Badge::new("12"))
                                .child(Badge::new("passing").tone(Tone::Success))
                                .child(Badge::new("failing").tone(Tone::Danger)),
                        ),
                    )
                    .child(
                        group("Text", cx).child(
                            div()
                                .w(px(320.))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(self.summary.clone())
                                .child(div().h(px(96.)).child(self.description.clone())),
                        ),
                    )
                    .child(
                        group("Notes", cx)
                            .child(
                                Notice::new("There is a stash on this branch")
                                    .action(Button::new("restore", "Restore")),
                            )
                            .child(
                                Notice::new("Merge has 3 conflicts to resolve").tone(Tone::Warning),
                            )
                            .child(Notice::new("The push was rejected").tone(Tone::Danger)),
                    )
                    .child(
                        group("Icons", cx).child(
                            row().children(
                                Icon::ALL
                                    .iter()
                                    .map(|glyph| icon(*glyph, px(18.), theme.muted)),
                            ),
                        ),
                    ),
            )
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}

/// Draws the gallery in each theme, off screen, into `folder`.
fn shoot(folder: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(folder)?;
    for (index, (name, palette)) in [
        ("dracula", &Palette::DRACULA),
        ("alucard", &Palette::ALUCARD),
    ]
    .into_iter()
    .enumerate()
    {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_platform::current_platform(true).text_system(),
            Arc::new(Assets),
            gpui_platform::current_headless_renderer,
        );
        cx.update(|cx| {
            hidegit_gpui::init(cx);
            cx.set_global(Theme::new(palette));
        });
        let window = cx.open_window(size(px(900.), px(1010.)), |window, cx| {
            cx.new(|cx| {
                let mut gallery = Gallery::new(window, cx);
                gallery.theme = index;
                gallery.summary.update(cx, |field, cx| {
                    field.set_text("fix(core): resolve the revision first", cx);
                    field.focus_handle(cx).focus(window, cx);
                });
                gallery.description.update(cx, |field, cx| {
                    field.set_text(
                        "Older versions of Git refuse the separator after another \
                         option.\n\nChecked on 2.30, 2.43 and 2.50.",
                        cx,
                    );
                });
                gallery.open_menu_at(point(px(560.), px(520.)), window, cx);
                gallery
            })
        })?;
        cx.run_until_parked();
        cx.capture_screenshot(window.into())?
            .save(folder.join(format!("gallery-{name}.png")))?;
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--shot") {
        let folder = args.next().unwrap_or_else(|| ".".into());
        if let Err(error) = shoot(folder.as_ref()) {
            eprintln!("could not draw the gallery: {error}");
            std::process::exit(1);
        }
        return;
    }

    gpui_platform::application()
        .with_assets(Assets)
        .run(|cx: &mut App| {
            hidegit_gpui::init(cx);
            cx.bind_keys([
                KeyBinding::new(hidegit_gpui::secondary!("q"), Quit, None),
                KeyBinding::new("tab", NextControl, None),
                KeyBinding::new("shift-tab", PreviousControl, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.set_menus([AppMenu::new("Gallery").items([AppItem::action("Quit", Quit)])]);
            cx.set_global(Theme::new(&Palette::DRACULA));

            let bounds = Bounds::centered(None, size(px(900.), px(860.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("hideGit components".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(12.), px(10.))),
                    }),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Gallery::new(window, cx)),
            )
            .detach();
            cx.activate(true);
        });
}
