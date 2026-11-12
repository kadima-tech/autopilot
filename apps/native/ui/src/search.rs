//! Search: the sidebar's `.search` box and the `.palette` overlay it opens.
//!
//! [`SearchField`] holds either a live field (a bare [`crate::TextInput`])
//! or, when it only opens the palette, its placeholder and keycap.
//! [`Palette`] is controlled: the caller owns the query field, the rows and
//! the active row, and hears hovers, choices and dismissal.

use crate::badge::Keycap;
use crate::events::{ClickHandler, SelectHandler};
use crate::theme::{color, text, theme, translucent};
use gpui::{
    anchored, div, point, prelude::*, px, AnyElement, App, ElementId, FontWeight, MouseButton,
    SharedString, Window,
};
use std::rc::Rc;

type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// The magnifier the web draws as an icon.
pub const SEARCH_GLYPH: &str = "⌕";

#[derive(IntoElement)]
pub struct SearchField {
    id: ElementId,
    field: Option<AnyElement>,
    placeholder: SharedString,
    keycap: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl SearchField {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            field: None,
            placeholder: SharedString::default(),
            keycap: None,
            on_click: None,
        }
    }

    /// The editable field, usually a bare `TextInput`.
    pub fn field(mut self, field: impl IntoElement) -> Self {
        self.field = Some(field.into_any_element());
        self
    }

    /// Shown in place of a field (a box that only opens the palette).
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub fn keycap(mut self, keys: impl Into<SharedString>) -> Self {
        self.keycap = Some(keys.into());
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

impl RenderOnce for SearchField {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let body = match self.field {
            Some(field) => div().flex_1().min_w_0().flex().child(field),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(color(base.faint))
                .child(self.placeholder),
        };
        div()
            .id(self.id)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .mx(px(12.))
            .mb(px(10.))
            .px(px(8.))
            .py(px(6.))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel_2))
            .text_color(color(base.text))
            .text_size(px(12.5))
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.))
                    .text_color(color(base.faint))
                    .child(SEARCH_GLYPH),
            )
            .child(body)
            .children(self.keycap.map(Keycap::new))
            .when_some(self.on_click, |el, handler| {
                el.cursor_pointer()
                    .on_click(move |event, window, cx| handler(event, window, cx))
            })
    }
}

/// One palette row: the label and the web's type column.
#[derive(Debug, Clone)]
pub struct PaletteRow {
    pub label: SharedString,
    pub kind: SharedString,
}

#[derive(IntoElement)]
pub struct Palette {
    id: ElementId,
    input: AnyElement,
    rows: Vec<PaletteRow>,
    active: usize,
    empty: SharedString,
    on_hover: Option<SelectHandler>,
    on_choose: Option<SelectHandler>,
    on_dismiss: Option<DismissHandler>,
}

impl Palette {
    pub fn new(id: impl Into<ElementId>, input: impl IntoElement) -> Self {
        Self {
            id: id.into(),
            input: input.into_any_element(),
            rows: Vec::new(),
            active: 0,
            empty: SharedString::default(),
            on_hover: None,
            on_choose: None,
            on_dismiss: None,
        }
    }

    pub fn rows(mut self, rows: Vec<PaletteRow>) -> Self {
        self.rows = rows;
        self
    }

    pub fn active(mut self, ix: usize) -> Self {
        self.active = ix;
        self
    }

    /// Shown when no row matches.
    pub fn empty(mut self, text: impl Into<SharedString>) -> Self {
        self.empty = text.into();
        self
    }

    pub fn on_hover(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    pub fn on_choose(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_choose = Some(Rc::new(handler));
        self
    }

    /// A press on the backdrop outside the palette.
    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Palette {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let viewport = window.viewport_size();
        let child_id = |name: SharedString| ElementId::NamedChild(Box::new(self.id.clone()), name);
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .py(px(12.))
            .text_size(px(14.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(15.))
                    .text_color(color(base.faint))
                    .child(SEARCH_GLYPH),
            )
            .child(div().flex_1().min_w_0().flex().child(self.input))
            .child(Keycap::new("esc"));
        let rows: Vec<AnyElement> = if self.rows.is_empty() {
            vec![div()
                .px(px(14.))
                .pt(px(8.))
                .pb(px(10.))
                .text_size(px(11.5))
                .text_color(color(base.faint))
                .child(self.empty)
                .into_any_element()]
        } else {
            self.rows
                .into_iter()
                .enumerate()
                .map(|(ix, row)| {
                    let active = ix == self.active;
                    let (hover, choose) = (self.on_hover.clone(), self.on_choose.clone());
                    div()
                        .id(child_id(format!("row-{ix}").into()))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(16.))
                        .py(px(9.))
                        .text_size(text::control())
                        .text_color(color(if active { base.text } else { base.dim }))
                        .when(active, |el| el.bg(color(base.panel_2)))
                        .cursor_pointer()
                        .on_hover(move |hovered, window, cx| {
                            if let (true, Some(handler)) = (*hovered, &hover) {
                                handler(&ix, window, cx);
                            }
                        })
                        .when_some(choose, |el, handler| {
                            el.on_click(move |_, window, cx| handler(&ix, window, cx))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(row.label))
                        .child(
                            div()
                                .flex_none()
                                .text_size(text::badge())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color(base.faint))
                                .child(row.kind.to_uppercase()),
                        )
                        .into_any_element()
                })
                .collect()
        };
        let modal = div()
            .id(child_id("modal".into()))
            .occlude()
            .w(px(560.).min(viewport.width * 0.92))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .overflow_hidden()
            .child(head)
            .child(
                div()
                    .id(child_id("list".into()))
                    .max_h(viewport.height * 0.5)
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(color(base.line))
                    .flex()
                    .flex_col()
                    .children(rows),
            );
        let dismiss = self.on_dismiss;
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
                .when_some(dismiss, |el, handler| {
                    el.on_mouse_down(MouseButton::Left, move |_, window, cx| handler(window, cx))
                })
                .child(modal),
        )
    }
}
