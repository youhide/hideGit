//! Text for a table with a new row on every frame.
//!
//! GPUI shapes a string once and keeps it for as long as it is on screen. While a
//! history scrolls, every hash and date in it is a string nobody has shaped, and
//! that was most of what a frame cost. They are all written with the same few
//! letters, though, so here it is the letters that are kept, and a string is
//! painted out of them. Nothing in a hash or a date is joined or kerned.
//!
//! Names are kept whole, because letters do not make up a name in every script.

use std::collections::HashMap;

use gpui::{
    Font, Hsla, Pixels, Point, ShapedLine, SharedString, TextRun, TruncateFrom, Window, point,
};

/// Kept before starting over: more people than a screen holds, many times over.
const NAMES: usize = 1024;

/// What has been shaped in one font and size.
#[derive(Default)]
pub(crate) struct Letters {
    shaped_in: Option<(Font, Pixels)>,
    letters: HashMap<char, ShapedLine>,
    names: HashMap<(SharedString, Pixels), ShapedLine>,
}

impl Letters {
    /// Forgets what was shaped in another font or size.
    fn prepare(&mut self, font: &Font, size: Pixels) {
        let same = self.shaped_in.as_ref();
        if same.is_some_and(|(was, at)| was == font && *at == size) {
            return;
        }
        *self = Self {
            shaped_in: Some((font.clone(), size)),
            ..Self::default()
        };
    }

    /// Paints a hash or a date, whose middle is at `middle`.
    pub(crate) fn paint(
        &mut self,
        text: &str,
        middle: Point<Pixels>,
        style: &Style,
        window: &mut Window,
    ) {
        self.prepare(&style.font, style.size);
        let mut at = middle;
        for letter in text.chars() {
            let line = self.letters.entry(letter).or_insert_with(|| {
                let text = SharedString::from(letter.to_string());
                shape(text, style, window)
            });
            write(line, at, style.color, window);
            at.x += line.width;
        }
    }

    /// Paints a name that may take `width`, whose middle is at `middle`.
    pub(crate) fn paint_name(
        &mut self,
        name: &str,
        middle: Point<Pixels>,
        width: Pixels,
        style: &Style,
        window: &mut Window,
    ) {
        self.prepare(&style.font, style.size);
        if self.names.len() > NAMES {
            self.names.clear();
        }
        let key = (SharedString::from(name.to_owned()), width);
        let line = self.names.entry(key).or_insert_with_key(|(name, _)| {
            // Shaping takes one line, and a name is whatever its commit says.
            let name = SharedString::from(name.replace(['\n', '\r'], " "));
            let runs = [style.run(&name)];
            let text = window.text_system().clone();
            let mut wrapper = text.line_wrapper(style.font.clone(), style.size);
            let (name, _) = wrapper.truncate_line(name, width, "…", &runs, TruncateFrom::End);
            shape(name, style, window)
        });
        write(line, middle, style.color, window);
    }
}

/// How a column is written.
pub(crate) struct Style {
    pub font: Font,
    pub size: Pixels,
    pub color: Hsla,
}

impl Style {
    fn run(&self, text: &str) -> TextRun {
        TextRun {
            len: text.len(),
            font: self.font.clone(),
            color: self.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }
}

/// `ShapedLine::paint` puts every line on a layer of its own, and finding each one
/// its place among the others is what this is here to save.
fn write(line: &ShapedLine, middle: Point<Pixels>, color: Hsla, window: &mut Window) {
    let baseline = middle.y + (line.ascent - line.descent) / 2.;
    for run in &line.runs {
        for glyph in run.glyphs.iter() {
            let origin = point(middle.x + glyph.position.x, baseline + glyph.position.y);
            // It fails for a glyph that cannot be drawn, which leaves a gap.
            let _ = if glyph.is_emoji {
                window.paint_emoji(origin, run.font_id, glyph.id, line.font_size)
            } else {
                window.paint_glyph(origin, run.font_id, glyph.id, line.font_size, color)
            };
        }
    }
}

fn shape(text: SharedString, style: &Style, window: &Window) -> ShapedLine {
    let run = style.run(&text);
    window
        .text_system()
        .shape_line(text, style.size, &[run], None)
}
