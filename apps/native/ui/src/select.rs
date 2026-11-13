//! `<select>`: a field-styled trigger that opens a list of options below
//! it. The chosen value is controlled by the caller; only whether the menu
//! is open lives in the element (keyed by its id), so a screen does not
//! track it.

use crate::events::SelectHandler;
use crate::theme::{color, text, theme};
use gpui::{
    anchored, deferred, div, point, prelude::*, px, App, ClickEvent, Corner, ElementId,
    MouseButton, SharedString, Window,
};
use std::rc::Rc;

#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    options: Vec<SharedString>,
    selected: Option<usize>,
    placeholder: SharedString,
    disabled: bool,
    compact: bool,
    upward: bool,
    on_select: Option<SelectHandler>,
}

impl Select {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            options: Vec::new(),
            selected: None,
            placeholder: SharedString::default(),
            disabled: false,
            compact: false,
            upward: false,
            on_select: None,
        }
    }

    /// The inline size a composer row uses: small text, tight padding.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// Open the menu above the trigger, for a control at the window's foot.
    pub fn upward(mut self) -> Self {
        self.upward = true;
        self
    }

    pub fn options<L: Into<SharedString>>(mut self, options: impl IntoIterator<Item = L>) -> Self {
        self.options.extend(options.into_iter().map(Into::into));
        self
    }

    pub fn selected(mut self, ix: Option<usize>) -> Self {
        self.selected = ix;
        self
    }

    /// Shown when nothing is selected.
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called with the index the user picked, including the current one.
    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let open = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let is_open = *open.read(cx) && !self.disabled;
        let current = self
            .selected
            .and_then(|ix| self.options.get(ix).cloned())
            .unwrap_or(self.placeholder.clone());
        let toggle = open.clone();
        let trigger = div()
            .id(self.id.clone())
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .px(px(if self.compact { 7. } else { 10. }))
            .py(px(if self.compact { 3. } else { 6. }))
            .rounded(theme.radius())
            .border_1()
            .border_color(color(if is_open { base.accent_dim } else { base.line }))
            .bg(color(base.panel_2))
            .text_size(if self.compact {
                text::small()
            } else {
                text::body()
            })
            .when(self.disabled, |el| el.opacity(0.55))
            .when(!self.disabled, |el| {
                el.cursor_pointer().on_click(move |_: &ClickEvent, _, cx| {
                    toggle.update(cx, |o, cx| {
                        *o = !*o;
                        cx.notify();
                    })
                })
            })
            .child(div().flex_1().min_w_0().truncate().child(current))
            .child(
                div()
                    .flex_none()
                    .text_color(color(base.faint))
                    .text_size(text::small())
                    .child("▾"),
            );

        let menu = is_open.then(|| {
            let close = open.clone();
            let items = self.options.into_iter().enumerate().map(|(ix, label)| {
                let active = self.selected == Some(ix);
                let handler = self.on_select.clone();
                let close = open.clone();
                div()
                    .id(ElementId::NamedChild(
                        Box::new(self.id.clone()),
                        ix.to_string().into(),
                    ))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(text::control())
                    .text_color(color(if active { base.text } else { base.dim }))
                    .when(active, |el| el.bg(color(base.panel_3)))
                    .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                    .on_click(move |_: &ClickEvent, window, cx| {
                        close.update(cx, |o, cx| {
                            *o = false;
                            cx.notify();
                        });
                        if let Some(handler) = &handler {
                            handler(&ix, window, cx);
                        }
                    })
                    .child(label)
            });
            let anchor = if self.upward {
                anchored()
                    .anchor(Corner::BottomLeft)
                    .offset(point(px(0.), px(-4.)))
            } else {
                anchored()
            };
            let menu = deferred(
                anchor.snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id(ElementId::NamedChild(
                            Box::new(self.id.clone()),
                            "menu".into(),
                        ))
                        .occlude()
                        .when(!self.upward, |el| el.mt(px(4.)))
                        .min_w(px(240.))
                        .max_w(px(520.))
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .rounded(theme.radius())
                        .border_1()
                        .border_color(color(base.line))
                        .bg(color(base.panel))
                        .child(crate::web_preview::cover())
                        .children(items),
                ),
            )
            .with_priority(11);
            // A click anywhere else, the trigger included, only closes the menu.
            let viewport = window.viewport_size();
            let backdrop = deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id(ElementId::NamedChild(
                            Box::new(self.id.clone()),
                            "backdrop".into(),
                        ))
                        .occlude()
                        .w(viewport.width)
                        .h(viewport.height)
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            close.update(cx, |o, cx| {
                                *o = false;
                                cx.notify();
                            })
                        }),
                ),
            )
            .with_priority(10);
            [backdrop.into_any_element(), menu.into_any_element()]
        });

        // Upward, the menu is anchored at the trigger's top edge.
        let (before, after) = match (menu, self.upward) {
            (Some(menu), true) => (Some(menu), None),
            (menu, _) => (None, menu),
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .children(before.into_iter().flatten())
            .child(trigger)
            .children(after.into_iter().flatten())
    }
}
