//! The ways out of hideGit: the repository, or one of its files, in an editor,
//! a terminal or the file manager.

use std::path::{Path, PathBuf};

use gpui::{App, ClipboardItem, Entity, Window};
use hidegit_app::changes::is_folder;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::App as State;
use hidegit_app::tools::{FILES_KEY, Kind, runs};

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

/// Copies the whole path of a file, or its path in the repository.
pub(crate) fn copies(model: &Entity<Model>, file: &Path, cx: &App) -> [MenuItem; 2] {
    let state = &model.read(cx).state().app;
    let whole = state.active_repo().map(|repo| repo.path.join(file));
    let item = |key: &str, path: &Path| {
        let mut said = path.display().to_string();
        if cfg!(windows) {
            said = said.replace('/', "\\");
        }
        MenuItem::new(state.text.get(key).to_owned(), move |_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(said.clone()));
        })
        .icon(Icon::Copy)
    };
    [
        item("diff.copy-path", whole.as_deref().unwrap_or(file)),
        item("diff.copy-relative", file),
    ]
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
    let runs = runs(file).then(|| text.get("menu.why.runs").to_owned());
    // A folder opens in what shows folders, which is there already.
    let system = (!is_folder(file)).then(|| Way {
        kind: Kind::System,
        icon: Icon::External,
        label: text.get("tools.open-default").to_owned(),
    });
    ways(&model.read(cx).state().app)
        .into_iter()
        .filter(|way| way.kind != Kind::Terminal)
        .chain(system)
        .map(|way| {
            let (model, file) = (model.clone(), file.to_path_buf());
            let kind = way.kind;
            MenuItem::new(way.label, move |window, cx| {
                open(&model, kind, Some(file.clone()), window, cx);
            })
            .icon(way.icon)
            .off(match kind {
                Kind::Files => None,
                _ if gone => Some(missing.clone()),
                Kind::System => runs.clone(),
                _ => None,
            })
        })
        .collect()
}
