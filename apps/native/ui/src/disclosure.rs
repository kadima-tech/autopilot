//! A quiet `<details>`: one summary line that opens into what it stands
//! for. The transcript's activity tree is made of these, nested.

use crate::events::ToggleHandler;
use crate::theme::{color, text, theme};
use gpui::{
    div, prelude::*, px, transparent_black, AnyElement, App, ClickEvent, Div, ElementId, Window,
};
use std::rc::Rc;

/// A summary row with a ▶/▼ marker and, while open, its children.
/// Controlled: render it with the open state you keep and flip that state in
/// [`Disclosure::on_toggle`]. Without a handler the row is a plain line with
/// no marker, aligned with the rows that open.
#[derive(IntoElement)]
pub struct Disclosure {
    id: ElementId,
    summary: AnyElement,
    open: bool,
    tone: Option<u32>,
    on_toggle: Option<ToggleHandler>,
    children: Vec<AnyElement>,
}

impl Disclosure {
    pub fn new(id: impl Into<ElementId>, summary: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            summary: summary.into_any_element(),
            open: false,
            tone: None,
            on_toggle: None,
            children: Vec::new(),
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// The summary's resting colour, `--dim` unless set.
    pub fn tone(mut self, tone: u32) -> Self {
        self.tone = Some(tone);
        self
    }

    /// Called with the state the user asked for.
    pub fn on_toggle(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl ParentElement for Disclosure {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

/// A level of the tree: `child` indented behind a hairline rule.
pub fn nested(child: impl IntoElement) -> Div {
    div()
        .min_w_0()
        .ml(px(12.))
        .pl(px(12.))
        .border_l_1()
        .border_color(color(theme().base.line))
        .child(child)
}

impl RenderOnce for Disclosure {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let open = self.open;
        let marker = match (&self.on_toggle, open) {
            (None, _) => "",
            (Some(_), true) => "▼",
            (Some(_), false) => "▶",
        };
        let head = div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(6.))
            .py(px(5.))
            .rounded(px(4.))
            .border_1()
            .border_color(transparent_black())
            .text_size(text::control())
            .text_color(color(self.tone.unwrap_or(base.dim)))
            .child(
                div()
                    .flex_none()
                    .w(px(10.))
                    .text_size(px(8.))
                    .child(marker),
            )
            .child(self.summary)
            .when_some(self.on_toggle, |el, handler| {
                el.cursor_pointer()
                    .hover(move |el| el.text_color(color(base.text)))
                    .tab_index(0)
                    .focus(move |el| el.border_color(color(base.accent)))
                    .on_click(move |_: &ClickEvent, window, cx| handler(&!open, window, cx))
            });
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .when(open && !self.children.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .pt(px(4.))
                        .pb(px(6.))
                        .children(self.children),
                )
            })
    }
}
