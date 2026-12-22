//! Fonts for a Linux machine that has none of the ones hideGit is drawn with.
//!
//! GPUI panics when it can find neither the font it was asked for nor any of those
//! it falls back on, and it gives no say in that list. What is missing is lent from
//! the binary: DejaVu, cut down by `scripts/subset-fonts.sh`. A machine with fonts
//! of its own never sees it. macOS and Windows always have theirs.

use std::borrow::Cow;

use gpui::App;

use crate::theme::MONOSPACE;

/// What GPUI tries, in its order, under the names it looks for. Any one will do.
const INTERFACE: [&str; 10] = [
    "Lilex",
    "IBM Plex Sans",
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];

const SANS: [&[u8]; 2] = [
    include_bytes!("../../../assets/fonts/DejaVuSans.ttf"),
    include_bytes!("../../../assets/fonts/DejaVuSans-Bold.ttf"),
];
const MONO: [&[u8]; 2] = [
    include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf"),
    include_bytes!("../../../assets/fonts/DejaVuSansMono-Bold.ttf"),
];

/// Lends what is missing. Before the first window, which cannot open without.
pub fn lend(cx: &App) {
    let fonts = missing(&cx.text_system().all_font_names());
    if fonts.is_empty() {
        return;
    }
    tracing::info!(
        files = fonts.len(),
        "no font installed for this, so hideGit's own is used"
    );
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        tracing::error!(%error, "hideGit's own fonts could not be read");
    }
}

fn missing(installed: &[String]) -> Vec<Cow<'static, [u8]>> {
    let has = |family: &str| installed.iter().any(|name| name == family);
    let sans = (!INTERFACE.into_iter().any(has)).then_some(SANS);
    let mono = (!has(MONOSPACE)).then_some(MONO);
    let files = sans.into_iter().chain(mono).flatten();
    files.map(Cow::Borrowed).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_machine_lacks_is_lent() {
        let lent = |installed: &[&str]| {
            let installed: Vec<_> = installed.iter().map(|name| (*name).to_owned()).collect();
            missing(&installed)
        };
        assert_eq!(lent(&[]).len(), 4);
        assert_eq!(
            lent(&["Liberation Serif"]).len(),
            4,
            "GPUI does not look for it"
        );
        assert_eq!(lent(&["Cantarell"]), MONO.map(Cow::Borrowed));
        assert_eq!(lent(&[MONOSPACE]), SANS.map(Cow::Borrowed));
        assert!(lent(&["Noto Sans", MONOSPACE]).is_empty());
    }

    /// The names are what finds them, and the letters what they are for.
    #[test]
    fn the_fonts_are_called_what_is_asked_for_and_can_write_portuguese() {
        for (family, files) in [("DejaVu Sans", SANS), (MONOSPACE, MONO)] {
            for (file, bold) in files.into_iter().zip([false, true]) {
                let face = ttf_parser::Face::parse(file, 0).expect("a font");
                let names = face.names().into_iter();
                let mut names = names.filter(|name| name.name_id == ttf_parser::name_id::FAMILY);
                assert!(names.any(|name| name.to_string().as_deref() == Some(family)));
                assert_eq!(face.is_bold(), bold);
                for letter in ('a'..='z').chain("ÁÂÃÀÉÊÍÓÔÕÚÜÇáâãàéêíóôõúüçñ“”‘’–—…•·−→↑↓⇄".chars())
                {
                    assert!(
                        face.glyph_index(letter).is_some(),
                        "{family} has no {letter}"
                    );
                }
            }
        }
    }
}
