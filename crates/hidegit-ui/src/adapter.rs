//! Where hideGit's own types become iced's.
//!
//! `update`, the state and the messages know nothing about a toolkit, and this
//! is the only module that knows about both sides. It runs a [`Task`], starts
//! what [`Hidegit::running`] lists, and translates keys, colours and the theme.
//! The views in [`screen`](crate::screen) and [`widget`](crate::widget) are
//! iced's already and need only the colours.

use iced::advanced::widget::operation::focusable;
use iced::advanced::widget::{Id, operate};
use iced::{Subscription, mouse, window};

use crate::app::{Hidegit, Keys};
use crate::colour::Rgb;
use crate::keyboard::key::Named;
use crate::keyboard::{Key, Modifiers};
use crate::message::{LayoutMessage, Message, RepoMessage};
use crate::running::Running;
use crate::task::{Item, Task, UiRequest};
use crate::theme::Ring;
use crate::watcher;

/// The element type every view in this crate returns.
pub type Element<'a, Message> = iced::Element<'a, Message, iced::Theme, iced::Renderer>;

/// Runs what `update` asked for.
pub fn task(task: Task<Message>) -> iced::Task<Message> {
    let Some(items) = task.into_stream() else {
        return iced::Task::none();
    };

    // Each item is finished with before the next is looked at, so nothing in
    // `request` may wait on the user.
    iced::Task::stream(items).then(|item| match item {
        Item::Message(message) => iced::Task::done(message),
        Item::Request(asked) => request(asked),
    })
}

fn request(request: UiRequest) -> iced::Task<Message> {
    match request {
        UiRequest::Focus(field) => operate(focusable::focus::<()>(Id::new(field))).discard(),
        UiRequest::FocusNext => operate(focusable::focus_next::<()>()).discard(),
        // `find_focused` reports the focused *focusable* widget, and the only
        // focusables here are text inputs. `collect` is what makes the answer
        // arrive at all: the operation yields nothing when nothing is focused.
        UiRequest::IsTyping(reply) => {
            let mut reply = Some(reply);
            operate(focusable::find_focused())
                .collect()
                .then(move |focused: Vec<Id>| {
                    if let Some(reply) = reply.take() {
                        let _ = reply.send(!focused.is_empty());
                    }
                    iced::Task::none()
                })
        }
        UiRequest::Copy(text) => iced::clipboard::write(text),
        UiRequest::PickFolder { title, reply } => iced::Task::future(async move {
            // On its own, because it lasts for as long as the user takes and
            // the task that asked has to stay free to carry on meanwhile.
            tokio::spawn(async move {
                let picked = rfd::AsyncFileDialog::new()
                    .set_title(title)
                    .pick_folder()
                    .await;
                let _ = reply.send(picked.map(|folder| folder.path().to_path_buf()));
            });
        })
        .discard(),
    }
}

/// Everything that should be running, given what is on screen.
pub fn subscription(app: &Hidegit) -> Subscription<Message> {
    // Carried in the subscription's identity so every binding is resolved
    // against state the subscription already has, rather than round-tripping
    // through a message that would arrive a frame late.
    let keys = iced::keyboard::listen()
        .with(app.keys())
        .map(|(keys, event)| pressed(&keys, event));

    // Focus decides how often polling happens, so it has to be observed rather
    // than assumed. A minimised window asking every minute is the thing the
    // interval table exists to prevent.
    let focus = iced::event::listen_with(|event, _, _| match event {
        iced::Event::Window(window::Event::Focused) => Some(Message::WindowFocused(true)),
        iced::Event::Window(window::Event::Unfocused) => Some(Message::WindowFocused(false)),
        _ => None,
    });

    Subscription::batch(
        [keys, focus]
            .into_iter()
            .chain(app.running().into_iter().map(run)),
    )
}

fn run(running: Running) -> Subscription<Message> {
    match running {
        Running::Watch(target) => {
            Subscription::run_with(target, |target| watcher::changes(target.clone()))
        }
        // `with` rather than a capturing closure: iced requires `map`'s closure
        // to be zero-sized, and the interval is already part of the
        // subscription's identity through `every`.
        Running::Poll { index, every } => iced::time::every(every)
            .with(index)
            .map(|(index, _)| Message::Repo(index, RepoMessage::PrsRefreshRequested)),
        Running::Pointer => iced::event::listen_with(|event, _, _| match event {
            iced::Event::Mouse(mouse::Event::CursorMoved { position }) => Some(Message::Layout(
                LayoutMessage::Dragged(position.x, position.y),
            )),
            // Released anywhere, including outside the window: a drag that only
            // ended when the pointer came back would keep following it.
            iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                Some(Message::Layout(LayoutMessage::Released))
            }
            _ => None,
        }),
    }
}

fn pressed(keys: &Keys, event: iced::keyboard::Event) -> Message {
    match event {
        iced::keyboard::Event::KeyPressed {
            key, modifiers: m, ..
        } => keys.press(&named(key), modifiers(m)),
        _ => Message::ToastDismissed(u64::MAX),
    }
}

fn named(key: iced::keyboard::Key) -> Key {
    use iced::keyboard::key::Named as Theirs;

    match key {
        iced::keyboard::Key::Character(c) => Key::Character(c.to_string()),
        iced::keyboard::Key::Named(named) => Key::Named(match named {
            Theirs::Enter => Named::Enter,
            Theirs::Escape => Named::Escape,
            Theirs::Space => Named::Space,
            Theirs::Tab => Named::Tab,
            Theirs::Backspace => Named::Backspace,
            Theirs::Delete => Named::Delete,
            Theirs::ArrowUp => Named::ArrowUp,
            Theirs::ArrowDown => Named::ArrowDown,
            Theirs::ArrowLeft => Named::ArrowLeft,
            Theirs::ArrowRight => Named::ArrowRight,
            Theirs::PageUp => Named::PageUp,
            Theirs::PageDown => Named::PageDown,
            Theirs::Home => Named::Home,
            Theirs::End => Named::End,
            _ => return Key::Unidentified,
        }),
        iced::keyboard::Key::Unidentified => Key::Unidentified,
    }
}

fn modifiers(held: iced::keyboard::Modifiers) -> Modifiers {
    let mut modifiers = Modifiers::default();
    for (is_held, modifier) in [
        (held.shift(), Modifiers::SHIFT),
        (held.control(), Modifiers::CTRL),
        (held.alt(), Modifiers::ALT),
        (held.logo(), Modifiers::LOGO),
    ] {
        if is_held {
            modifiers |= modifier;
        }
    }
    modifiers
}

/// The theme iced's own widgets style themselves from.
pub fn theme(app: &Hidegit) -> iced::Theme {
    let theme = &app.app.theme;
    iced::Theme::custom(
        theme.name.clone(),
        iced::theme::Palette {
            background: theme.palette.background.into(),
            text: theme.palette.text.into(),
            primary: theme.palette.accent.into(),
            success: theme.palette.success.into(),
            warning: theme.palette.warning.into(),
            danger: theme.palette.danger.into(),
        },
    )
}

impl From<Rgb> for iced::Color {
    fn from(Rgb { r, g, b, a }: Rgb) -> Self {
        Self { r, g, b, a }
    }
}

impl From<iced::Color> for Rgb {
    fn from(iced::Color { r, g, b, a }: iced::Color) -> Self {
        Self { r, g, b, a }
    }
}

impl From<Rgb> for iced::Background {
    fn from(colour: Rgb) -> Self {
        Self::Color(colour.into())
    }
}

impl From<Rgb> for iced::widget::canvas::Fill {
    fn from(colour: Rgb) -> Self {
        iced::Color::from(colour).into()
    }
}

impl From<Ring> for iced::Border {
    fn from(ring: Ring) -> Self {
        Self {
            color: ring.color.into(),
            width: ring.width,
            radius: 0.0.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::widget::Operation;
    use iced::advanced::widget::operation::Focusable;
    use iced_runtime::Action;
    use iced_runtime::task::into_stream;

    struct Field {
        focused: bool,
    }

    impl Focusable for Field {
        fn is_focused(&self) -> bool {
            self.focused
        }

        fn focus(&mut self) {
            self.focused = true;
        }

        fn unfocus(&mut self) {
            self.focused = false;
        }
    }

    /// Asks whether anybody is typing, of a window with one field in it.
    fn is_typing(focused: bool) -> Vec<Message> {
        use futures::StreamExt as _;

        let question = Task::ask(UiRequest::IsTyping)
            .map(|typing| Message::Repo(0, RepoMessage::StageToggleResolved(!typing)));
        let actions = into_stream(task(question)).expect("a question is something to do");

        futures::executor::block_on(
            actions
                .filter_map(|action| async move {
                    match action {
                        Action::Output(message) => Some(message),
                        Action::Widget(mut operation) => {
                            operation.focusable(
                                Some(&Id::new("field")),
                                iced::Rectangle::default(),
                                &mut Field { focused },
                            );
                            let _ = operation.finish();
                            None
                        }
                        _ => None,
                    }
                })
                .collect(),
        )
    }

    #[test]
    fn asking_whether_anybody_is_typing_is_answered_either_way() {
        // The answer has to arrive when nothing is focused too, which is when
        // iced's own operation says nothing at all — and `Space` waits for it.
        for (focused, free) in [(true, false), (false, true)] {
            let messages = is_typing(focused);
            assert!(
                matches!(
                    messages.as_slice(),
                    [Message::Repo(0, RepoMessage::StageToggleResolved(answer))] if *answer == free
                ),
                "focused: {focused}, got {messages:?}"
            );
        }
    }

    #[test]
    fn a_task_that_does_nothing_starts_nothing() {
        assert!(into_stream(task(Task::none())).is_none());
    }

    #[test]
    fn the_command_modifier_is_the_same_one_on_both_sides() {
        use iced::keyboard::Modifiers as Theirs;

        assert_eq!(modifiers(Theirs::COMMAND), Modifiers::COMMAND);
        assert_eq!(
            modifiers(Theirs::COMMAND | Theirs::SHIFT),
            Modifiers::COMMAND | Modifiers::SHIFT
        );
        assert_eq!(modifiers(Theirs::empty()), Modifiers::default());
    }

    #[test]
    fn a_key_nothing_is_bound_to_still_arrives() {
        // After `G`, any key that does not finish the chord cancels it. One that
        // was dropped here would leave it armed.
        let f13 = iced::keyboard::Key::Named(iced::keyboard::key::Named::F13);
        assert_eq!(named(f13), Key::Unidentified);
        assert_eq!(
            named(iced::keyboard::Key::Character("U".into())),
            Key::Character("U".to_owned())
        );
    }
}
