//! A key press, in hideGit's own words.
//!
//! The bindings are rules about what a key *means*, and those outlive whichever
//! toolkit reports the press. Only the keys something is bound to have a name
//! here; every other one arrives as [`Key::Unidentified`], which is still a
//! press — after `G`, a key nobody has heard of cancels the chord like any other.

pub use key::Key;

pub mod key {
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub enum Key {
        Named(Named),
        /// What the layout says the key types, Shift included: `U`, `>`, `]`.
        Character(String),
        /// A key no binding has a use for.
        Unidentified,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Named {
        Enter,
        Escape,
        Space,
        Tab,
        Backspace,
        Delete,
        ArrowUp,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        PageUp,
        PageDown,
        Home,
        End,
    }
}

/// Which modifiers were held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const SHIFT: Self = Self(1);
    pub const CTRL: Self = Self(1 << 1);
    pub const ALT: Self = Self(1 << 2);
    /// `Cmd` on a Mac, the Windows key elsewhere.
    pub const LOGO: Self = Self(1 << 3);

    /// The modifier shortcuts are written with: `Cmd` on macOS, `Ctrl`
    /// everywhere else.
    pub const COMMAND: Self = if cfg!(target_os = "macos") {
        Self::LOGO
    } else {
        Self::CTRL
    };

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn shift(self) -> bool {
        self.contains(Self::SHIFT)
    }

    pub const fn command(self) -> bool {
        self.contains(Self::COMMAND)
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl std::ops::Sub for Modifiers {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_combine_and_come_apart() {
        let both = Modifiers::COMMAND | Modifiers::SHIFT;

        assert!(both.command() && both.shift());
        assert_eq!(both - Modifiers::SHIFT, Modifiers::COMMAND);
        assert!(!Modifiers::default().command());
    }

    #[test]
    fn only_the_platforms_own_command_key_is_command() {
        // The other one is a different key with a different meaning: `Ctrl+K` on
        // a Mac is not `Cmd+K`.
        let (command, other) = if cfg!(target_os = "macos") {
            (Modifiers::LOGO, Modifiers::CTRL)
        } else {
            (Modifiers::CTRL, Modifiers::LOGO)
        };

        assert!(command.command());
        assert!(!other.command());
    }
}
