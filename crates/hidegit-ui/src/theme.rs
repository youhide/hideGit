//! Design tokens: a handful of colours, and everything else derived from them.
//!
//! A theme is a foreground, a background and sixteen ANSI colours, the same
//! shape hideTerm uses, so a palette moves between the two applications as it
//! is. The neutrals are the background moved toward the foreground rather than
//! picked by hand, which is what makes one formula work for a dark theme and a
//! light one.
//!
//! The tests hold every built-in theme to two promises: text meets WCAG AA, and
//! graph lanes stay apart under deuteranopia and protanopia.

use gpui::{App, Global, Hsla, WindowAppearance};

/// An opaque sRGB colour. Mixing happens here, before a colour becomes GPUI's
/// [`Hsla`], because a hue is the wrong space to average in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const WHITE: Self = Self::hex(0xff_ff_ff);
    pub const BLACK: Self = Self::hex(0);

    /// From `0xrrggbb`.
    pub const fn hex(value: u32) -> Self {
        Self {
            r: (value >> 16) as u8,
            g: (value >> 8) as u8,
            b: value as u8,
        }
    }

    /// This colour moved toward `other`: 0 is this one, 1 is the other.
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let channel =
            |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * amount).round() as u8;
        Self {
            r: channel(self.r, other.r),
            g: channel(self.g, other.g),
            b: channel(self.b, other.b),
        }
    }

    /// The channels in linear light, from 0 to 1.
    fn linear(self) -> [f32; 3] {
        [self.r, self.g, self.b].map(|channel| {
            let c = f32::from(channel) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
    }

    fn luminance(self) -> f32 {
        let [r, g, b] = self.linear();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// The contrast ratio WCAG defines, from 1 to 21.
    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// This colour, moved toward white or black only as far as it takes to
    /// reach `ratio` against every one of `backgrounds`.
    pub fn readable_on(self, backgrounds: &[Self], ratio: f32) -> Self {
        let worst = |color: Self| {
            backgrounds
                .iter()
                .map(|background| color.contrast(*background))
                .fold(f32::INFINITY, f32::min)
        };
        if worst(self) >= ratio {
            return self;
        }
        let toward = if worst(Self::WHITE) >= worst(Self::BLACK) {
            Self::WHITE
        } else {
            Self::BLACK
        };
        (1..=20)
            .map(|step| self.mix(toward, step as f32 / 20.))
            .find(|color| worst(*color) >= ratio)
            .unwrap_or(toward)
    }

    /// Black or white, whichever reads better on this colour.
    pub fn ink(self) -> Self {
        if Self::WHITE.contrast(self) >= Self::BLACK.contrast(self) {
            Self::WHITE
        } else {
            Self::BLACK
        }
    }
}

impl From<Rgb> for Hsla {
    fn from(color: Rgb) -> Self {
        gpui::rgb(u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)).into()
    }
}

/// What a theme is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    /// Black, red, green, yellow, blue, magenta, cyan and white, then their
    /// bright versions.
    pub ansi: [Rgb; 16],
}

impl Palette {
    pub const DRACULA: Self = Self {
        foreground: Rgb::hex(0xf8f8f2),
        background: Rgb::hex(0x282a36),
        ansi: [
            Rgb::hex(0x21222c),
            Rgb::hex(0xff5555),
            Rgb::hex(0x50fa7b),
            Rgb::hex(0xf1fa8c),
            Rgb::hex(0xbd93f9),
            Rgb::hex(0xff79c6),
            Rgb::hex(0x8be9fd),
            Rgb::hex(0xf8f8f2),
            Rgb::hex(0x6272a4),
            Rgb::hex(0xff6e6e),
            Rgb::hex(0x69ff94),
            Rgb::hex(0xffffa5),
            Rgb::hex(0xd6acff),
            Rgb::hex(0xff92df),
            Rgb::hex(0xa4ffff),
            Rgb::hex(0xffffff),
        ],
    };

    /// Dracula's light half.
    pub const ALUCARD: Self = Self {
        foreground: Rgb::hex(0x1f1f1f),
        background: Rgb::hex(0xfffbeb),
        ansi: [
            Rgb::hex(0xfffbeb),
            Rgb::hex(0xcb3a2a),
            Rgb::hex(0x14710a),
            Rgb::hex(0x846e15),
            Rgb::hex(0x644ac9),
            Rgb::hex(0xa3144d),
            Rgb::hex(0x036a96),
            Rgb::hex(0x1f1f1f),
            Rgb::hex(0x6c664b),
            Rgb::hex(0xd74c3d),
            Rgb::hex(0x198d0c),
            Rgb::hex(0x9e841a),
            Rgb::hex(0x7862d0),
            Rgb::hex(0xbf185a),
            Rgb::hex(0x047fb4),
            Rgb::hex(0x2c2b31),
        ],
    };
}

/// The ANSI colours the graph's lanes use, in order: purple, cyan, green, pink,
/// yellow, blue.
///
/// Chosen by measuring, not by eye. The plain green and yellow of a light theme
/// are almost one colour to a dichromat, so pink and yellow come from the bright
/// half. This is the order whose worst pair is furthest apart across both
/// built-in themes.
const LANES: [usize; 6] = [4, 6, 2, 13, 11, 14];

/// WCAG AA for body text, and for graphics such as icons and lanes.
const TEXT_CONTRAST: f32 = 4.5;
const GRAPHIC_CONTRAST: f32 = 3.;

/// Everything the interface paints with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub is_light: bool,
    /// The window itself, and text fields.
    pub window: Hsla,
    /// The sidebar and the settings navigation.
    pub sidebar: Hsla,
    /// Buttons, segmented controls, key chips and cards.
    pub card: Hsla,
    /// The title bar and the command palette.
    pub bar: Hsla,
    /// Hovered rows, and the selected row of a list without the keyboard.
    pub hover: Hsla,
    /// Every one-pixel line.
    pub border: Hsla,
    /// The edges of floating panels.
    pub divider: Hsla,
    pub text: Hsla,
    /// Secondary text and icons.
    pub muted: Hsla,
    /// Placeholders and section captions. Below AA by design: nothing the
    /// reader needs may be written in it.
    pub faint: Hsla,
    /// The edge of what is nothing but an edge: an empty checkbox, a switch that is off.
    pub control: Hsla,
    /// The primary action, focus and "on".
    pub accent: Hsla,
    /// The accent where it is what words are written in.
    pub accent_text: Hsla,
    /// Text on `accent`.
    pub on_accent: Hsla,
    pub danger: Hsla,
    pub on_danger: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    /// The selected row, while its list has the keyboard.
    pub selection: Hsla,
    /// Behind selected text.
    pub text_selection: Hsla,
    /// Behind added and removed lines in a diff.
    pub added: Hsla,
    pub removed: Hsla,
    /// Behind the part of a changed line that really changed.
    pub added_word: Hsla,
    pub removed_word: Hsla,
    /// Graph lanes. Read through [`Theme::lane`].
    pub lanes: [Hsla; 6],
}

impl Theme {
    pub fn new(palette: &Palette) -> Self {
        Tokens::new(palette).into()
    }

    /// The colour of a graph lane. Lane indices are reused as lanes free, so a
    /// colour identifies a line on screen, not a branch.
    pub fn lane(&self, index: usize) -> Hsla {
        self.lanes[index % self.lanes.len()]
    }

    /// The built-in theme for the system's appearance.
    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        Self::new(match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => &Palette::ALUCARD,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => &Palette::DRACULA,
        })
    }
}

impl Theme {
    /// What the syntax highlighter needs to know: which kind of page this is,
    /// and what a line is drawn on.
    ///
    /// The words that changed sit on a stronger colour than the line around
    /// them, so that is the one code has to be readable against.
    pub fn code(&self) -> hidegit_app::theme::Palette {
        hidegit_app::theme::Palette {
            background: colour(self.window),
            surface: colour(self.window),
            text: colour(self.text),
            added: colour(self.added_word),
            removed: colour(self.removed_word),
            ..hidegit_app::theme::Palette::DARK
        }
    }

    /// The theme somebody chose, or the built-in one for the system's appearance
    /// when that is what they chose.
    pub fn chosen(app: &hidegit_app::state::App, system: WindowAppearance) -> Self {
        use hidegit_app::theme::Theme as Named;
        if app.follows_system {
            return Self::for_appearance(system);
        }
        match app.theme.name.as_str() {
            Named::DARK_NAME => Self::new(&Palette::DRACULA),
            Named::LIGHT_NAME => Self::new(&Palette::ALUCARD),
            _ => Self::new(&Palette::from(&app.theme.palette)),
        }
    }
}

pub(crate) fn colour(color: Hsla) -> hidegit_app::colour::Rgb {
    let color = gpui::Rgba::from(color);
    hidegit_app::colour::Rgb::from_rgb(color.r, color.g, color.b)
}

/// A theme file from before hideGit had sixteen colours: the ones it names go
/// where they are used, and the rest are the closest of those.
impl From<&hidegit_app::theme::Palette> for Palette {
    fn from(old: &hidegit_app::theme::Palette) -> Self {
        let own = |color: hidegit_app::colour::Rgb| {
            let part = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
            Rgb {
                r: part(color.r),
                g: part(color.g),
                b: part(color.b),
            }
        };
        let (text, muted) = (own(old.text), own(old.muted));
        let lane = |at: usize| own(old.lanes[at]);
        let mut ansi = [
            own(old.background),
            own(old.danger),
            own(old.success),
            own(old.warning),
            own(old.accent),
            lane(3),
            lane(1),
            text,
            muted,
            own(old.danger),
            own(old.success),
            own(old.warning),
            own(old.accent),
            lane(3),
            lane(1),
            text,
        ];
        // The lanes, where [`LANES`] will look for them. The accent, the second
        // and the success colour are theirs already.
        ansi[LANES[3]] = lane(3);
        ansi[LANES[4]] = lane(4);
        ansi[LANES[5]] = lane(5);
        Self {
            foreground: text,
            background: own(old.background),
            ansi,
        }
    }
}

impl Global for Theme {}

/// What code, and whatever Git printed, is written in: a font each system comes
/// with.
pub const MONOSPACE: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

/// The size code is drawn at, and the height of a line of it.
pub const CODE: f32 = 12.;
pub const CODE_LINE: f32 = 20.;

/// Reads the theme in use, from anywhere GPUI hands out an [`App`].
pub trait ActiveTheme {
    fn theme(&self) -> Theme;
}

impl ActiveTheme for App {
    /// Dracula until a theme is set, so a component drawn in a test needs no
    /// ceremony.
    fn theme(&self) -> Theme {
        self.try_global::<Theme>()
            .copied()
            .unwrap_or_else(|| Theme::new(&Palette::DRACULA))
    }
}

/// The tokens while they are still [`Rgb`], which is what the tests measure.
#[derive(Clone, Copy, Debug)]
struct Tokens {
    window: Rgb,
    sidebar: Rgb,
    card: Rgb,
    bar: Rgb,
    hover: Rgb,
    border: Rgb,
    divider: Rgb,
    text: Rgb,
    muted: Rgb,
    faint: Rgb,
    control: Rgb,
    accent: Rgb,
    accent_text: Rgb,
    danger: Rgb,
    success: Rgb,
    warning: Rgb,
    selection: Rgb,
    text_selection: Rgb,
    added: Rgb,
    removed: Rgb,
    added_word: Rgb,
    removed_word: Rgb,
    lanes: [Rgb; 6],
}

impl Tokens {
    fn new(palette: &Palette) -> Self {
        let (bg, fg) = (palette.background, palette.foreground);
        let neutral = |amount| bg.mix(fg, amount);
        let (sidebar, card, bar, hover) =
            (neutral(0.045), neutral(0.06), neutral(0.07), neutral(0.11));
        let accent = palette.ansi[4].readable_on(&[bg], GRAPHIC_CONTRAST);
        let selection = bg.mix(accent, 0.22);

        // Whatever is written in one of these can land on any of the surfaces
        // text sits on, so it has to read on the least favourable of them.
        let surfaces = [bg, sidebar, card, bar, hover, selection];
        let on_surface = |color: Rgb| color.readable_on(&surfaces, TEXT_CONTRAST);
        let (danger, success) = (on_surface(palette.ansi[1]), on_surface(palette.ansi[2]));

        Self {
            window: bg,
            sidebar,
            card,
            bar,
            hover,
            border: neutral(0.16),
            divider: neutral(0.25),
            text: fg,
            muted: on_surface(neutral(0.62)),
            faint: neutral(0.38),
            control: neutral(0.38).readable_on(&surfaces, GRAPHIC_CONTRAST),
            accent,
            accent_text: on_surface(accent),
            danger,
            success,
            warning: on_surface(palette.ansi[3]),
            selection,
            text_selection: bg.mix(accent, 0.35),
            added: bg.mix(palette.ansi[2], 0.13),
            removed: bg.mix(palette.ansi[1], 0.13),
            added_word: bg.mix(palette.ansi[2], 0.28),
            removed_word: bg.mix(palette.ansi[1], 0.28),
            lanes: LANES
                .map(|index| palette.ansi[index].readable_on(&[bg, selection], GRAPHIC_CONTRAST)),
        }
    }
}

impl From<Tokens> for Theme {
    fn from(tokens: Tokens) -> Self {
        Self {
            is_light: tokens.window.ink() == Rgb::BLACK,
            window: tokens.window.into(),
            sidebar: tokens.sidebar.into(),
            card: tokens.card.into(),
            bar: tokens.bar.into(),
            hover: tokens.hover.into(),
            border: tokens.border.into(),
            divider: tokens.divider.into(),
            text: tokens.text.into(),
            muted: tokens.muted.into(),
            faint: tokens.faint.into(),
            control: tokens.control.into(),
            accent: tokens.accent.into(),
            accent_text: tokens.accent_text.into(),
            on_accent: tokens.accent.ink().into(),
            danger: tokens.danger.into(),
            on_danger: tokens.danger.ink().into(),
            success: tokens.success.into(),
            warning: tokens.warning.into(),
            selection: tokens.selection.into(),
            text_selection: tokens.text_selection.into(),
            added: tokens.added.into(),
            removed: tokens.removed.into(),
            added_word: tokens.added_word.into(),
            removed_word: tokens.removed_word.into(),
            lanes: tokens.lanes.map(Hsla::from),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn themes() -> [(&'static str, Tokens); 2] {
        [
            ("Dracula", Tokens::new(&Palette::DRACULA)),
            ("Alucard", Tokens::new(&Palette::ALUCARD)),
        ]
    }

    #[test]
    fn text_meets_wcag_aa_on_every_surface() {
        for (name, t) in themes() {
            let surfaces = [
                ("window", t.window),
                ("sidebar", t.sidebar),
                ("card", t.card),
                ("bar", t.bar),
                ("hover", t.hover),
                ("selection", t.selection),
            ];
            let inks = [
                ("text", t.text),
                ("muted", t.muted),
                ("danger", t.danger),
                ("success", t.success),
                ("warning", t.warning),
                ("accent_text", t.accent_text),
            ];
            for (surface, background) in surfaces {
                for (ink, color) in inks {
                    let ratio = color.contrast(background);
                    assert!(ratio >= 4.5, "{name}: {ink} on {surface} is {ratio:.2}:1");
                }
                // An empty box and a switch that is off are nothing but this, and the
                // accent is where the keyboard is.
                for (what, color) in [("control", t.control), ("accent", t.accent)] {
                    let ratio = color.contrast(background);
                    assert!(ratio >= 3., "{name}: {what} on {surface} is {ratio:.2}:1");
                }
            }
        }
    }

    #[test]
    fn code_reads_on_diff_and_selection_backgrounds() {
        for (name, t) in themes() {
            for (what, background) in [
                ("added", t.added),
                ("removed", t.removed),
                ("added_word", t.added_word),
                ("removed_word", t.removed_word),
                ("text_selection", t.text_selection),
            ] {
                let ratio = t.text.contrast(background);
                assert!(ratio >= 4.5, "{name}: text on {what} is {ratio:.2}:1");
            }
        }
    }

    #[test]
    fn ink_on_filled_buttons_reads() {
        for (name, t) in themes() {
            for (what, fill) in [("accent", t.accent), ("danger", t.danger)] {
                let ratio = fill.ink().contrast(fill);
                assert!(ratio >= 4.5, "{name}: ink on {what} is {ratio:.2}:1");
            }
        }
    }

    #[test]
    fn lanes_stand_out_from_the_window_and_the_selected_row() {
        for (name, t) in themes() {
            for (i, lane) in t.lanes.iter().enumerate() {
                for background in [t.window, t.selection] {
                    let ratio = lane.contrast(background);
                    assert!(ratio >= 3., "{name}: lane {i} is {ratio:.2}:1");
                }
            }
        }
    }

    /// How a colour looks with a red-green deficiency, in linear light, using
    /// the Viénot–Brettel–Mollon reduction.
    fn simulate(color: Rgb, protanopia: bool) -> [f32; 3] {
        let [r, g, b] = color.linear();
        if protanopia {
            [
                0.1121 * r + 0.8853 * g - 0.0005 * b,
                0.1127 * r + 0.8897 * g - 0.0001 * b,
                0.0045 * r + 1.0019 * b,
            ]
        } else {
            [
                0.2920 * r + 0.7054 * g - 0.0003 * b,
                0.2934 * r + 0.7089 * g,
                -0.0195 * r + 0.0333 * g + 1.0011 * b,
            ]
        }
    }

    #[test]
    fn lanes_stay_apart_under_deuteranopia_and_protanopia() {
        for (name, t) in themes() {
            for protanopia in [false, true] {
                for (i, a) in t.lanes.iter().enumerate() {
                    for (j, b) in t.lanes.iter().enumerate().skip(i + 1) {
                        let (a, b) = (simulate(*a, protanopia), simulate(*b, protanopia));
                        let distance = a
                            .iter()
                            .zip(b)
                            .map(|(x, y)| (x - y).powi(2))
                            .sum::<f32>()
                            .sqrt();
                        assert!(
                            distance > 0.05,
                            "{name}: lanes {i} and {j} are {distance:.3} apart \
                             (protanopia: {protanopia})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn lanes_cycle_rather_than_running_out() {
        let theme = Theme::new(&Palette::DRACULA);
        assert_eq!(theme.lane(0), theme.lane(6));
        assert_ne!(theme.lane(0), theme.lane(1));
    }

    #[test]
    fn the_systems_appearance_picks_the_half() {
        assert!(Theme::for_appearance(WindowAppearance::Light).is_light);
        assert!(!Theme::for_appearance(WindowAppearance::Dark).is_light);
    }

    #[test]
    fn a_colour_that_already_reads_is_left_alone() {
        let green = Rgb::hex(0x50fa7b);
        assert_eq!(green.readable_on(&[Rgb::hex(0x282a36)], 3.), green);
    }
}
