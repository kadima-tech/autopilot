//! Form pieces: [`Field`] (`.field`: a label over a control, with a hint)
//! and [`Checkbox`] (a checkbox with its label, `.filter-toggle`).

use crate::events::ToggleHandler;
use crate::theme::{color, text, theme};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontWeight, SharedString, Window,
};
use std::rc::Rc;

/// An uppercase label above a control, and an optional hint below it.
#[derive(IntoElement)]
pub struct Field {
    label: SharedString,
    hint: Option<SharedString>,
    control: AnyElement,
}

impl Field {
    pub fn new(label: impl Into<SharedString>, control: impl IntoElement) -> Self {
        Self {
            label: label.into(),
            hint: None,
            control: control.into_any_element(),
        }
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl RenderOnce for Field {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(self.label.to_uppercase()),
            )
            .child(self.control)
            .when_some(self.hint, |el, hint| el.child(hint_text(hint)))
    }
}

/// `.hint`: faint helper text.
pub fn hint_text(hint: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(text::small())
        .line_height(px(17.))
        .text_color(color(theme().base.faint))
        .child(hint.into())
}

/// `.section-title`: a small uppercase heading inside a form.
pub fn section_title(title: impl Into<SharedString>) -> gpui::Div {
    let title: SharedString = title.into();
    div()
        .pt(px(6.))
        .text_size(text::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme().base.faint))
        .child(title.to_uppercase())
}

/// A checkbox and its label. Controlled: it shows `checked` and reports the
/// state the user asked for through [`Checkbox::on_toggle`].
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    on_toggle: Option<ToggleHandler>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked: false,
            disabled: false,
            on_toggle: None,
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_toggle(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let checked = self.checked;
        let enabled = !self.disabled;
        div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .when(enabled, |el| el.cursor_pointer())
            .when(!enabled, |el| el.opacity(0.55))
            .child(
                div()
                    .flex_none()
                    .size(px(13.))
                    .rounded(px(3.))
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(9.))
                    .when(checked, |el| {
                        el.bg(color(base.accent))
                            .border_color(color(base.accent))
                            .text_color(color(base.bg))
                            .child("✓")
                    })
                    .when(!checked, |el| {
                        el.bg(color(base.panel_2)).border_color(color(base.line))
                    }),
            )
            .child(div().min_w_0().truncate().child(self.label))
            .when_some(self.on_toggle.filter(|_| enabled), |el, handler| {
                el.on_click(move |_: &ClickEvent, window, cx| handler(&!checked, window, cx))
            })
    }
}
