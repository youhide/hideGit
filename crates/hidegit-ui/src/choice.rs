//! A small button that names what is chosen, and the list to choose something else from.

use gpui::{
    App, Bounds, ClickEvent, Context, DismissEvent, Entity, Focusable as _, IntoElement, Pixels,
    Render, Role, SharedString, Subscription, Window, canvas, div, prelude::*, px,
};

use crate::components::Cut;
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::picker::{List, Picker, Row, dropped};
use crate::theme::ActiveTheme;

type Rows = Box<dyn Fn(&App) -> Vec<Row>>;
type Label = Box<dyn Fn(&App) -> String>;

pub(crate) struct Choice {
    model: Entity<Model>,
    id: SharedString,
    /// What is chosen here, for who does not see where the button is.
    name: String,
    label: Label,
    rows: Rows,
    open: Option<(Entity<Picker>, Subscription)>,
    bounds: Bounds<Pixels>,
}

impl Choice {
    pub(crate) fn new(
        model: Entity<Model>,
        id: impl Into<SharedString>,
        name: String,
        label: impl Fn(&App) -> String + 'static,
        rows: impl Fn(&App) -> Vec<Row> + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            id: id.into(),
            name,
            label: Box::new(label),
            rows: Box::new(rows),
            open: None,
            bounds: Bounds::default(),
        }
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = (self.rows)(cx);
        let text = &self.model.read(cx).state().app.text;
        let nothing = text.get("selector.no-match").to_owned();
        let find = text.get("selector.search").to_owned();
        let list = List::new(self.name.clone(), nothing.clone(), rows);
        let picker = cx.new(|cx| Picker::new(find, nothing, vec![list], window, cx));
        picker.focus_handle(cx).focus(window, cx);
        let closed = cx.subscribe(&picker, |this, _, _: &DismissEvent, cx| {
            this.open = None;
            cx.notify();
        });
        self.open = Some((picker, closed));
        cx.notify();
    }
}

impl Render for Choice {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((picker, _)) = &self.open {
            let handle = picker.focus_handle(cx);
            self.model.update(cx, |model, cx| {
                model.field("hidegit-choice-field", &handle, window, cx);
            });
        }
        let theme = cx.theme();
        let label = SharedString::from((self.label)(cx));
        let this = cx.entity();
        let measured = canvas(
            move |bounds, _, cx| this.update(cx, |this, _| this.bounds = bounds),
            |_, (), _, _| {},
        );
        let list = self.open.as_ref();
        let list = list.map(|(picker, _)| dropped(picker, self.bounds, window));
        let selector = self.id.to_string();
        div()
            .min_w_0()
            .child(
                div()
                    .id(self.id.clone())
                    .debug_selector(|| selector)
                    .role(Role::Button)
                    .aria_label(format!("{}: {label}", self.name))
                    .aria_expanded(self.open.is_some())
                    .tab_index(0)
                    .relative()
                    .h(px(22.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover).text_color(theme.text))
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.toggle(window, cx);
                    }))
                    .child(measured.absolute().top_0().left_0().size_full())
                    .child(Cut::new("label", label).min_w_0())
                    .child(icon(Icon::ChevronDown, px(10.), theme.muted)),
            )
            .children(list)
    }
}
