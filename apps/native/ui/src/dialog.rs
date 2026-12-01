//! `.overlay` + `.modal`: a dialog over the window, with a title and close
//! button, a scrolling body and a footer of actions. It blocks the window
//! beneath it; the caller renders it as the last child of its screen and
//! decides when it shows and what closing does.

use crate::events::ClickHandler;
use crate::theme::{color, text, theme, translucent};
use gpui::{
    anchored, div, point, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontWeight,
    SharedString, Window,
};
use std::rc::Rc;

#[derive(IntoElement)]
pub struct Dialog {
    id: ElementId,
    title: SharedString,
    width: f32,
    on_close: Option<ClickHandler>,
    body: Vec<AnyElement>,
    footer: Vec<AnyElement>,
}

impl Dialog {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width: 620.,
            on_close: None,
            body: Vec::new(),
            footer: Vec::new(),
        }
    }

    /// `.modal.wide`.
    pub fn wide(mut self) -> Self {
        self.width = 760.;
        self
    }

    /// A width other than `.modal`'s 620 or `.wide`'s 760.
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// The close button. Without a handler (a write in flight) it is inert.
    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    pub fn footer(mut self, element: impl IntoElement) -> Self {
        self.footer.push(element.into_any_element());
        self
    }
}

impl ParentElement for Dialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements)
    }
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let viewport = window.viewport_size();
        let width = px(self.width).min(viewport.width * 0.92);
        let child_id =
            |name: &'static str| ElementId::NamedChild(Box::new(self.id.clone()), name.into());
        let close = div()
            .id(child_id("close"))
            .px(px(6.))
            .rounded(px(4.))
            .text_color(color(base.faint))
            .child("✕")
            .when_some(self.on_close, |el, handler| {
                el.cursor_pointer()
                    .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                    .on_click(move |event, window, cx| handler(event, window, cx))
            });
        let modal = div()
            .w(width)
            .max_h(viewport.height * 0.8)
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(16.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .text_size(text::body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title)
                    .child(close),
            )
            .child(
                div()
                    .id(child_id("body"))
                    .flex_shrink()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(self.body),
            )
            .when(!self.footer.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(color(base.line))
                        .children(self.footer),
                )
            });
        let enter = child_id("enter");
        // Not deferred: GPUI cannot nest deferred draws, and a Select inside
        // the dialog defers its menu. Render the dialog last in its screen.
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id(self.id)
                .occlude()
                .w(viewport.width)
                .h(viewport.height)
                .bg(translucent(theme.backdrop))
                .flex()
                .justify_center()
                .items_start()
                .pt(viewport.height * 0.1)
                .child(crate::web_preview::cover())
                .child(crate::motion::fade_in(modal, enter)),
        )
    }
}
