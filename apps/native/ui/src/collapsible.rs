//! `.group` / `.group-head`: a titled section that opens and closes, like the
//! sidebar's status groups.

use crate::badge::{Count, CountTone};
use crate::events::ToggleHandler;
use crate::theme::{color, text, theme};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontWeight, SharedString, Window,
};
use std::rc::Rc;

/// A group head with a chevron, a label and an optional count, and its body
/// while open. Controlled: render it with the open state you keep and flip
/// that state in [`Collapsible::on_toggle`].
#[derive(IntoElement)]
pub struct Collapsible {
    id: ElementId,
    label: SharedString,
    count: Option<(usize, CountTone)>,
    open: bool,
    divider: bool,
    trailing: Option<AnyElement>,
    on_toggle: Option<ToggleHandler>,
    children: Vec<AnyElement>,
}

impl Collapsible {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            count: None,
            open: true,
            divider: true,
            trailing: None,
            on_toggle: None,
            children: Vec::new(),
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn count(mut self, count: usize) -> Self {
        self.count = Some((count, CountTone::Neutral));
        self
    }

    pub fn count_tone(mut self, tone: CountTone) -> Self {
        if let Some((_, current)) = self.count.as_mut() {
            *current = tone;
        }
        self
    }

    /// Drop the hairline above the head (the first group in a column).
    pub fn first(mut self) -> Self {
        self.divider = false;
        self
    }

    /// A control after the count, such as an add button.
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    /// Called with the state the user asked for.
    pub fn on_toggle(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl ParentElement for Collapsible {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

impl RenderOnce for Collapsible {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let open = self.open;
        let head = div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(12.))
            .py(px(9.))
            .text_size(text::heading())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(base.text))
            .cursor_pointer()
            .hover(move |el| el.bg(color(base.panel_2)))
            .active(move |el| el.bg(color(base.panel_3)))
            .child(
                div()
                    .flex_none()
                    .w(px(10.))
                    .text_color(color(base.faint))
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(div().flex_1().min_w_0().child(self.label))
            .children(self.count.map(|(count, tone)| Count::new(count).tone(tone)))
            .children(self.trailing)
            .when_some(self.on_toggle, |el, handler| {
                el.on_click(move |_: &ClickEvent, window, cx| handler(&!open, window, cx))
            });
        div()
            .flex()
            .flex_col()
            .when(self.divider, |el| {
                el.border_t_1().border_color(color(base.line_soft))
            })
            .child(head)
            .when(open, |el| el.children(self.children))
    }
}
