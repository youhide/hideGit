//! The keyboard shortcut reference.
//!
//! Shortcuts that are only in a document nobody opens are shortcuts nobody
//! uses. This is the same table as `docs/UI_SPEC.md#keyboard-shortcuts`, on
//! `Cmd+/`, next to the thing it describes.

use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Center, Fill, Font, Length};

use crate::Element;
use crate::i18n::Catalogue;
use crate::message::Message;
use crate::shortcuts::{REFERENCE, chord_label};
use crate::theme::Palette;
use crate::widget::common;

pub fn view<'a>(
    keymap: &'a crate::keymap::Keymap,
    strings: &'a Catalogue,
    palette: &'a Palette,
) -> Element<'a, Message> {
    let panel = container(
        column![
            header(palette),
            common::divider(palette),
            container(scrollable(body(keymap, strings, palette)).height(Fill))
                .height(Fill)
                .padding([10, 16]),
            common::divider(palette),
            footer(palette),
        ]
        .height(Fill),
    )
    .width(Length::Fixed(560.0))
    .height(Length::Fixed(560.0))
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

fn header<'a>(palette: &'a Palette) -> Element<'a, Message> {
    container(
        text("Keyboard shortcuts")
            .size(14.0)
            .color(palette.text)
            .font(Font {
                weight: iced::font::Weight::Semibold,
                ..Font::DEFAULT
            }),
    )
    .padding([10, 16])
    .width(Fill)
    .into()
}

fn body<'a>(
    keymap: &'a crate::keymap::Keymap,
    strings: &'a Catalogue,
    palette: &'a Palette,
) -> Element<'a, Message> {
    let mut sections = column![].spacing(4);

    for group in REFERENCE {
        sections = sections.push(Space::new().height(8));
        sections = sections.push(
            text(strings.get(group.title))
                .size(11.0)
                .color(palette.muted)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                }),
        );

        for binding in group.bindings {
            sections = sections.push(
                row![
                    // Fixed rather than shrink-to-fit, so the descriptions line
                    // up down the panel instead of stepping in and out.
                    container(
                        text(chord_label(
                            keymap
                                .shown_instead_of(binding.shown)
                                .unwrap_or(binding.shown)
                        ))
                        .size(12.0)
                        .color(palette.accent)
                        .font(Font::MONOSPACE)
                    )
                    .width(Length::Fixed(170.0)),
                    text(strings.get(binding.what))
                        .size(12.0)
                        .color(palette.text),
                ]
                .align_y(Center)
                .spacing(10),
            );
        }
    }

    sections.into()
}

fn footer<'a>(palette: &'a Palette) -> Element<'a, Message> {
    container(
        row![
            text("Remappable shortcuts are still to come.")
                .size(11.0)
                .color(palette.muted),
            Space::new().width(Fill),
            button(text("Done").size(11.0))
                .padding([5, 14])
                .style(move |_, status| button::Style {
                    background: Some(
                        match status {
                            button::Status::Hovered => palette.border,
                            _ => palette.surface,
                        }
                        .into(),
                    ),
                    text_color: palette.text,
                    border: iced::Border {
                        color: palette.border,
                        width: 1.0,
                        radius: 3.0.into(),
                    },
                    ..button::Style::default()
                })
                .on_press(Message::ShortcutsDismissed),
        ]
        .align_y(Center)
        .spacing(8),
    )
    .padding([8, 16])
    .width(Fill)
    .into()
}
