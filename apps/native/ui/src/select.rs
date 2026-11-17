//! `<select>`: a field-styled trigger that opens a list of options below
//! it. The chosen value is controlled by the caller; only whether the menu
//! is open lives in the element (keyed by its id), so a screen does not
//! track it.

use crate::events::SelectHandler;
use crate::popover;
use crate::theme::{color, text, theme, translucent};
use crate::tooltip;
use gpui::{
    div, prelude::*, px, App, ClickEvent, ElementId, FocusHandle, KeyDownEvent, SharedString,
    Window,
};
use std::rc::Rc;

#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    options: Vec<SharedString>,
    selected: Option<usize>,
    placeholder: SharedString,
    display: Option<SharedString>,
    disabled: bool,
    compact: bool,
    upward: bool,
    quiet: bool,
    focus: Option<(FocusHandle, isize)>,
    tip: Option<SharedString>,
    on_select: Option<SelectHandler>,
}

impl Select {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            options: Vec::new(),
            selected: None,
            placeholder: SharedString::default(),
            display: None,
            disabled: false,
            compact: false,
            upward: false,
            quiet: false,
            focus: None,
            tip: None,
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

    /// A composer control: no resting border or fill, only hover and focus.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// A keyboard tab stop with the focus ring its caller already owns.
    pub fn focus_handle(mut self, handle: FocusHandle, tab_index: isize) -> Self {
        self.focus = Some((handle, tab_index));
        self
    }

    /// The control's accessible name, shown as its tooltip.
    pub fn tooltip_text(mut self, text: impl Into<SharedString>) -> Self {
        self.tip = Some(text.into());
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

    /// What the trigger reads instead of the chosen option's menu row, where
    /// the row is too wordy for it.
    pub fn display(mut self, text: impl Into<SharedString>) -> Self {
        self.display = Some(text.into());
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
            .map(|chosen| self.display.clone().unwrap_or(chosen))
            .unwrap_or(self.placeholder.clone());
        let focus = self.focus.clone();
        let focused = focus
            .as_ref()
            .is_some_and(|(handle, _)| handle.is_focused(window));
        let quiet = self.quiet;
        let tip = self.tip.clone();
        let toggle = open.clone();
        let focus_for_click = focus.clone();
        let disabled = self.disabled;
        let trigger = div()
            .id(self.id.clone())
            .flex()
            .items_center()
            .gap(px(if quiet { 5. } else { 8. }))
            .min_w_0()
            .px(px(if quiet {
                6.
            } else if self.compact {
                7.
            } else {
                10.
            }))
            .py(px(if quiet {
                4.
            } else if self.compact {
                3.
            } else {
                6.
            }))
            .rounded(theme.radius())
            .border_1()
            .border_color(if is_open || focused {
                color(base.accent_dim)
            } else if quiet {
                translucent(0x00000000)
            } else {
                color(base.line)
            })
            .text_size(if quiet || self.compact {
                text::small()
            } else {
                text::body()
            })
            .when(!quiet, |el| el.bg(color(base.panel_2)))
            .when(quiet && (is_open || focused), |el| {
                el.bg(color(base.panel_3))
            })
            .when(quiet, |el| el.text_color(color(base.dim)))
            .when(quiet && !self.disabled, |el| {
                el.hover(|el| el.bg(color(base.panel_3)))
            })
            .when(self.disabled, |el| el.opacity(0.55))
            .when(!self.disabled, |el| {
                el.cursor_pointer()
                    .on_click(move |_: &ClickEvent, window, cx| {
                        if let Some((handle, _)) = &focus_for_click {
                            window.focus(handle);
                        }
                        toggle.update(cx, |o, cx| {
                            *o = !*o;
                            cx.notify();
                        })
                    })
            })
            .when_some(focus, |el, (handle, tab_index)| {
                let toggle = open.clone();
                el.track_focus(&handle)
                    .tab_index(tab_index)
                    .focus(|style| style.border_color(color(base.accent)))
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        let key = event.keystroke.key.as_str();
                        if key == "escape" {
                            toggle.update(cx, |o, cx| {
                                if *o {
                                    *o = false;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            });
                        } else if !disabled && (key == "enter" || key == "space") {
                            toggle.update(cx, |o, cx| {
                                *o = !*o;
                                cx.stop_propagation();
                                cx.notify();
                            });
                        }
                    })
            })
            .when_some(tip, |el, tip| el.tooltip(tooltip(tip)))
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
            let menu_id = ElementId::NamedChild(Box::new(self.id.clone()), "menu".into());
            let surface = if self.upward {
                popover::surface_above(menu_id)
            } else {
                popover::surface(menu_id)
            };
            let menu = surface
                .min_w(px(240.))
                .max_w(px(520.))
                .max_h(px(320.))
                .overflow_y_scroll()
                .p(px(4.))
                .flex()
                .flex_col()
                .gap(px(1.))
                .children(items);
            let dismiss = move |_: &mut Window, cx: &mut App| {
                close.update(cx, |o, cx| {
                    *o = false;
                    cx.notify();
                })
            };
            if self.upward {
                popover::popover_above(self.id.clone(), window, dismiss, menu)
            } else {
                popover::popover(self.id.clone(), window, dismiss, menu)
            }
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
