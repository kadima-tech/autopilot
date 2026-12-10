use crate::events::ClickHandler;
use crate::theme::{color, text, theme, ButtonColors};
use crate::tooltip;
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FocusHandle, FontWeight,
    SharedString, Window,
};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    #[default]
    Plain,
    Primary,
    Danger,
    Success,
    Warning,
}

impl ButtonVariant {
    fn colors(self) -> ButtonColors {
        let theme = theme();
        match self {
            ButtonVariant::Plain => theme.button_plain,
            ButtonVariant::Primary => theme.button_primary,
            ButtonVariant::Danger => theme.button_danger,
            ButtonVariant::Success => theme.button_success,
            ButtonVariant::Warning => theme.button_warning,
        }
    }
}

pub fn pending_label(label: &str, pending: bool) -> String {
    if pending {
        format!("{label}…")
    } else {
        label.to_owned()
    }
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    pending_label: Option<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    pending: bool,
    explains_when_disabled: bool,
    full_width: bool,
    on_click: Option<ClickHandler>,
    trailing: Option<AnyElement>,
    leading: Option<Box<dyn FnOnce(u32) -> AnyElement>>,
    tip: Option<SharedString>,
    focus: Option<FocusHandle>,
    tab_index: Option<isize>,
    accent: bool,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            pending_label: None,
            variant: ButtonVariant::Plain,
            disabled: false,
            pending: false,
            explains_when_disabled: false,
            full_width: false,
            on_click: None,
            trailing: None,
            leading: None,
            tip: None,
            focus: None,
            tab_index: None,
            accent: false,
        }
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn primary(self) -> Self {
        self.variant(ButtonVariant::Primary)
    }

    pub fn danger(self) -> Self {
        self.variant(ButtonVariant::Danger)
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Implies disabled.
    pub fn pending(mut self, pending: bool) -> Self {
        self.pending = pending;
        self
    }

    pub fn pending_label(mut self, label: impl Into<SharedString>) -> Self {
        self.pending_label = Some(label.into());
        self
    }

    pub fn explains_when_disabled(mut self) -> Self {
        self.explains_when_disabled = true;
        self
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    pub fn leading(mut self, make: impl FnOnce(u32) -> AnyElement + 'static) -> Self {
        self.leading = Some(Box::new(make));
        self
    }

    pub fn tooltip_text(mut self, text: impl Into<SharedString>) -> Self {
        self.tip = Some(text.into());
        self
    }

    pub fn accent(mut self) -> Self {
        self.accent = true;
        self
    }

    pub fn focus_handle(mut self, handle: FocusHandle, tab_index: isize) -> Self {
        self.focus = Some(handle);
        self.tab_index = Some(tab_index);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let colors = self.variant.colors();
        let enabled = !self.disabled && !self.pending;
        let label = match (self.pending, self.pending_label) {
            (true, Some(label)) => label,
            (true, None) => pending_label(&self.label, true).into(),
            (false, _) => self.label,
        };
        let clickable = enabled || self.explains_when_disabled;
        let focus = self.focus.clone();
        let implicit_focus = focus.is_none() && enabled && self.on_click.is_some();
        let tab_index = self.tab_index;
        let fg = if self.accent { theme().base.accent } else { colors.fg };
        let leading = self.leading.map(|make| make(fg));
        div()
            .id(self.id)
            .flex_none()
            .px(px(10.))
            .py(px(4.))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.bg))
            .text_color(color(fg))
            .text_size(text::control())
            .font_weight(if matches!(self.variant, ButtonVariant::Primary | ButtonVariant::Success) {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(move |el| el.bg(color(colors.hover_bg)))
                    .active(move |el| el.bg(color(colors.pressed_bg)))
            })
            .when(implicit_focus, |el| {
                el.tab_index(0)
                    .focus(|style| style.border_color(color(theme().base.accent)))
            })
            .when(self.full_width, |el| el.w_full().flex().justify_center())
            .when(!enabled, |el| el.opacity(0.55))
            .when_some(self.on_click.filter(|_| clickable), |el, handler| {
                el.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .when_some(focus, |el, handle| {
                el.track_focus(&handle)
                    .when_some(tab_index, |el, index| el.tab_index(index))
                    .focus(|style| {
                        style
                            .border_color(color(theme().base.accent))
                            .text_color(color(theme().base.text))
                    })
            })
            .when_some(self.tip, |el, tip| el.tooltip(tooltip(tip)))
            .when_some(leading, |el, leading| {
                el.flex().items_center().gap(px(6.)).child(leading)
            })
            .when(!label.is_empty(), |el| el.child(label))
            .when_some(self.trailing, |el, trailing| {
                el.flex().items_center().gap(px(6.)).child(trailing)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_labels_gain_an_ellipsis() {
        assert_eq!(pending_label("Approve", true), "Approve…");
        assert_eq!(pending_label("Approve", false), "Approve");
    }
}
