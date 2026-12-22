//! The questions the branch selector asks before it makes something.

use hidegit_app::i18n::Catalogue;
use hidegit_app::state::{Prompt, PromptField, PromptKind};
use hidegit_core::model::Remote;
use hidegit_core::ops::StartPoint;

/// A new branch, checked out once it is made.
pub fn new_branch(from: StartPoint, text: &Catalogue) -> Prompt {
    let place = place(&from, text);
    Prompt {
        kind: PromptKind::NewBranch {
            from,
            checkout: true,
        },
        title: text.get("branch.new").to_owned(),
        confirm_label: text.get("branch.new.confirm").to_owned(),
        fields: vec![PromptField::new(
            text.fill("branch.new.name", &[("place", &place)]),
            "feat/something",
        )],
    }
}

/// A new tag. An annotated one is an object with a message of its own, so which
/// of the two it is gets decided before the question and not by whether the
/// message was filled in.
pub fn new_tag(at: StartPoint, annotated: bool, text: &Catalogue) -> Prompt {
    let place = place(&at, text);
    let mut fields = vec![PromptField::new(
        text.fill("tag.new.name", &[("place", &place)]),
        "v1.0.0",
    )];
    if annotated {
        fields.push(PromptField::new(text.get("tag.new.message"), ""));
    }
    let title = if annotated {
        "tag.new.annotated"
    } else {
        "tag.new"
    };
    Prompt {
        kind: PromptKind::NewTag { at, annotated },
        title: text.get(title).to_owned(),
        confirm_label: text.get("branch.new.confirm").to_owned(),
        fields,
    }
}

/// A stash of what has changed. Its message may be left empty: Git writes one.
pub fn stash(include_untracked: bool, text: &Catalogue) -> Prompt {
    let title = if include_untracked {
        "stash.new.untracked"
    } else {
        "stash.new"
    };
    Prompt {
        kind: PromptKind::StashPush { include_untracked },
        title: text.get(title).to_owned(),
        confirm_label: text.get("stash.new.confirm").to_owned(),
        fields: vec![PromptField::new(text.get("stash.new.message"), "")],
    }
}

pub fn add_remote(text: &Catalogue) -> Prompt {
    Prompt {
        kind: PromptKind::AddRemote,
        title: text.get("remote.add.title").to_owned(),
        confirm_label: text.get("remote.add.confirm").to_owned(),
        fields: vec![
            PromptField::new(text.get("remote.name"), "origin"),
            PromptField::new("URL", "https://example.com/repo.git"),
        ],
    }
}

/// Another address for a remote there is.
pub fn edit_remote(remote: &Remote, text: &Catalogue) -> Prompt {
    let name = &remote.name;
    Prompt {
        kind: PromptKind::EditRemote { name: name.clone() },
        title: text.fill("remote.edit.title", &[("name", name)]),
        confirm_label: text.get("remote.edit.confirm").to_owned(),
        fields: vec![PromptField::prefilled("URL", remote.fetch_url.clone())],
    }
}

fn place(at: &StartPoint, text: &Catalogue) -> String {
    match at {
        StartPoint::Head => text.get("branch.new.current-commit").to_owned(),
        StartPoint::Commit(id) => id.short(7),
        StartPoint::Ref(name) => name
            .trim_start_matches("refs/heads/")
            .trim_start_matches("refs/tags/")
            .to_owned(),
    }
}
