//! Which `git` hideGit runs, as the settings show and change it.

use std::path::PathBuf;

use hidegit_core::program::{Git, Preference, choose_git};

use crate::message::Message;
use crate::task::Task;

/// The one in use, and what there is to choose from.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    pub preference: Preference,
    /// The folder of the one that came with hideGit. Without it there is nothing
    /// to choose.
    pub reserve: Option<PathBuf>,
    pub used: Option<Git>,
}

/// What `tools.git` in `config.toml` says. Anything else means automatic.
pub fn preference(name: &str) -> Preference {
    match name {
        "installed" => Preference::Installed,
        "bundled" => Preference::Reserve,
        _ => Preference::Automatic,
    }
}

pub fn name(preference: Preference) -> &'static str {
    match preference {
        Preference::Automatic => "",
        Preference::Installed => "installed",
        Preference::Reserve => "bundled",
    }
}

/// Changes the one in use. It is asked its version first, so not on this thread.
pub fn choose(choice: &Choice) -> Task<Message> {
    let (preference, reserve) = (choice.preference, choice.reserve.clone());
    let work = async move {
        tokio::task::spawn_blocking(move || choose_git(preference, reserve.as_deref())).await
    };
    Task::perform(work, |found| {
        Message::GitFound(found.ok().and_then(Result::ok))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preference_survives_the_file() {
        for kept in [
            Preference::Automatic,
            Preference::Installed,
            Preference::Reserve,
        ] {
            assert_eq!(preference(name(kept)), kept);
        }
        assert_eq!(preference("something else"), Preference::Automatic);
    }
}
