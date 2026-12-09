//! One check as a status row: a round state icon, the check's name with a
//! detail line under it, and an action on the right (Retry when it failed).
//! A row can be selectable, as the verify inspector's steps are.

use crate::events::ClickHandler;
use crate::theme::{color, text, theme};
use crate::tooltip;
use autopilot_shared::checks::CheckState;
use gpui::{div, prelude::*, px, AnyElement, App, ElementId, FontWeight, SharedString, Window};
use std::rc::Rc;

#[derive(IntoElement)]
pub struct CheckRow {
    id: ElementId,
    state: CheckState,
    label: SharedString,
    detail: Option<SharedString>,
    action: Option<AnyElement>,
    selected: bool,
    on_click: Option<ClickHandler>,
}

impl CheckRow {
    pub fn new(id: impl Into<ElementId>, state: CheckState, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            state,
            label: label.into(),
            detail: None,
            action: None,
            selected: false,
            on_click: None,
        }
    }

    /// The line under the name; empty shows none.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail = detail.into();
        self.detail = (!detail.is_empty()).then_some(detail);
        self
    }

    /// The control on the right, usually Retry.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

/// The state's colour and glyph. Glyphs need no icon assets, so the mark
/// draws the same in the app and in fixture renderings.
fn mark(state: CheckState) -> (u32, &'static str) {
    let base = theme().base;
    match state {
        CheckState::Passed => (base.green, "✓"),
        CheckState::Failed => (base.red, "✕"),
        CheckState::Running => (base.accent, "↻"),
        CheckState::Unverified => (base.amber, "!"),
    }
}

/// The round state icon, for a check shown outside a row.
pub fn check_icon(state: CheckState) -> impl IntoElement {
    let (tone, glyph) = mark(state);
    div()
        .flex_none()
        .size(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(color(tone))
        .text_size(text::control())
        .font_weight(FontWeight::BOLD)
        .text_color(color(tone))
        .child(glyph)
}

impl RenderOnce for CheckRow {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let clickable = self.on_click.is_some();
        div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .border_1()
            .when(self.selected, |el| {
                el.border_color(color(base.accent_dim)).bg(color(base.panel_2))
            })
            .when(!self.selected, |el| {
                el.border_color(color(base.line_soft)).bg(color(base.panel))
            })
            .when(clickable && !self.selected, |el| {
                el.cursor_pointer().hover(move |el| el.bg(color(base.panel_2)))
            })
            .when_some(self.on_click, |el, handler| {
                el.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .tooltip(tooltip(self.state.label()))
            .child(check_icon(self.state))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(text::body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(base.text))
                            .child(self.label),
                    )
                    .children(self.detail.map(|detail| {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(detail)
                    })),
            )
            .children(self.action.map(|action| div().flex_none().child(action)))
    }
}
