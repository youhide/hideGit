use super::*;

#[test]
fn shift_j_and_shift_k_step_hunks_like_the_unshifted_pair() {
    // UI_SPEC writes these as `J` / `K`. With Shift held, most layouts have
    // a toolkit report the *shifted* character, so an exact comparison made the
    // documented binding do nothing at all.
    let shift = keyboard::Modifiers::SHIFT;
    let context = || KeyContext {
        active: Some(0),
        ..KeyContext::default()
    };

    for (key, step) in [("J", 1), ("K", -1)] {
        let pressed = keyboard::Key::Character(key.into());
        let message = shortcut(&pressed, shift, context());
        assert!(
            matches!(
                message,
                Message::Repo(0, RepoMessage::HunkStepped(n)) if n == step
            ),
            "Shift+{key} produced {message:?}"
        );
    }

    // And the unshifted pair still works, which is the binding people use.
    for (key, step) in [("j", 1), ("k", -1)] {
        let pressed = keyboard::Key::Character(key.into());
        assert!(matches!(
            shortcut(&pressed, keyboard::Modifiers::default(), context()),
            Message::Repo(0, RepoMessage::HunkStepped(n)) if n == step
        ));
    }
}

#[test]
fn cmd_f_opens_the_search_and_cmd_shift_f_still_fetches() {
    let f = keyboard::Key::Character("f".into());
    let command = keyboard::Modifiers::COMMAND;
    let command_shift = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;

    assert!(matches!(
        shortcut(
            &f,
            command,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::SearchRequested)
    ));
    // The shifted form has fetched every remote since M3 and must keep it.
    assert!(matches!(
        shortcut(
            &f,
            command_shift,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::FetchRequested)
    ));
    // With Shift held, most layouts report the shifted character.
    let upper = keyboard::Key::Character("F".into());
    assert!(matches!(
        shortcut(
            &upper,
            command_shift,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::FetchRequested)
    ));
}

#[test]
fn the_search_owns_the_keyboard_and_the_arrows_drive_the_list() {
    let down = keyboard::Key::Named(keyboard::key::Named::ArrowDown);
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
    let j = keyboard::Key::Character("j".into());
    let none = keyboard::Modifiers::default();

    assert!(matches!(
        shortcut(
            &down,
            none,
            KeyContext {
                active: Some(0),
                searching: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::SearchStepped(1))
    ));
    assert!(matches!(
        shortcut(
            &escape,
            none,
            KeyContext {
                active: Some(0),
                searching: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::SearchDismissed)
    ));
    // A bare letter belongs to the box being typed into, not to the hunks
    // behind the panel.
    assert!(matches!(
        shortcut(
            &j,
            none,
            KeyContext {
                active: Some(0),
                searching: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::ToastDismissed(_)
    ));
}

#[test]
fn the_settings_panel_opens_on_its_shortcut_and_closes_on_escape() {
    // `Cmd+,` has been in the shortcut table since M1 with nothing behind
    // it, and the light theme was unreachable without editing a file the
    // application never creates.
    let mut app = app_with(3);
    let comma = keyboard::Key::Character(",".into());
    assert!(matches!(
        shortcut(
            &comma,
            keyboard::Modifiers::COMMAND,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::SettingsRequested
    ));

    let _ = app.update(Message::SettingsRequested);
    assert!(app.app.settings_open);

    let _ = app.update(Message::SettingsDismissed);
    assert!(!app.app.settings_open);
}

// ---- remapped shortcuts ----------------------------------------------

#[test]
fn a_remapped_chord_reaches_the_keyboard_and_the_old_one_stops() {
    // The whole feature, at the layer that decides: an explicit line in the
    // file beats a default, and the default it replaced goes quiet.
    let keymap = crate::keymap::Keymap::parse([("push", "Cmd+U")]);
    let cx = KeyContext {
        active: Some(0),
        ..KeyContext::default()
    };
    let u = keyboard::Key::Character("u".into());

    assert!(matches!(
        bound(&keymap, &u, keyboard::Modifiers::COMMAND, cx),
        Message::Repo(0, RepoMessage::PushRequested { .. })
    ));
    assert!(matches!(
        bound(
            &keymap,
            &u,
            keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
            cx
        ),
        Message::ToastDismissed(_)
    ));
}

#[test]
fn an_untouched_binding_is_unaffected_by_a_remap_of_something_else() {
    let keymap = crate::keymap::Keymap::parse([("push", "Cmd+U")]);
    let cx = KeyContext {
        active: Some(0),
        ..KeyContext::default()
    };
    let f = keyboard::Key::Character("f".into());

    assert!(matches!(
        bound(
            &keymap,
            &f,
            keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
            cx
        ),
        Message::Repo(0, RepoMessage::FetchRequested)
    ));
}

#[test]
fn a_remap_cannot_take_a_key_a_panel_owns() {
    // Esc closing a panel is how you get *out*. A config file that can
    // strand you inside one can lock you out of the application.
    let keymap = crate::keymap::Keymap::parse([("push", "Esc")]);
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);

    for cx in [
        KeyContext {
            active: Some(0),
            settings_open: true,
            ..KeyContext::default()
        },
        KeyContext {
            active: Some(0),
            palette_open: true,
            ..KeyContext::default()
        },
        KeyContext {
            active: Some(0),
            searching: Some(0),
            ..KeyContext::default()
        },
    ] {
        assert!(
            !matches!(
                bound(&keymap, &escape, keyboard::Modifiers::default(), cx),
                Message::Repo(0, RepoMessage::PushRequested { .. })
            ),
            "a panel kept its own Escape"
        );
    }
}

#[test]
fn a_bare_remap_does_not_fire_while_a_message_is_being_typed() {
    // The same rule the built-in bindings follow — and the reason a
    // modified remap still works mid-message, which is when Push is wanted.
    let keymap = crate::keymap::Keymap::parse([("push", "Q"), ("pull", "Cmd+Y")]);
    let cx = KeyContext {
        active: Some(0),
        editing: true,
        ..KeyContext::default()
    };

    assert!(matches!(
        bound(
            &keymap,
            &keyboard::Key::Character("q".into()),
            keyboard::Modifiers::default(),
            cx
        ),
        Message::ToastDismissed(_)
    ));
    assert!(matches!(
        bound(
            &keymap,
            &keyboard::Key::Character("y".into()),
            keyboard::Modifiers::COMMAND,
            cx
        ),
        Message::Repo(0, RepoMessage::PullRequested)
    ));
}

#[test]
fn a_shortcut_line_that_could_not_be_used_is_said_on_screen() {
    let (app, _) = Hidegit::new(
        Vec::new(),
        Vec::new(),
        hidegit_forge::AlertPrefs::default(),
        crate::theme::Theme::DARK_NAME,
        crate::theme::Custom::default(),
        crate::keymap::Keymap::parse([("shove", "Cmd+U")]),
        crate::i18n::Catalogue::default(),
    );

    let toast = app
        .app
        .toasts
        .first()
        .expect("a shortcut that was ignored has to be visible");
    assert!(toast.summary.contains("shove"), "{:?}", toast.summary);
}

// ---- chords ----------------------------------------------------------

#[test]
fn g_then_w_goes_to_the_working_directory() {
    let mut app = app_with(1);
    let g = keyboard::Key::Character("g".into());
    let w = keyboard::Key::Character("w".into());
    let none = keyboard::Modifiers::default();
    let cx = |chord| KeyContext {
        active: Some(0),
        chord,
        ..KeyContext::default()
    };

    // `G` alone does nothing but arm the next key.
    assert!(matches!(
        shortcut(&g, none, cx(None)),
        Message::ChordStarted('g')
    ));
    let _ = app.update(Message::ChordStarted('g'));
    assert_eq!(app.app.chord, Some('g'));

    let resolved = shortcut(&w, none, cx(Some('g')));
    let Message::ChordResolved(inner) = resolved else {
        panic!("got {resolved:?}");
    };
    assert!(matches!(
        *inner,
        Message::Repo(0, RepoMessage::Selected(Selection::WorkingDirectory))
    ));

    // And resolving it both clears the prefix and runs what it meant.
    let sent = tests::drive::update_and_drive(&mut app, Message::ChordResolved(inner));
    assert_eq!(app.app.chord, None);
    assert!(
        matches!(
            sent.first(),
            Some(Message::Repo(
                0,
                RepoMessage::Selected(Selection::WorkingDirectory)
            ))
        ),
        "got {sent:?}"
    );
}

#[test]
fn a_key_that_completes_nothing_cancels_instead_of_acting() {
    // Otherwise `G` then `J` would step a hunk *and* leave the chord armed,
    // so the key after that would be read as the second half of a chord
    // nobody is still typing.
    let mut app = app_with(1);
    let j = keyboard::Key::Character("j".into());
    let cx = KeyContext {
        active: Some(0),
        chord: Some('g'),
        ..KeyContext::default()
    };

    assert!(matches!(
        shortcut(&j, keyboard::Modifiers::default(), cx),
        Message::ChordCancelled
    ));

    let _ = app.update(Message::ChordStarted('g'));
    let _ = app.update(Message::ChordCancelled);
    assert_eq!(app.app.chord, None);
}

#[test]
fn a_chord_survives_anything_that_is_not_a_keystroke() {
    // A poll landing or a page arriving between `G` and `W` must not eat
    // the chord — which is why the prefix is cleared by the key that
    // completes it rather than by every message that passes through.
    let mut app = app_with(1);
    let _ = app.update(Message::ChordStarted('g'));

    let _ = app.update(Message::Repo(0, RepoMessage::PrsRefreshRequested));

    assert_eq!(app.app.chord, Some('g'), "still armed");
}

#[test]
fn the_chord_prefix_does_not_fire_while_a_message_is_being_typed() {
    // `G` is bare, so it is guarded the way `J` and `K` are: without this,
    // typing "Go to sleep" into a commit message arms a chord and the `o`
    // after it cancels one.
    let g = keyboard::Key::Character("g".into());

    assert!(matches!(
        shortcut(
            &g,
            keyboard::Modifiers::default(),
            KeyContext {
                active: Some(0),
                editing: true,
                ..KeyContext::default()
            }
        ),
        Message::ToastDismissed(_)
    ));
}

#[test]
fn every_chord_the_palette_prints_is_one_the_reference_lists() {
    // Two tables naming the same bindings. This is what stops the palette
    // teaching a chord the keyboard does not have.
    let listed: std::collections::BTreeSet<&str> = crate::shortcuts::REFERENCE
        .iter()
        .flat_map(|group| group.bindings)
        .flat_map(|binding| binding.chords)
        .copied()
        .collect();

    for command in crate::commands::COMMANDS {
        if let Some(chord) = command.chord {
            assert!(
                listed.contains(chord),
                "“{}” prints {chord}, which no binding has",
                command.title
            );
        }
    }
}

#[test]
fn cmd_p_opens_the_palette_and_cmd_shift_p_still_pulls() {
    // The one collision worth checking: match arms are tried in order and
    // the unshifted arm matches a shifted press too.
    let p = keyboard::Key::Character("p".into());
    let command = keyboard::Modifiers::COMMAND;
    let command_shift = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;
    let cx = KeyContext {
        active: Some(0),
        ..KeyContext::default()
    };

    assert!(matches!(
        shortcut(&p, command, cx),
        Message::PaletteRequested
    ));
    assert!(matches!(
        shortcut(&p, command_shift, cx),
        Message::Repo(0, RepoMessage::PullRequested)
    ));
}

// ---- the shortcut reference, and keeping it honest -------------------

/// One chord as written in the reference, as a key and its modifiers.
fn parse_chord(chord: &str) -> (keyboard::Key, keyboard::Modifiers) {
    use keyboard::key::{Key, Named};

    let mut modifiers = keyboard::Modifiers::default();
    let mut key = None;

    for part in chord.split('+') {
        match part {
            "Cmd" => modifiers |= keyboard::Modifiers::COMMAND,
            "Shift" => modifiers |= keyboard::Modifiers::SHIFT,
            "Enter" => key = Some(Key::Named(Named::Enter)),
            "Esc" => key = Some(Key::Named(Named::Escape)),
            "Space" => key = Some(Key::Named(Named::Space)),
            "Tab" => key = Some(Key::Named(Named::Tab)),
            "Backspace" => key = Some(Key::Named(Named::Backspace)),
            "Up" => key = Some(Key::Named(Named::ArrowUp)),
            "Down" => key = Some(Key::Named(Named::ArrowDown)),
            "PageUp" => key = Some(Key::Named(Named::PageUp)),
            "PageDown" => key = Some(Key::Named(Named::PageDown)),
            one => {
                assert_eq!(one.chars().count(), 1, "unparsed chord part “{one}”");
                key = Some(Key::Character(one.to_lowercase()));
            }
        }
    }

    (key.expect("a chord names a key"), modifiers)
}

/// A chord written back out in one form, so two spellings of the same
/// binding compare equal.
///
/// Shift is dropped when the unshifted press does the same thing: `Shift+J`
/// and `J` are one binding, because with Shift held the character that
/// reports is the shifted one on most layouts. `Cmd+Shift+U` keeps it,
/// because `Cmd+U` is not bound to that.
fn canonical(key: &keyboard::Key, modifiers: keyboard::Modifiers, cx: KeyContext) -> String {
    use keyboard::key::{Key, Named};

    let mut modifiers = modifiers;
    if modifiers.shift() {
        let unshifted = modifiers - keyboard::Modifiers::SHIFT;
        if format!("{:?}", shortcut(key, unshifted, cx))
            == format!("{:?}", shortcut(key, modifiers, cx))
        {
            modifiers = unshifted;
        }
    }

    let name = match key {
        Key::Character(c) => c.to_uppercase(),
        Key::Named(Named::Enter) => "Enter".to_owned(),
        Key::Named(Named::Escape) => "Esc".to_owned(),
        Key::Named(Named::Space) => "Space".to_owned(),
        Key::Named(Named::Tab) => "Tab".to_owned(),
        Key::Named(Named::Backspace) => "Backspace".to_owned(),
        Key::Named(Named::ArrowUp) => "Up".to_owned(),
        Key::Named(Named::ArrowDown) => "Down".to_owned(),
        Key::Named(Named::PageUp) => "PageUp".to_owned(),
        Key::Named(Named::PageDown) => "PageDown".to_owned(),
        other => format!("{other:?}"),
    };

    let mut out = String::new();
    if modifiers.command() {
        out.push_str("Cmd+");
    }
    if modifiers.shift() {
        out.push_str("Shift+");
    }
    out.push_str(&name);
    out
}

/// Every chord worth trying: the keys a keyboard has, against the modifier
/// combinations hideGit binds.
fn every_candidate_chord() -> Vec<(keyboard::Key, keyboard::Modifiers)> {
    use keyboard::key::{Key, Named};

    let named = [
        Named::Enter,
        Named::Escape,
        Named::Space,
        Named::Tab,
        Named::Backspace,
        Named::Delete,
        Named::ArrowUp,
        Named::ArrowDown,
        Named::ArrowLeft,
        Named::ArrowRight,
        Named::PageUp,
        Named::PageDown,
        Named::Home,
        Named::End,
    ];
    let characters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\
                      0123456789,./;'[]\\-=`<>?:\"{}|_+)(*&^%$#@!~";
    let combinations = [
        keyboard::Modifiers::default(),
        keyboard::Modifiers::SHIFT,
        keyboard::Modifiers::COMMAND,
        keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
    ];

    let mut chords = Vec::new();
    for modifiers in combinations {
        for name in named {
            chords.push((Key::Named(name), modifiers));
        }
        for c in characters.chars() {
            chords.push((Key::Character(c.to_string()), modifiers));
        }
    }
    chords
}

/// What the keyboard actually does in a context, as canonical chords.
fn bound_in(cx: KeyContext) -> std::collections::BTreeSet<String> {
    every_candidate_chord()
        .into_iter()
        .filter(|(key, modifiers)| {
            // `ChordCancelled` is the way out of a half-typed chord, not a
            // binding: after `G`, every key that is not `W` produces it,
            // and listing all of them would say nothing.
            !matches!(
                shortcut(key, *modifiers, cx),
                Message::ToastDismissed(id) if id == u64::MAX
            ) && !matches!(shortcut(key, *modifiers, cx), Message::ChordCancelled)
        })
        .map(|(key, modifiers)| canonical(&key, modifiers, cx))
        .collect()
}

/// What the reference claims about a context, as canonical chords.
fn listed_in(context: crate::shortcuts::Context) -> std::collections::BTreeSet<String> {
    let cx = KeyContext {
        active: Some(0),
        open_repos: 9,
        ..KeyContext::default()
    };

    crate::shortcuts::REFERENCE
        .iter()
        .flat_map(|group| group.bindings)
        .filter(|binding| binding.context == context)
        .flat_map(|binding| binding.chords)
        .map(|chord| {
            let (key, modifiers) = parse_chord(chord);
            canonical(&key, modifiers, cx)
        })
        .collect()
}

#[test]
fn the_reference_and_the_keyboard_agree_in_both_directions() {
    // The whole reason the reference is a table rather than prose. A row
    // for a binding that does not exist fails here, and so does a binding
    // added without a row — a reference that quietly drifts is worse than
    // none, because it is believed.
    use crate::shortcuts::Context;

    let screen = KeyContext {
        active: Some(0),
        open_repos: 9,
        ..KeyContext::default()
    };
    assert_eq!(bound_in(screen), listed_in(Context::Screen));

    let searching = KeyContext {
        active: Some(0),
        searching: Some(0),
        ..KeyContext::default()
    };
    assert_eq!(bound_in(searching), listed_in(Context::Search));

    let palette = KeyContext {
        active: Some(0),
        palette_open: true,
        ..KeyContext::default()
    };
    assert_eq!(bound_in(palette), listed_in(Context::Command));

    let planning = KeyContext {
        active: Some(0),
        planning: Some(Planning {
            index: 0,
            selected: 1,
            last: 2,
        }),
        ..KeyContext::default()
    };
    assert_eq!(bound_in(planning), listed_in(Context::Plan));

    let chord = KeyContext {
        active: Some(0),
        chord: Some('g'),
        ..KeyContext::default()
    };
    assert_eq!(bound_in(chord), listed_in(Context::Chord));

    for panel in [
        KeyContext {
            active: Some(0),
            settings_open: true,
            ..KeyContext::default()
        },
        KeyContext {
            active: Some(0),
            shortcuts_open: true,
            ..KeyContext::default()
        },
    ] {
        assert_eq!(bound_in(panel), listed_in(Context::Panel));
    }
}

#[test]
fn a_row_that_stands_for_one_chord_prints_that_chord() {
    // The two fields can only differ where a row deliberately covers
    // several presses — the nine tab keys, or the two characters a layout
    // reports for the same physical key.
    for binding in crate::shortcuts::REFERENCE
        .iter()
        .flat_map(|group| group.bindings)
    {
        if binding.chords.len() == 1 {
            assert_eq!(
                binding.shown, binding.chords[0],
                "“{}” prints one thing and means another",
                binding.what
            );
        }
    }
}

#[test]
fn cmd_slash_opens_the_reference_and_escape_closes_it() {
    let mut app = app_with(1);
    let slash = keyboard::Key::Character("/".into());

    assert!(matches!(
        shortcut(
            &slash,
            keyboard::Modifiers::COMMAND,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::ShortcutsRequested
    ));

    let _ = app.update(Message::ShortcutsRequested);
    assert!(app.app.shortcuts_open);

    let _ = app.update(Message::ShortcutsDismissed);
    assert!(!app.app.shortcuts_open);
}

#[test]
fn the_reference_is_closed_before_the_settings_panel_behind_it() {
    // It can be opened from in front of settings, so Escape has to close
    // the one on top or the panel underneath disappears first.
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);

    assert!(matches!(
        shortcut(
            &escape,
            keyboard::Modifiers::default(),
            KeyContext {
                active: Some(0),
                settings_open: true,
                shortcuts_open: true,
                ..KeyContext::default()
            }
        ),
        Message::ShortcutsDismissed
    ));
}

#[test]
fn the_open_panel_owns_the_keyboard() {
    // Otherwise `j` steps through hunks behind it, the way it would behind
    // any other layer over the screen.
    let j = keyboard::Key::Character("j".into());
    let none = keyboard::Modifiers::default();

    assert!(matches!(
        shortcut(
            &j,
            none,
            KeyContext {
                active: Some(0),
                settings_open: true,
                ..KeyContext::default()
            }
        ),
        Message::ToastDismissed(_)
    ));
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
    assert!(matches!(
        shortcut(
            &escape,
            none,
            KeyContext {
                active: Some(0),
                settings_open: true,
                ..KeyContext::default()
            }
        ),
        Message::SettingsDismissed
    ));
}

#[test]
fn the_sheet_keys_are_bound_on_the_modal_layer() {
    let down = keyboard::Key::Named(keyboard::key::Named::ArrowDown);
    let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
    let tab = keyboard::Key::Named(keyboard::key::Named::Tab);

    assert!(matches!(
        modal_shortcut(&down, Modal::Sheet),
        Message::SheetStepped(1)
    ));
    assert!(matches!(
        modal_shortcut(&enter, Modal::Sheet),
        Message::SheetAccepted
    ));
    // A two-field prompt was otherwise reachable only with a mouse: the
    // global `Tab` cycles panes, and modals swallow what they do not name.
    assert!(matches!(
        modal_shortcut(&tab, Modal::Prompt),
        Message::PromptFieldStepped
    ));
}

#[test]
fn the_number_keys_switch_tabs_and_stop_at_the_last() {
    let two = KeyContext {
        open_repos: 3,
        ..KeyContext::default()
    };
    let digit = |d: &str| keyboard::Key::Character(d.into());
    let command = keyboard::Modifiers::COMMAND;

    assert!(matches!(
        shortcut(&digit("2"), command, two),
        Message::RepositorySelected(1)
    ));
    // Past the last tab does nothing rather than clamping: `4` and `3` are
    // adjacent keys, and landing somewhere unintended is worse.
    assert!(matches!(
        shortcut(&digit("4"), command, two),
        Message::ToastDismissed(_)
    ));
}

#[test]
fn space_asks_about_focus_rather_than_staging_outright() {
    // Focus is known only to the field that has it, and `editing` only turns
    // true once a key has arrived, so a click into the message field
    // followed by `Space` would otherwise stage a file.
    let space = keyboard::Key::Named(keyboard::key::Named::Space);
    assert!(matches!(
        shortcut(
            &space,
            keyboard::Modifiers::default(),
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::StageToggleRequested)
    ));
}

#[test]
fn the_commit_and_push_shortcut_is_checked_before_the_plain_one() {
    // Both are `Cmd`+`Enter`; without the shifted arm first the plain one
    // would swallow it and the push would never happen.
    let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
    let command_shift = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;

    assert!(matches!(
        shortcut(
            &enter,
            command_shift,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::CommitAndPushRequested)
    ));
    assert!(matches!(
        shortcut(
            &enter,
            keyboard::Modifiers::COMMAND,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::CommitRequested)
    ));
}

#[test]
fn the_bracket_keys_step_between_conflicts() {
    let command = keyboard::Modifiers::COMMAND;
    let close = keyboard::Key::Character("]".into());
    let open = keyboard::Key::Character("[".into());

    assert!(matches!(
        shortcut(
            &close,
            command,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::ConflictStepped(1))
    ));
    assert!(matches!(
        shortcut(
            &open,
            command,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::ConflictStepped(-1))
    ));
}

#[test]
fn a_focused_text_field_swallows_the_bare_letter_shortcuts() {
    // Presses arrive from the whole window and `j`/`k` are bound unmodified, so
    // without this, typing a commit message steps through hunks.
    let j = keyboard::Key::Character("j".into());
    let space = keyboard::Key::Named(keyboard::key::Named::Space);
    let mods = keyboard::Modifiers::default();

    assert!(matches!(
        shortcut(
            &j,
            mods,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::HunkStepped(1))
    ));
    assert!(matches!(
        shortcut(
            &j,
            mods,
            KeyContext {
                active: Some(0),
                editing: true,
                ..KeyContext::default()
            }
        ),
        Message::ToastDismissed(_)
    ));

    // `Space` is bound now, but it *asks* rather than acting: the `editing`
    // guard above is not enough for it, because a click into a field
    // followed by `Space` arrives before any keystroke has set the flag.
    // The answer comes back as `StageToggleResolved`.
    assert!(matches!(
        shortcut(
            &space,
            mods,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::StageToggleRequested)
    ));
    // And while the flag *is* set, it never even asks.
    assert!(matches!(
        shortcut(
            &space,
            mods,
            KeyContext {
                active: Some(0),
                editing: true,
                ..KeyContext::default()
            }
        ),
        Message::ToastDismissed(_)
    ));
}

#[test]
fn a_command_shortcut_still_works_while_typing() {
    // `Cmd+Enter` has to commit from inside the message field, which is
    // where the user's hands already are.
    let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
    let command = keyboard::Modifiers::COMMAND;

    assert!(matches!(
        shortcut(
            &enter,
            command,
            KeyContext {
                active: Some(0),
                editing: true,
                ..KeyContext::default()
            }
        ),
        Message::Repo(0, RepoMessage::CommitRequested)
    ));
}

#[test]
fn the_remote_shortcuts_are_all_modified_so_they_work_while_typing() {
    // `Cmd+Shift+U` is wanted precisely while a commit message is being
    // written, and the `editing` guard only lets modified keys through.
    let mods = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;

    for (character, expected) in [("f", "Fetch"), ("p", "Pull"), ("u", "Push")] {
        let key = keyboard::Key::Character(character.into());
        let message = shortcut(
            &key,
            mods,
            KeyContext {
                active: Some(0),
                editing: true,
                ..KeyContext::default()
            },
        );
        let described = format!("{message:?}");
        assert!(
            described.contains(expected),
            "{character} while editing should still {expected}, got {described}"
        );
    }
}

#[test]
fn the_remote_shortcuts_survive_a_layout_that_reports_a_capital() {
    // With Shift held, what arrives is whichever character the layout produces.
    let mods = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;
    let key = keyboard::Key::Character("U".into());

    let described = format!(
        "{:?}",
        shortcut(
            &key,
            mods,
            KeyContext {
                active: Some(0),
                ..KeyContext::default()
            }
        )
    );
    assert!(described.contains("Push"), "got {described}");
}

#[test]
fn cmd_shift_o_clones_rather_than_opening() {
    // Checked before the unshifted `o`, or the shortcut would open a picker.
    let mods = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;
    let described = format!(
        "{:?}",
        shortcut(
            &keyboard::Key::Character("o".into()),
            mods,
            KeyContext::default()
        )
    );
    assert!(described.contains("Clone"), "got {described}");

    let plain = format!(
        "{:?}",
        shortcut(
            &keyboard::Key::Character("o".into()),
            keyboard::Modifiers::COMMAND,
            KeyContext::default()
        )
    );
    assert!(plain.contains("OpenDialogRequested"), "got {plain}");
}

#[test]
fn a_modal_dialog_owns_the_keyboard() {
    // Staging something behind an unanswered "discard?" would be the worst
    // possible moment to act on a stray key.
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
    let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
    let space = keyboard::Key::Named(keyboard::key::Named::Space);

    assert!(matches!(
        modal_shortcut(&escape, Modal::Confirmation),
        Message::ConfirmationDismissed
    ));
    assert!(matches!(
        modal_shortcut(&enter, Modal::Confirmation),
        Message::ConfirmationAccepted
    ));
    assert!(matches!(
        modal_shortcut(&space, Modal::Confirmation),
        Message::ToastDismissed(_)
    ));
}

#[test]
fn each_modal_layer_answers_escape_and_enter_for_itself() {
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
    let enter = keyboard::Key::Named(keyboard::key::Named::Enter);

    assert!(matches!(
        modal_shortcut(&escape, Modal::Prompt),
        Message::PromptDismissed
    ));
    assert!(matches!(
        modal_shortcut(&enter, Modal::Prompt),
        Message::PromptAccepted
    ));
    assert!(matches!(
        modal_shortcut(&escape, Modal::Sheet),
        Message::SheetDismissed
    ));
    // A sheet still has no default action, but the guarantee moved: `Enter`
    // now asks the sheet what is highlighted, and a freshly opened sheet
    // highlights nothing. `a_sheet_opens_with_nothing_chosen_and_enter_does_nothing`
    // is where that is asserted now — it has to be, because binding `Enter`
    // to nothing at all is what made sheets mouse-only.
    assert!(matches!(
        modal_shortcut(&enter, Modal::Sheet),
        Message::SheetAccepted
    ));
}

#[test]
fn the_topmost_modal_is_the_one_that_owns_the_keyboard() {
    // A destructive sheet item raises a confirmation *over* the sheet, so
    // `Esc` has to back out of the question rather than the list behind it.
    let mut app = app_with(1);
    app.app.sheet = Some(crate::state::ActionSheet::new("feat/graph"));
    assert_eq!(app.modal_keys(), Some(Modal::Sheet));

    app.app.confirming = Some(Confirmation {
        title: "Delete feat/graph?".to_owned(),
        body: String::new(),
        confirm_label: "Delete".to_owned(),
        action: Box::new(Message::ToastDismissed(0)),
    });
    assert_eq!(app.modal_keys(), Some(Modal::Confirmation));
}

#[test]
fn command_o_opens_the_picker_from_anywhere() {
    let key = keyboard::Key::Character("o".into());
    let mods = keyboard::Modifiers::COMMAND;

    assert!(matches!(
        shortcut(&key, mods, KeyContext::default()),
        Message::OpenDialogRequested
    ));
}

#[test]
fn arrow_keys_do_nothing_when_no_repository_is_open() {
    let key = keyboard::Key::Named(keyboard::key::Named::ArrowDown);

    assert!(matches!(
        shortcut(&key, keyboard::Modifiers::default(), KeyContext::default()),
        Message::ToastDismissed(_)
    ));
}
