//! The window: a screen, and whatever is stacked over it.

use std::cell::RefCell;
use std::rc::Rc;

use iced::widget::{canvas, column, stack};

use crate::Hidegit;
use crate::message::Message;
use crate::state::{App, Revision, Screen};
use crate::theme::{self, Palette};
use crate::{Element, widget};

/// The commit graphs as they were last drawn, one per open tab.
///
/// Redraws that do not move the viewport or change the commit list reuse the
/// geometry rather than rebuilding every row. Kept beside the application rather
/// than in it, because nothing but the drawing knows it exists.
#[derive(Debug, Default)]
pub struct Graphs(RefCell<Vec<Graph>>);

#[derive(Debug)]
struct Graph {
    drawn: Option<(Revision, Palette)>,
    cache: Rc<canvas::Cache>,
}

impl Graphs {
    /// Holds exactly one graph for each of `tabs`.
    fn fit(&self, tabs: usize) {
        self.0.borrow_mut().resize_with(tabs, || Graph {
            drawn: None,
            cache: Rc::default(),
        });
    }

    /// The geometry for the tab at `index`, emptied if what it was drawn from is
    /// no longer what is there.
    ///
    /// By position, so closing a tab hands the ones after it somebody else's
    /// geometry — which a revision, being unique across repositories, always
    /// tells apart.
    fn of(&self, index: usize, revision: Revision, palette: &Palette) -> Rc<canvas::Cache> {
        let mut graphs = self.0.borrow_mut();
        let graph = &mut graphs[index];
        let wanted = Some((revision, *palette));
        if graph.drawn != wanted {
            graph.cache.clear();
            graph.drawn = wanted;
        }
        Rc::clone(&graph.cache)
    }
}

/// Everything in the window, from the screen up through every layer over it.
pub fn view<'a>(state: &'a Hidegit, graphs: &Graphs) -> Element<'a, Message> {
    let app = &state.app;
    let palette = theme::painted(&app.theme.palette);
    graphs.fit(app.repos.len());

    // A clone has no repository to hang a banner off, so it goes above the
    // whole screen — including the welcome screen it was started from.
    let mut banners = column![].spacing(0);
    if let Some(cloning) = state.cloning() {
        banners = banners.push(widget::overlay::clone_banner(cloning, &app.text, palette));
    }
    if !app.opening.is_empty() {
        banners = banners.push(widget::overlay::opening_banner(
            &app.opening,
            &app.text,
            palette,
        ));
    }

    let base: Element<'_, Message> = if state.cloning().is_some() || !app.opening.is_empty() {
        column![banners, screen(app, graphs)].into()
    } else {
        screen(app, graphs)
    };

    let base = if app.settings_open {
        stack![base, widget::settings::view(app, palette)].into()
    } else {
        base
    };

    let base = match &app.palette {
        Some(commands) => stack![
            base,
            widget::palette::view(commands, app.active, &app.keymap, &app.text, palette)
        ]
        .into(),
        None => base,
    };

    // Above the settings panel, because it can be opened from in front of
    // it and the answer to "what was that key" should not be behind
    // anything.
    let base = if app.shortcuts_open {
        stack![
            base,
            widget::shortcuts::view(&app.keymap, &app.text, palette)
        ]
        .into()
    } else {
        base
    };

    widget::overlay::wrap(
        base,
        widget::overlay::Layers {
            confirming: app.confirming.as_ref(),
            sheet: app.sheet.as_ref(),
            prompt: app.prompt.as_ref(),
            device_code: app.forge.connecting.as_ref(),
            toasts: &app.toasts,
        },
        palette,
    )
}

/// The screen itself, without the modal and toast layers.
fn screen<'a>(app: &'a App, graphs: &Graphs) -> Element<'a, Message> {
    let palette = theme::painted(&app.theme.palette);

    let body = repository_screen(app, graphs);
    match widget::tabs::view(&app.repos, app.active, &app.text, palette) {
        Some(tabs) => column![tabs, body].into(),
        None => body,
    }
}

/// The screen itself, without the tab bar above it.
fn repository_screen<'a>(app: &'a App, graphs: &Graphs) -> Element<'a, Message> {
    let palette = theme::painted(&app.theme.palette);

    match (app.screen, app.active) {
        (Screen::Repository, Some(index)) => {
            let repo = &app.repos[index];
            let graph = graphs.of(index, repo.graph.revision, palette);

            let base = super::repository::view(app, repo, index, palette, graph);

            // The plan editor and the search each sit *over* the repository
            // rather than beside it: both own the screen until they are
            // closed, and nothing behind them can be acted on meaningfully
            // in the meantime.
            let base: Element<'_, Message> = match &repo.plan {
                Some(plan) => {
                    stack![base, widget::plan::view(plan, index, &app.text, palette)].into()
                }
                None => base,
            };

            match &repo.search {
                Some(search) => stack![
                    base,
                    widget::search::view(search, palette).map(move |m| Message::Repo(index, m))
                ]
                .into(),
                None => base,
            }
        }
        _ => super::welcome::view(&app.recents, palette),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hidegit_app::fixtures::app_with_tabs;

    /// Shows each tab in turn, as somebody clicking through them would.
    fn look_at_every_tab(app: &mut Hidegit, graphs: &Graphs) {
        for index in 0..app.app.repos.len() {
            let _ = app.update(Message::RepositorySelected(index));
            let _ = view(app, graphs);
        }
    }

    #[test]
    fn closing_a_tab_reindexes_the_canvas_caches() {
        // They are kept by position, so removing one shifts every later
        // repository down. Left alone, every tab after the closed one would
        // draw another tab's graph — and `view` expects a cache per repository,
        // so it would panic outright.
        let mut app = app_with_tabs(3);
        let graphs = Graphs::default();
        look_at_every_tab(&mut app, &graphs);

        let _ = app.update(Message::CloseRepository(0));
        look_at_every_tab(&mut app, &graphs);

        let caches = graphs.0.borrow();
        assert_eq!(caches.len(), 2);
        for (index, repo) in app.app.repos.iter().enumerate() {
            let drawn = caches[index].drawn.expect("no cache for this tab");
            assert_eq!(
                drawn.0, repo.graph.revision,
                "tab {index} is still drawing another tab's graph"
            );
        }
    }

    #[test]
    fn a_graph_is_drawn_again_only_when_something_in_it_changed() {
        let mut app = app_with_tabs(1);
        let graphs = Graphs::default();
        let drawn = |app: &Hidegit| {
            let _ = view(app, &graphs);
            graphs.0.borrow()[0].drawn
        };

        let first = drawn(&app);
        let _ = app.update(Message::SettingsRequested);
        assert_eq!(drawn(&app), first, "a panel over the graph is not a change");

        let scrolled = crate::RepoMessage::GraphScrolled(24.0);
        let _ = app.update(Message::Repo(0, scrolled));
        let second = drawn(&app);
        assert_ne!(second, first, "scrolling is");

        let _ = app.update(Message::ThemeChosen(crate::Theme::LIGHT_NAME.to_owned()));
        assert_ne!(drawn(&app), second, "and so is a new theme");
    }
}
