//! The ways out of hideGit: the repository, or one of its files, in an editor,
//! a terminal or the file manager.

use std::path::{Path, PathBuf};

use gpui::{App, Entity, Window};
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::App as State;
use hidegit_app::tools::{FILES_KEY, Kind};

use crate::icons::Icon;
use crate::menu::MenuItem;
use crate::model::Model;

/// One way out, and what it is called here.
#[derive(Clone, Debug)]
pub(crate) struct Way {
    pub kind: Kind,
    pub icon: Icon,
    pub label: String,
}

/// Every way out that something installed can take.
pub(crate) fn ways(app: &State) -> Vec<Way> {
    let program = |kind, icon| {
        let name = app.tool(kind)?.name;
        let label = app.text.fill("tools.open-in", &[("program", &name)]);
        Some(Way { kind, icon, label })
    };
    [
        program(Kind::Editor, Icon::Editor),
        program(Kind::Terminal, Icon::Terminal),
        Some(Way {
            kind: Kind::Files,
            icon: Icon::Folder,
            label: app.text.get(FILES_KEY).to_owned(),
        }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Takes `file` of the open repository out, or the repository itself.
pub(crate) fn open(
    model: &Entity<Model>,
    kind: Kind,
    file: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) {
    model.update(cx, |model, cx| {
        if let Some(index) = model.state().app.active {
            let message = Message::Repo(index, RepoMessage::OpenIn(kind, file));
            model.send(message, window, cx);
        }
    });
}

/// The entries of a file's menu. A terminal starts in a folder, so it is not
/// among them, and a file that is gone can only be looked for.
pub(crate) fn file_items(
    model: &Entity<Model>,
    file: &Path,
    gone: bool,
    cx: &App,
) -> Vec<MenuItem> {
    let text = &model.read(cx).state().app.text;
    let missing = text.get("menu.why.deleted").to_owned();
    ways(&model.read(cx).state().app)
        .into_iter()
        .filter(|way| way.kind != Kind::Terminal)
        .map(|way| {
            let (model, file) = (model.clone(), file.to_path_buf());
            let kind = way.kind;
            MenuItem::new(way.label, move |window, cx| {
                open(&model, kind, Some(file.clone()), window, cx);
            })
            .icon(way.icon)
            .off((gone && kind == Kind::Editor).then(|| missing.clone()))
        })
        .collect()
}
