//! What is to be in a workspace: a new one, or the one on screen.

use std::path::Path;

use gpui::{AnyElement, App, Context, Focusable as _, SharedString, Window, div, prelude::*, px};
use hidegit_app::i18n::Catalogue;
use hidegit_app::workspaces::making::{From, Gathering, MakingMessage, Wanted, why_not};
use hidegit_core::redact::without_passwords;

use super::task::listed;
use super::{Field, Layers};
use crate::bar::sends;
use crate::components::{Button, IconButton, Reads as _, Toggle, spoken, worded};
use crate::icons::{Icon, icon};
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, Theme};
use crate::workspace::one_line;

/// How high the list of repositories gets before it scrolls.
const LIST: f32 = 260.;

/// The two things that are typed.
pub(super) struct Typed {
    /// None when it is added to one that has a name.
    pub(super) name: Option<Field>,
    pub(super) url: Field,
}

impl Layers {
    /// The fields of the dialog, made when it opens.
    pub(super) fn keep_gathering(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = &self.model.read(cx).state().app;
        let Some(gathering) = app.gathering.as_ref() else {
            self.gathering = None;
            return;
        };
        let typed = gathering.url.clone();
        if let Some(fields) = &self.gathering {
            // It is empty again once what was in it is in the list.
            let field = fields.url.0.clone();
            field.update(cx, |field, cx| field.set_text(&typed, cx));
            return;
        }
        let is_new = gathering.into.is_none();
        let say = |key: &str| app.text.get(key).to_owned();
        let (name, url) = (say("making.name"), say("making.url"));
        let before = gathering.name.clone();
        let mut field = |label: String, before: &str, message: fn(String) -> MakingMessage| {
            let field = cx.new(|cx| {
                let mut field = TextField::new(label, window, cx).labelled();
                field.set_text(before, cx);
                field
            });
            let listens = cx.subscribe_in(&field, window, move |this, field, event, window, cx| {
                let said = match event {
                    TextFieldEvent::Edited => message(field.read(cx).text().to_owned()),
                    TextFieldEvent::Confirmed => MakingMessage::Added,
                    TextFieldEvent::Cancelled => MakingMessage::Dismissed,
                    TextFieldEvent::Blurred => return,
                };
                this.send(said.into(), window, cx);
            });
            (field, listens)
        };
        self.gathering = Some(Typed {
            name: is_new.then(|| field(name, &before, MakingMessage::Named)),
            url: field(url, &typed, MakingMessage::Typed),
        });
    }

    pub(super) fn gather(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let fields = self.gathering.as_ref()?;
        let both = fields.name.iter().chain([&fields.url]);
        for ((field, _), id) in both.zip(["hidegit-gather-name", "hidegit-gather-url"]) {
            let focus = field.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(id, &focus, window, cx));
        }
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let gathering = app.gathering.as_ref()?;
        let say = |key: &str| text.get(key).to_owned();
        let small = |key: &str| div().text_xs().text_color(theme.muted).child(say(key));
        let named = |key: &str, field: AnyElement| {
            let line = div().flex_none().flex().flex_col().gap_1();
            line.child(small(key)).child(field)
        };

        let place = fields.name.as_ref().map(|(name, _)| {
            let folder = gathering.folder.as_deref().map(Path::display);
            let folder = folder.map_or_else(|| say("making.no-folder"), |at| at.to_string());
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_3()
                .child(named("making.name", name.clone().into_any_element()))
                .child(named(
                    "making.folder",
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(one_line("gather-folder", folder).flex_1())
                        .child(
                            Button::new("gather-pick-folder", say("making.choose"))
                                .on_click(self.sends(MakingMessage::FolderAsked.into())),
                        )
                        .into_any_element(),
                ))
        });
        let members = gathering.members.iter().enumerate();
        let members = members.map(|(at, one)| self.wanted(at, one, text, theme));
        let members = listed("gather-members", LIST, members);
        let add = named(
            "making.url",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(fields.url.0.clone()))
                .child(
                    Button::new("gather-add", say("making.add"))
                        .disabled(gathering.url.trim().is_empty())
                        .on_click(self.sends(MakingMessage::Added.into())),
                )
                .child(
                    Button::new("gather-disk", say("making.disk"))
                        .icon(Icon::Folder)
                        .on_click(self.sends(MakingMessage::DiskAsked.into())),
                )
                .into_any_element(),
        );
        let body = div()
            .min_h_0()
            .flex_shrink(1.)
            .flex()
            .flex_col()
            .gap_3()
            .children(place)
            .child(add)
            .when(!gathering.members.is_empty(), |body| body.child(members));

        let (title, confirm) = titles(gathering, text);
        let buttons = div()
            .flex()
            .gap_2()
            .child(
                Button::new("layer-cancel", say("dialog.cancel"))
                    .on_click(self.sends(MakingMessage::Dismissed.into())),
            )
            .child(
                Button::new("layer-confirm", confirm)
                    .primary()
                    .disabled(!gathering.is_ready())
                    .on_click(self.sends(MakingMessage::Accepted.into())),
            );
        let buttons = super::task::with_why(gathering.lacks().map(say), buttons, theme);
        Some(self.dialog(560., &title, body, buttons, &theme))
    }

    /// What the list of a workspace would have cloned, address by address: somebody
    /// else wrote it.
    pub(super) fn clone_all(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let picks = app.cloning.as_ref()?;
        let rows = picks.iter().enumerate().map(|(at, (place, source))| {
            div()
                .p_2()
                .pr_3()
                .child(one_line(("clone-all-name", at), place.to_string()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted)
                        .reads(("clone-all-from", at), source.said(text)),
                )
        });
        let rows = listed("clone-all", LIST * 1.4, rows);
        let what = [(
            "file",
            &hidegit_core::listed::NAME as &dyn std::fmt::Display,
        )];
        let body = div()
            .min_h_0()
            .flex_shrink(1.)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                spoken("dialog-body", text.fill("list.all.body", &what))
                    .flex_none()
                    .text_color(theme.muted),
            )
            .child(rows);
        let buttons = div()
            .flex()
            .gap_2()
            .child(
                Button::new("layer-cancel", text.get("dialog.cancel").to_owned())
                    .on_click(self.sends(MakingMessage::AllDismissed.into())),
            )
            .child(
                Button::new("layer-confirm", text.get("list.all.confirm").to_owned())
                    .primary()
                    .on_click(self.sends(MakingMessage::AllAccepted.into())),
            );
        let count = picks.len();
        let title = text.plural(count, "list.all.title.one", "list.all.title.other");
        let title = title.replace("{count}", &count.to_string());
        Some(self.dialog(560., &title, body, buttons, &theme))
    }

    /// One of the list: what it will be called, and what becomes of where it is from.
    fn wanted(
        &self,
        at: usize,
        wanted: &Wanted,
        text: &Catalogue,
        theme: Theme,
    ) -> impl IntoElement + use<> {
        let quiet = |said: String| div().text_xs().text_color(theme.muted).child(said);
        let (glyph, said, moving) = match &wanted.from {
            From::Url(url) => (Icon::Remote, without_passwords(url).into_owned(), None),
            From::Disk { found, is_moved } => {
                let path = found.path.display();
                let why = found.unmovable.map(|why| why_not(why, text));
                let ahead = found.summary.divergence.map_or(0, |apart| apart.ahead);
                let said = if *is_moved {
                    text.fill("making.moved", &[("path", &path)])
                } else {
                    let url = found.url.as_deref().map(without_passwords);
                    let from = url.map_or_else(|| path.to_string(), |url| url.into_owned());
                    let mut said = text.fill("making.cloned", &[("url", &from), ("path", &path)]);
                    let changes = found.summary.changes;
                    if changes + ahead > 0 {
                        let what: [(&str, &dyn std::fmt::Display); 2] =
                            [("changes", &changes), ("commits", &ahead)];
                        said.push(' ');
                        said += &text.fill("making.stays-behind", &what);
                    }
                    said
                };
                let label = text.get("making.move").to_owned();
                let switch = match why {
                    Some(why) => quiet(why).into_any_element(),
                    None => {
                        let model = self.model.clone();
                        let toggle = Toggle::new(
                            SharedString::from(format!("gather-move-{at}")),
                            label.clone(),
                            *is_moved,
                            move |now, window, cx| {
                                let moved = MakingMessage::Moved(at, now).into();
                                model.update(cx, |model, cx| model.send(moved, window, cx));
                            },
                        );
                        let moved = MakingMessage::Moved(at, !*is_moved).into();
                        let press = sends(&self.model, moved);
                        let words = ("gather-move-words", at);
                        let line = worded(words, toggle, quiet(label), press);
                        div().flex().child(line).into_any_element()
                    }
                };
                (Icon::Folder, said, Some(switch))
            }
        };
        let name = wanted.place.to_string();
        let remove = text.fill("making.remove", &[("name", &name)]);
        div()
            .debug_selector(|| format!("gather-member-{at}"))
            .p_2()
            .pr_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(glyph, px(14.), theme.muted).flex_none())
                    .child(one_line(("gather-name", at), name).flex_1())
                    .child(
                        IconButton::new(("gather-remove", at), Icon::Close, remove)
                            .on_click(self.sends(MakingMessage::Removed(at).into())),
                    ),
            )
            .child(
                div()
                    // Below the name.
                    .pl(px(22.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        spoken(("gather-said", at), said)
                            .text_xs()
                            .text_color(theme.muted),
                    )
                    .children(moving),
            )
    }
}

fn titles(gathering: &Gathering, text: &Catalogue) -> (String, String) {
    let Some(root) = &gathering.into else {
        let confirm = match gathering.is_busy {
            true => "making.making",
            false => "making.create",
        };
        let title = text.get("command.new-workspace");
        return (title.to_owned(), text.get(confirm).to_owned());
    };
    let name = hidegit_app::workspaces::folder_name(root);
    let title = text.fill("making.add-to", &[("workspace", &name)]);
    (title, text.get("making.add-them").to_owned())
}
