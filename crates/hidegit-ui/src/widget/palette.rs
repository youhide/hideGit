//! The command palette.
//!
//! One box and a list: type a fragment, press Enter. It exists because a
//! shortcut you have not learnt yet and a menu you have to hunt through are the
//! two ways an action goes unused, and a palette is neither — you search for the
//! word you already have in mind.
//!
//! Commands are the same actions the rest of the interface dispatches, not a
//! second implementation of them. Each row carries the chord that also runs it,
//! where there is one, so using the palette teaches the shortcut rather than
//! competing with it.

use iced::widget::{Space, column, container, row, scrollable, text, text_input};
use iced::{Center, Fill, Font, Length};

use crate::Element;
pub use crate::commands::{COMMANDS, Command, matching};
use crate::i18n::Catalogue;
use crate::message::Message;
use crate::state::{COMMAND_FIELD_ID, CommandPalette};
use crate::theme::Palette;
use crate::widget::common;

pub fn view<'a>(
    state: &'a CommandPalette,
    active: Option<usize>,
    keymap: &'a crate::keymap::Keymap,
    strings: &'a Catalogue,
    palette: &'a Palette,
) -> Element<'a, Message> {
    let matches = matching(&state.query, active, strings);

    let panel = container(
        column![
            container(
                text_input("Type a command…", &state.query)
                    .id(COMMAND_FIELD_ID)
                    .on_input(Message::PaletteQueryChanged)
                    .on_submit(Message::PaletteAccepted)
                    .size(14.0)
                    .padding(8)
            )
            .padding([8, 10]),
            common::divider(palette),
            container(results(&matches, state.selected, keymap, strings, palette)).height(Fill),
        ]
        .height(Fill),
    )
    .width(Length::Fixed(620.0))
    .height(Length::Fixed(420.0))
    .style(move |_| container::Style {
        background: Some(palette.surface.into()),
        border: iced::Border {
            color: palette.border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..container::Style::default()
    });

    container(panel)
        .center(Fill)
        .style(move |_| container::Style {
            background: Some(crate::theme::scrim(palette).into()),
            ..container::Style::default()
        })
        .into()
}

fn results<'a>(
    matches: &[&'static Command],
    selected: usize,
    keymap: &'a crate::keymap::Keymap,
    strings: &'a Catalogue,
    palette: &'a Palette,
) -> Element<'a, Message> {
    if matches.is_empty() {
        return container(
            text("Nothing matches that.")
                .size(12.0)
                .color(palette.muted),
        )
        .padding(14)
        .into();
    }

    let mut list = column![].spacing(1).padding([6, 6]);
    let mut section = "";

    for (at, command) in matches.iter().enumerate() {
        if command.section != section {
            section = command.section;
            list = list.push(Space::new().height(6));
            list = list.push(
                container(
                    text(strings.get(section))
                        .size(10.0)
                        .color(palette.muted)
                        .font(Font {
                            weight: iced::font::Weight::Semibold,
                            ..Font::DEFAULT
                        }),
                )
                .padding([0, 8]),
            );
        }

        let chosen = at == selected;
        let mut line = row![
            text(strings.get(command.title))
                .size(13.0)
                .color(palette.text)
        ]
        .align_y(Center)
        .spacing(8);

        // The chord it answers to now, which is not its default if the file
        // moved it — or gave it one it never had.
        if let Some(chord) = keymap.chord_for(command) {
            line = line.push(Space::new().width(Fill));
            line = line.push(
                text(crate::shortcuts::chord_label(chord))
                    .size(11.0)
                    .color(palette.muted)
                    .font(Font::MONOSPACE),
            );
        }

        list = list.push(container(line).width(Fill).padding([5, 8]).style(move |_| {
            container::Style {
                background: chosen.then(|| palette.selection.into()),
                border: iced::Border {
                    radius: 3.0.into(),
                    ..iced::Border::default()
                },
                ..container::Style::default()
            }
        }));
    }

    scrollable(list).height(Fill).into()
}
