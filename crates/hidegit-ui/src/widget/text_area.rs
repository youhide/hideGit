//! A multi-line text field that speaks text.
//!
//! iced's own `text_editor` reports every click and cursor movement as an action
//! the application has to apply to a buffer it holds, which would put the
//! toolkit's buffer in the state and its actions in the messages. This keeps
//! both here: the application says what the text is, and hears what it became.

use iced::advanced::text::highlighter::PlainText;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, renderer};
use iced::widget::text_editor::{self, Action, Content, Status, TextEditor};
use iced::{Event, Fill, Font, Length, Rectangle, Renderer, Size, Theme, mouse, window};

use crate::Element;
use crate::metrics;

type Editor<'a> = TextEditor<'a, PlainText, Action, Theme, Renderer>;

/// A field holding `text`, which calls `on_edit` with all of it after an edit.
///
/// Moving the cursor or selecting something is not an edit, and says nothing.
pub fn text_area<'a, Message: 'a>(
    text: &'a str,
    on_edit: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    Element::new(TextArea {
        text,
        on_edit: Box::new(on_edit),
    })
}

struct TextArea<'a, Message> {
    text: &'a str,
    on_edit: Box<dyn Fn(String) -> Message + 'a>,
}

/// What survives from one view to the next.
struct State {
    content: Content,
    /// The text the application last gave.
    given: String,
    /// The text this last reported, which the application may not have heard yet.
    reported: String,
    /// How the field was last drawn. `TextEditor` remembers this itself, but
    /// only for as long as it lives, and here that is one call.
    status: Status,
}

fn editor(content: &Content, status: Status) -> Editor<'_> {
    text_editor::TextEditor::new(content)
        .font(Font::MONOSPACE)
        .size(metrics::text::CODE)
        .height(Fill)
        .on_action(|action| action)
        .style(move |theme, _| text_editor::default(theme, status))
}

impl<Message> Widget<Message, Theme, Renderer> for TextArea<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            content: Content::with_text(self.text),
            given: self.text.to_owned(),
            reported: self.text.to_owned(),
            status: Status::Active,
        })
    }

    fn children(&self) -> Vec<Tree> {
        // The editor's own state — focus, clicks, the half-typed character of an
        // input method — does not depend on what is in it.
        let content = Content::new();
        let editor = editor(&content, Status::Active);
        vec![Tree {
            tag: editor.tag(),
            state: editor.state(),
            children: editor.children(),
        }]
    }

    fn diff(&self, tree: &mut Tree) {
        // Only when somebody else changed the text. Rebuilding the buffer for
        // the edit it just reported would send the cursor back to the start.
        //
        // The text it was given before is not a change either. A `responsive`
        // above this builds its contents again on every layout, from the state as
        // it was, so between two quick keys this is offered the text from before
        // the first one — and taking it would undo that key.
        let state = tree.state.downcast_mut::<State>();
        if state.given == self.text {
            return;
        }
        state.given = self.text.to_owned();
        if state.reported != self.text {
            state.content = Content::with_text(self.text);
            state.reported = self.text.to_owned();
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Fill, Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_ref::<State>();
        editor(&state.content, state.status).layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let inner = &mut tree.children[0];

        let mut actions = Vec::new();
        let mut local = Shell::new(&mut actions);
        editor(&state.content, state.status).update(
            inner, event, layout, cursor, renderer, clipboard, &mut local, viewport,
        );

        // Everything the editor asked for except its actions, which are dealt
        // with below. A captured event most of all: that is what stops a key
        // typed here from also being a shortcut.
        if local.is_event_captured() {
            shell.capture_event();
        }
        local.revalidate_layout(|| shell.invalidate_layout());
        shell.request_redraw_at(local.redraw_request());
        shell.request_input_method(local.input_method());

        let is_hovered = cursor.is_over(layout.bounds());
        let status = if inner
            .state
            .downcast_ref::<text_editor::State<PlainText>>()
            .is_focused()
        {
            Status::Focused { is_hovered }
        } else if is_hovered {
            Status::Hovered
        } else {
            Status::Active
        };
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            state.status = status;
        } else if state.status != status {
            shell.request_redraw();
        }

        if actions.is_empty() {
            return;
        }
        for action in actions {
            let edited = action.is_edit();
            state.content.perform(action);
            if edited {
                state.reported = state.content.text();
                shell.publish((self.on_edit)(state.reported.clone()));
            }
        }
        // The buffer is shaped during layout, so what just changed in it is not
        // drawable until there has been one.
        shell.invalidate_layout();
        shell.request_redraw();
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        editor(&state.content, state.status).draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        editor(&state.content, state.status).mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_ref::<State>();
        editor(&state.content, state.status).operate(
            &mut tree.children[0],
            layout,
            renderer,
            operation,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::text_editor::{Cursor, Position};

    fn area(text: &str) -> Element<'_, String> {
        text_area(text, |text| text)
    }

    #[test]
    fn the_cursor_survives_a_view_that_says_the_same_text() {
        // Every message rebuilds the view, including the ones about the text
        // this field just reported. A cursor that went back to the start each
        // time would type every word backwards.
        let mut tree = Tree::new(area("one"));
        let end = Cursor {
            position: Position { line: 0, column: 3 },
            selection: None,
        };
        tree.state.downcast_mut::<State>().content.move_to(end);

        tree.diff(area("one"));

        let state = tree.state.downcast_ref::<State>();
        assert_eq!(state.content.cursor().position.column, 3);
    }

    #[test]
    fn text_from_anywhere_else_replaces_what_was_there() {
        let mut tree = Tree::new(area("one"));
        tree.diff(area("two"));

        let state = tree.state.downcast_ref::<State>();
        assert_eq!(state.content.text(), "two");
    }
}
