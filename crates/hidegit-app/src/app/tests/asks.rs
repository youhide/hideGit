use super::*;

#[test]
fn the_commit_sheet_spells_the_three_resets_out() {
    let mut app = app_with(3);
    let id = app.app.active_repo().unwrap().graph.commits[0].id;

    let _ = app.update(Message::Repo(0, RepoMessage::CommitActionsRequested(id)));

    let sheet = app.app.sheet.as_ref().expect("the sheet opens");
    let labels: Vec<&str> = sheet.items.iter().map(|i| i.label.as_str()).collect();

    assert!(labels.iter().any(|l| l.starts_with("Cherry-pick")));
    assert!(labels.contains(&"Revert"));
    // Three separate entries, not one "Reset" behind a mode picker: the
    // difference between them is the difference between keeping your work
    // and losing it.
    assert_eq!(
        labels.iter().filter(|l| l.starts_with("Reset")).count(),
        3,
        "got {labels:?}"
    );
    // And only the destroying one is marked destructive.
    assert_eq!(sheet.items.iter().filter(|i| i.destructive).count(), 1);
}

#[test]
fn only_a_question_about_a_loss_is_marked_as_one() {
    let mut app = app_with(3);
    let (repo, text) = (&app.app.repos[0], &app.app.text);
    let id = repo.graph.commits[0].id;
    let picks = RepoMessage::MergePickConfirmed(id);
    let reverts = RepoMessage::MergeRevertConfirmed(id);
    let nested = [PathBuf::from("vendor/thing")];
    let stages = RepoMessage::StageConfirmed(nested.to_vec());
    for asked in [
        ask_about_merge(repo, id, true, text, 0, picks),
        ask_about_merge(repo, id, false, text, 0, reverts),
        ask_about_nested(&nested, text, Message::Repo(0, stages)),
        ask_about_nested(
            &nested,
            text,
            Message::Repo(0, RepoMessage::CommitAllConfirmed),
        ),
    ] {
        assert!(!asked.loses(), "{}", asked.title);
    }
    let paths = vec![PathBuf::from("changed.txt")];
    let _ = app.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
    assert!(app.app.confirming.expect("it is asked").loses());
}

fn open_sheet(app: &mut Hidegit) {
    let sheet = ActionSheet::new("feat/graph")
        .item("Checkout", Message::ToastDismissed(1))
        .item("Rename…", Message::ToastDismissed(2))
        .destructive("Delete", Message::ToastDismissed(3));
    app.app.sheet = Some(sheet);
}

#[test]
fn a_sheet_opens_with_nothing_chosen_and_enter_does_nothing() {
    // Every per-item action in the sidebar goes through a sheet, and one of
    // a sheet's rows may be "Delete". `Enter` before you have moved to a row
    // must not pick one for you.
    let mut app = app_with(3);
    open_sheet(&mut app);
    assert_eq!(sheet_of(&app).selected, None);

    let _ = app.update(Message::SheetAccepted);

    assert!(
        app.app.sheet.is_some(),
        "nothing was chosen, so the sheet is still up"
    );
}

#[test]
fn the_arrows_walk_a_sheet_and_wrap() {
    // Without this a sheet is reachable only with a mouse, which puts every
    // branch, tag, remote and stash action behind one.
    let mut app = app_with(3);
    open_sheet(&mut app);

    let _ = app.update(Message::SheetStepped(1));
    assert_eq!(sheet_of(&app).selected, Some(0), "down lands on the first");

    let _ = app.update(Message::SheetStepped(-1));
    assert_eq!(sheet_of(&app).selected, Some(2), "and wraps to the last");

    let _ = app.update(Message::SheetStepped(1));
    assert_eq!(sheet_of(&app).selected, Some(0));
}

#[test]
fn the_arrows_pass_over_a_row_that_is_off() {
    let mut app = app_with(3);
    open_sheet(&mut app);
    let sheet = app.app.sheet.as_mut().expect("a sheet is open");
    sheet.items[1].off = Some("not now".to_owned());

    let _ = app.update(Message::SheetStepped(1));
    let _ = app.update(Message::SheetStepped(1));
    assert_eq!(sheet_of(&app).selected, Some(2));

    let sheet = app.app.sheet.as_mut().expect("a sheet is open");
    sheet.selected = Some(1);
    assert!(sheet.chosen().is_none());
}

#[test]
fn up_from_nothing_lands_on_the_last_row() {
    let mut app = app_with(3);
    open_sheet(&mut app);

    let _ = app.update(Message::SheetStepped(-1));

    assert_eq!(sheet_of(&app).selected, Some(2));
}

#[test]
fn dismissing_a_confirmation_drops_the_action_entirely() {
    let mut app = app_with(1);
    let _ = app.update(Message::Repo(
        0,
        RepoMessage::DiscardRequested(vec![PathBuf::from("changed.txt")]),
    ));
    let _ = app.update(Message::ConfirmationDismissed);

    assert!(app.app.confirming.is_none());
}

// ---- action sheets and prompts ----
//
// These assert what the UI *asked the backend for*, which is all the UI is
// responsible for. Whether the argument vector is right is `HybridBackend`'s
// job and is tested against a real repository in `hidegit-core`.

#[test]
fn a_sheet_is_dismissed_by_state_alone() {
    let mut app = app_with(1);

    let sheet = crate::state::ActionSheet::new("feat/graph");
    app.app.sheet = Some(sheet.item("Checkout", Message::ToastDismissed(0)));

    let _ = app.update(Message::SheetDismissed);
    assert!(app.app.sheet.is_none());
}

#[test]
fn choosing_an_item_closes_the_sheet_before_the_action_runs() {
    // Found by eye: without this the sheet sat over the toast reporting that
    // the checkout it had just started was refused — which is the one thing
    // the user needed to read.
    let mut app = app_with(1);
    app.app.sheet = Some(crate::state::ActionSheet::new("feat/graph"));

    let _ = app.update(Message::SheetChosen(Box::new(Message::Repo(
        0,
        RepoMessage::CheckoutRequested(CheckoutTarget::Branch("main".to_owned())),
    ))));

    assert!(app.app.sheet.is_none());
}

#[test]
fn a_prompt_raised_from_a_sheet_leaves_no_layer_behind() {
    // Two answers to the same question. Stacking them would leave a dead
    // layer over whatever the user does next.
    let mut app = app_with(1);
    app.app.sheet = Some(crate::state::ActionSheet::new("feat/graph"));

    // The route a sheet item actually takes.
    let _ = app.update(Message::SheetChosen(Box::new(Message::PromptRequested(
        Box::new(rename_prompt("old")),
    ))));
    let _ = app.update(Message::PromptRequested(Box::new(rename_prompt("old"))));

    assert!(app.app.sheet.is_none());
    assert!(app.app.prompt.is_some());
}

fn rename_prompt(from: &str) -> Prompt {
    Prompt {
        kind: PromptKind::RenameBranch {
            from: from.to_owned(),
        },
        title: format!("Rename {from}"),
        confirm_label: "Rename".to_owned(),
        fields: vec![crate::state::PromptField::prefilled("New name", from)],
    }
}

/// The action a prompt would produce, without running the task that does it.
///
/// A `Task` is carried out by a view, which a unit test does not
/// have, so the assertion is on the pure function that decides *what* to ask
/// for. Whether the backend then builds the right argument vector is
/// `HybridBackend`'s job, tested against a real repository in `hidegit-core`.
fn action_of(app: &Hidegit) -> Option<RepoMessage> {
    let prompt = app.app.prompt.clone()?;
    match app.prompt_action(&prompt)? {
        Message::Repo(_, message) => Some(message),
        other => {
            panic!("a prompt produced something other than a repository action: {other:?}")
        }
    }
}

#[test]
fn a_prompt_builds_its_action_from_what_was_typed() {
    // The whole reason `Prompt` is not a `Confirmation`: the action cannot be
    // known until the typing is done.
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(rename_prompt("old"))));
    let _ = app.update(Message::PromptChanged(0, "new".to_owned()));

    match action_of(&app) {
        Some(RepoMessage::BranchRenameRequested { from, to }) => {
            assert_eq!((from.as_str(), to.as_str()), ("old", "new"));
        }
        other => panic!("expected a rename, got {other:?}"),
    }

    let _ = app.update(Message::PromptAccepted);
    assert!(app.app.prompt.is_none(), "accepting closes the prompt");
}

/// A "new branch" prompt, as the sidebar raises it.
fn new_branch_prompt(checkout: bool) -> Prompt {
    Prompt {
        kind: PromptKind::NewBranch {
            from: hidegit_core::ops::StartPoint::Head,
            checkout,
        },
        title: "New branch".to_owned(),
        confirm_label: "Create".to_owned(),
        fields: vec![crate::state::PromptField::new("Name", "feat/something")],
    }
}

#[test]
fn a_prompt_accepted_empty_does_nothing_at_all() {
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(true))));

    assert!(
        !app.app.prompt.as_ref().unwrap().is_ready(),
        "the button is unavailable, and Enter must not act either"
    );
    assert!(action_of(&app).is_none(), "nothing to attempt");

    let _ = app.update(Message::PromptAccepted);
    assert!(app.app.prompt.is_none(), "it still closes");
}

#[test]
fn a_name_typed_with_stray_whitespace_is_trimmed_before_it_reaches_git() {
    // Git refuses a ref name with a trailing space, and the refusal would be
    // about whitespace the user cannot see.
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(false))));
    let _ = app.update(Message::PromptChanged(0, "  feat/spaced  ".to_owned()));

    match action_of(&app) {
        Some(RepoMessage::BranchCreateRequested { name, from }) => {
            assert_eq!(name, "feat/spaced");
            assert_eq!(from, hidegit_core::ops::StartPoint::Head);
        }
        other => panic!("expected a create, got {other:?}"),
    }
}

#[test]
fn a_name_that_is_only_whitespace_is_not_a_name() {
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(true))));
    let _ = app.update(Message::PromptChanged(0, "   ".to_owned()));

    assert!(!app.app.prompt.as_ref().unwrap().is_ready());
    assert!(action_of(&app).is_none());
}

#[test]
fn renaming_a_branch_to_the_name_it_already_has_is_nothing_to_do() {
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(rename_prompt("main"))));

    // The field opens prefilled, so accepting without typing means "no
    // change" — not a failure to report, just nothing.
    assert!(
        app.app.prompt.as_ref().unwrap().is_ready(),
        "prefilled, so the button is available"
    );
    assert!(action_of(&app).is_none());
}

#[test]
fn a_new_branch_that_is_checked_out_is_one_command_not_two() {
    // `git switch --create` is atomic. Creating and then switching would show
    // an intermediate state and could half-fail.
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(true))));
    let _ = app.update(Message::PromptChanged(0, "feat/graph".to_owned()));

    match action_of(&app) {
        Some(RepoMessage::CheckoutRequested(CheckoutTarget::NewBranch { name, from })) => {
            assert_eq!(name, "feat/graph");
            assert_eq!(from, hidegit_core::ops::StartPoint::Head);
        }
        other => panic!("expected one atomic checkout, got {other:?}"),
    }
}

#[test]
fn a_clone_prompt_produces_a_clone_even_with_no_repository_open() {
    // Cloning is the one action that has to work from the welcome screen, so it
    // must not be routed through the active repository.
    let mut app = Hidegit::default();
    assert!(app.app.active.is_none());

    let _ = app.update(Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::Clone,
        title: "Clone a repository".to_owned(),
        confirm_label: "Choose a folder…".to_owned(),
        fields: vec![crate::state::PromptField::new("URL", "…")],
    })));
    let _ = app.update(Message::PromptChanged(
        0,
        "https://example.invalid/repo.git".to_owned(),
    ));

    let prompt = app.app.prompt.clone().expect("a prompt is up");
    match app.prompt_action(&prompt) {
        Some(Message::CloneRequested(url)) => {
            assert_eq!(url, "https://example.invalid/repo.git");
        }
        other => panic!("expected a clone, got {other:?}"),
    }
}

#[test]
fn a_stash_prompt_may_be_accepted_with_nothing_typed() {
    // Git writes its own `WIP on …`, so requiring a message would be hideGit
    // inventing a rule Git does not have.
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::StashPush {
            include_untracked: true,
        },
        title: "Stash changes".to_owned(),
        confirm_label: "Stash".to_owned(),
        fields: vec![crate::state::PromptField::new("Message (optional)", "…")],
    })));

    let prompt = app.app.prompt.clone().expect("a prompt is up");
    assert!(
        prompt.is_ready(),
        "the button is available with nothing typed"
    );

    match app.prompt_action(&prompt) {
        Some(Message::Repo(
            0,
            RepoMessage::StashRequested(StashOp::Push {
                message,
                include_untracked,
            }),
        )) => {
            assert_eq!(message, None, "no message means Git writes its own");
            assert!(include_untracked);
        }
        other => panic!("expected a stash, got {other:?}"),
    }
}

#[test]
fn a_pull_request_needs_a_title_and_no_description() {
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::NewPullRequest {
            head: "feature".to_owned(),
            base: "main".to_owned(),
        },
        title: String::new(),
        confirm_label: String::new(),
        fields: vec![crate::state::PromptField::new("", ""); 2],
    })));
    assert!(!app.app.prompt.as_ref().unwrap().is_ready());
    let _ = app.update(Message::PromptChanged(0, "Why".to_owned()));
    let prompt = app.app.prompt.clone().unwrap();
    assert!(prompt.is_ready());
    let action = app.prompt_action(&prompt);
    assert!(
        matches!(&action, Some(Message::Repo(0, RepoMessage::PrCreateRequested { title, body, .. }))
            if title == "Why" && body.is_empty()),
        "{action:?}"
    );
}

#[test]
fn every_other_prompt_needs_all_of_its_fields() {
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::AddRemote,
        title: "Add a remote".to_owned(),
        confirm_label: "Add".to_owned(),
        fields: vec![
            crate::state::PromptField::new("Name", "origin"),
            crate::state::PromptField::new("URL", "…"),
        ],
    })));
    let _ = app.update(Message::PromptChanged(0, "origin".to_owned()));

    let prompt = app.app.prompt.clone().expect("a prompt is up");
    assert!(
        !prompt.is_ready(),
        "a remote with no URL is not a remote to add"
    );

    let _ = app.update(Message::PromptChanged(
        1,
        "https://example.invalid/repo.git".to_owned(),
    ));
    let prompt = app.app.prompt.clone().unwrap();
    assert!(prompt.is_ready());

    match app.prompt_action(&prompt) {
        Some(Message::Repo(0, RepoMessage::RemoteAddRequested { name, url })) => {
            assert_eq!(name, "origin");
            assert_eq!(url, "https://example.invalid/repo.git");
        }
        other => panic!("expected an add, got {other:?}"),
    }
}

#[test]
fn a_lightweight_tag_prompt_sends_no_message() {
    let mut app = app_with(1);
    let _ = app.update(Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::NewTag {
            at: hidegit_core::ops::StartPoint::Head,
            annotated: false,
        },
        title: "New tag".to_owned(),
        confirm_label: "Create".to_owned(),
        fields: vec![crate::state::PromptField::new("Name", "v1.0.0")],
    })));
    let _ = app.update(Message::PromptChanged(0, "v1.0.0".to_owned()));

    let prompt = app.app.prompt.clone().unwrap();
    match app.prompt_action(&prompt) {
        Some(Message::Repo(0, RepoMessage::TagCreateRequested { name, message, .. })) => {
            assert_eq!(name, "v1.0.0");
            assert_eq!(message, None, "lightweight means no object and no message");
        }
        other => panic!("expected a tag, got {other:?}"),
    }
}
