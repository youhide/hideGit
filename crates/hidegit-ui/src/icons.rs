//! hideGit's icons: small one-colour drawings on a 16-pixel grid, tinted where
//! they are used and the same on every system. No emoji and no icon font, which
//! each system draws its own way, or not at all. The style, and about half of
//! the drawings, are hideTerm's.

use std::borrow::Cow;

use gpui::{AssetSource, Pixels, SharedString, Svg, prelude::*, svg};

macro_rules! icons {
    ($($variant:ident => $file:literal,)*) => {
        /// An icon, drawn from `assets/icons`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($variant,)*
        }

        impl Icon {
            pub const ALL: &[Icon] = &[$(Icon::$variant,)*];

            fn path(self) -> &'static str {
                match self {
                    $(Icon::$variant => concat!("icons/", $file, ".svg"),)*
                }
            }

            fn bytes(self) -> &'static [u8] {
                match self {
                    $(Icon::$variant => include_bytes!(concat!(
                        "../assets/icons/", $file, ".svg"
                    )),)*
                }
            }
        }
    };
}

icons! {
    Appearance => "appearance",
    ArrowDown => "arrow-down",
    ArrowUp => "arrow-up",
    Bell => "bell",
    Branch => "branch",
    CaptionClose => "caption-close",
    CaptionMaximize => "caption-maximize",
    CaptionMinimize => "caption-minimize",
    CaptionRestore => "caption-restore",
    Check => "check",
    ChevronDown => "chevron-down",
    ChevronRight => "chevron-right",
    ChevronUp => "chevron-up",
    Close => "close",
    Code => "code",
    Collapse => "collapse",
    Command => "command",
    Columns => "columns",
    Commit => "commit",
    Copy => "copy",
    Dot => "dot",
    Editor => "editor",
    Expand => "expand",
    External => "external",
    File => "file",
    Folder => "folder",
    Heart => "heart",
    History => "history",
    Ignore => "ignore",
    Info => "info",
    Keyboard => "keyboard",
    Menu => "menu",
    Merge => "merge",
    Minus => "minus",
    More => "more",
    Pending => "pending",
    Person => "person",
    Plus => "plus",
    PullRequest => "pull-request",
    Refresh => "refresh",
    Remote => "remote",
    Reset => "reset",
    Rows => "rows",
    Review => "review",
    ReviewApproved => "review-approved",
    ReviewChanges => "review-changes",
    Search => "search",
    Settings => "settings",
    Sparkle => "sparkle",
    Spinner => "spinner",
    Stash => "stash",
    Tag => "tag",
    Terminal => "terminal",
    Trash => "trash",
    Undo => "undo",
    Warning => "warning",
    Window => "window",
}

/// The icon, `size` square, in `color`. An icon does not take its parent's text
/// colour; for a hover colour, use `group_hover` on it.
pub fn icon(icon: Icon, size: Pixels, color: gpui::Hsla) -> Svg {
    svg()
        .path(icon.path())
        .size(size)
        .flex_none()
        .text_color(color)
}

/// Serves the icons to GPUI, which draws `svg()` elements from an asset
/// source.
#[derive(Debug)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL
            .iter()
            .find(|icon| icon.path() == path)
            .map(|icon| Cow::Borrowed(icon.bytes())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|icon| icon.path())
            .filter(|icon| icon.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_an_svg_and_loads() {
        for icon in Icon::ALL {
            let bytes = Assets.load(icon.path()).unwrap().expect("found");
            let text = std::str::from_utf8(&bytes).expect("text");
            assert!(text.starts_with("<svg"), "{icon:?}");
        }
        assert_eq!(Assets.list("icons/").unwrap().len(), Icon::ALL.len());
    }
}
