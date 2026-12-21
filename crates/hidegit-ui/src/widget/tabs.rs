//! The repository tab bar.
//!
//! Absent entirely with one repository open. A tab bar showing a single tab is
//! chrome that tells you nothing — it costs a row of screen the graph could
//! have had, to say "you have one thing open", which you can see.
//!
//! Each tab carries the branch it is on as well as its name, because the reason
//! to keep two repositories open is usually that they are at different points
//! in different work, and the branch is what tells them apart at a glance.

use iced::widget::{Space, button, container, row, text};
use iced::{Center, Fill, Length};

use crate::Element;
use crate::format;
use crate::i18n::Catalogue;
use crate::message::Message;
use crate::metrics;
use crate::state::OpenRepo;
use crate::theme::Palette;

/// Wide enough for a repository name and a branch without either being cut to
/// nothing; narrow enough that eight tabs still fit a laptop screen.
const TAB_WIDTH: f32 = 190.0;

pub fn view<'a>(
    repos: &'a [OpenRepo],
    active: Option<usize>,
    strings: &'a Catalogue,
    palette: &'a Palette,
) -> Option<Element<'a, Message>> {
    // One repository needs no tabs to choose between.
    if repos.len() < 2 {
        return None;
    }

    let tabs = row(repos
        .iter()
        .enumerate()
        .map(|(index, repo)| tab(repo, index, active == Some(index), strings, palette))
        .collect::<Vec<_>>())
    .spacing(metrics::HAIR)
    .align_y(Center);

    Some(
        container(row![tabs, Space::new().width(Fill)].align_y(Center))
            .width(Fill)
            .style(move |_| container::Style {
                background: Some(palette.background.into()),
                ..container::Style::default()
            })
            .into(),
    )
}

fn tab<'a>(
    repo: &'a OpenRepo,
    index: usize,
    active: bool,
    strings: &Catalogue,
    palette: &'a Palette,
) -> Element<'a, Message> {
    // The name and the branch, because two checkouts of the same repository are
    // exactly the case tabs exist for and the name alone would not tell them
    // apart.
    let label = container(
        iced::widget::column![
            text(format::truncate(&repo.name(), TAB_WIDTH - 46.0))
                .size(metrics::text::CODE)
                .color(if active { palette.text } else { palette.muted }),
            text(format::truncate(
                &repo.head_label(strings),
                TAB_WIDTH - 46.0
            ))
            .size(metrics::text::MICRO)
            .color(palette.muted),
        ]
        .spacing(metrics::HAIR),
    )
    .width(Length::Fixed(TAB_WIDTH - 30.0));

    let close = button(text("✕").size(metrics::text::MICRO))
        .padding([metrics::TIGHT, metrics::SNUG])
        .style(move |_, status| button::Style {
            background: Some(
                match status {
                    button::Status::Hovered => palette.danger,
                    _ => iced::Color::TRANSPARENT,
                }
                .into(),
            ),
            text_color: match status {
                button::Status::Hovered => palette.background,
                _ => palette.muted,
            },
            border: iced::Border {
                radius: metrics::radius::SMALL.into(),
                ..iced::Border::default()
            },
            ..button::Style::default()
        })
        .on_press(Message::CloseRepository(index));

    // The whole tab is the switch; the ✕ sits inside it as its own button.
    let body = button(container(label).padding([metrics::SNUG, metrics::ROOMY]))
        .padding(metrics::NONE)
        .style(move |_, status| button::Style {
            background: Some(
                match (active, status) {
                    (true, _) => palette.surface,
                    (false, button::Status::Hovered) => palette.selection_idle,
                    _ => iced::Color::TRANSPARENT,
                }
                .into(),
            ),
            text_color: palette.text,
            ..button::Style::default()
        })
        .on_press(Message::RepositorySelected(index));

    let border = palette.border;
    container(row![body, close].align_y(Center))
        .width(Length::Fixed(TAB_WIDTH))
        .style(move |_| container::Style {
            background: Some(
                if active {
                    palette.surface
                } else {
                    iced::Color::TRANSPARENT
                }
                .into(),
            ),
            // Only the active tab is outlined. Outlining every tab turns the bar
            // into a grid and hides which one you are looking at.
            border: iced::Border {
                color: if active {
                    border
                } else {
                    iced::Color::TRANSPARENT
                },
                width: 1.0,
                radius: iced::border::top_left(metrics::radius::SMALL)
                    .top_right(metrics::radius::SMALL),
            },
            ..container::Style::default()
        })
        .into()
}
