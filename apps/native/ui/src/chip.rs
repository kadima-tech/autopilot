//! Rounded chips: the portfolio's stage filters and summary, repository
//! chips on a card (`.project-stage-filter`, `.project-portfolio-summary`,
//! `.project-repo-chip`), and the stage badge (`.stage-badge`).

use crate::badge::Count;
use crate::events::ClickHandler;
use crate::theme::{color, text, theme};
use gpui::{
    div, prelude::*, px, App, ClickEvent, ElementId, FontWeight, Pixels, SharedString, Window,
};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChipSize {
    /// Filters and summary figures.
    #[default]
    Regular,
    /// Inline chips on a card (repositories).
    Small,
}

/// A rounded label with an optional leading dot, bold figure and count.
/// With [`Chip::on_click`] it is a toggle that shows [`Chip::active`].
#[derive(IntoElement)]
pub struct Chip {
    id: Option<ElementId>,
    label: SharedString,
    figure: Option<SharedString>,
    dot: Option<u32>,
    count: Option<usize>,
    active: bool,
    quiet: bool,
    dashed: bool,
    size: ChipSize,
    on_click: Option<ClickHandler>,
}

impl Chip {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            id: None,
            label: label.into(),
            figure: None,
            dot: None,
            count: None,
            active: false,
            quiet: false,
            dashed: false,
            size: ChipSize::Regular,
            on_click: None,
        }
    }

    pub fn small(mut self) -> Self {
        self.size = ChipSize::Small;
        self
    }

    /// A bold figure before the label (`12 repositories`).
    pub fn figure(mut self, figure: impl Into<SharedString>) -> Self {
        self.figure = Some(figure.into());
        self
    }

    /// A leading dot in this colour (a stage).
    pub fn dot(mut self, color: u32) -> Self {
        self.dot = Some(color);
        self
    }

    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Faint text: a placeholder or overflow chip.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// A dashed border: an empty slot ("No repositories").
    pub fn dashed(mut self) -> Self {
        self.dashed = true;
        self
    }

    pub fn on_click(
        mut self,
        id: impl Into<ElementId>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.id = Some(id.into());
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Chip {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let small = self.size == ChipSize::Small;
        let (size, dot): (Pixels, Pixels) = if small {
            (px(9.5), px(5.))
        } else {
            (text::small(), px(6.))
        };
        let fg = if self.active {
            base.text
        } else if self.quiet || self.figure.is_some() {
            base.faint
        } else {
            base.dim
        };
        let border = match (self.active, self.figure.is_some()) {
            (true, _) => base.accent_dim,
            (false, true) => base.line_soft,
            (false, false) => base.line,
        };
        let body = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(if small { 3. } else { 6. }))
            .px(px(if small { 6. } else { 9. }))
            .py(px(if small { 1. } else { 3. }))
            .rounded(px(999.))
            .border_1()
            .border_color(color(border))
            .when(self.dashed, |el| el.border_dashed())
            .when(!small, |el| {
                el.bg(color(if self.active {
                    base.panel_3
                } else {
                    base.panel
                }))
            })
            .text_size(size)
            .text_color(color(fg))
            .when_some(self.dot, |el, dot_color| {
                el.child(
                    div()
                        .flex_none()
                        .size(dot)
                        .rounded(px(999.))
                        .bg(color(dot_color)),
                )
            })
            .when_some(self.figure, |el, figure| {
                el.child(
                    div()
                        .text_color(color(base.text))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(figure),
                )
            })
            .child(div().max_w(px(160.)).truncate().child(self.label))
            .children(self.count.map(Count::new));
        match (self.id, self.on_click) {
            (Some(id), Some(handler)) => body
                .id(id)
                .cursor_pointer()
                .when(!self.active, move |el| {
                    el.hover(move |el| {
                        el.border_color(color(theme.hover_border))
                            .text_color(color(base.text))
                    })
                })
                .on_click(move |event, window, cx| handler(event, window, cx))
                .into_any_element(),
            _ => body.into_any_element(),
        }
    }
}

/// `.stage-badge`: a project's lifecycle stage, dot and label in its colours.
#[derive(IntoElement)]
pub struct StageBadge {
    stage: SharedString,
    label: SharedString,
}

impl StageBadge {
    pub fn new(stage: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            stage: stage.into(),
            label: label.into(),
        }
    }
}

impl RenderOnce for StageBadge {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let colors = theme().stage(&self.stage);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .pl(px(5.))
            .pr(px(7.))
            .py(px(1.))
            .rounded(px(999.))
            .border_1()
            .border_color(color(colors.border))
            .text_size(px(10.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(colors.fg))
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded(px(999.))
                    .bg(color(colors.dot)),
            )
            .child(self.label)
    }
}
