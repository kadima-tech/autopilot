//! The titled panels a project page and the settings built on it are laid
//! out with.

use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Count;
use gpui::{div, prelude::*, px, AnyElement, FontWeight, SharedString};

/// `.project-detail-panel`: a titled section of the project page.
pub fn panel(
    title: impl Into<SharedString>,
    count: Option<usize>,
    trailing: Vec<AnyElement>,
) -> gpui::Div {
    let base = theme().base;
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(13.))
        .py(px(12.))
        .rounded(px(9.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.panel))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .min_h(px(22.))
                .text_size(text::control())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.dim))
                .child(title.into())
                .children(count.map(Count::new))
                .child(div().flex_1())
                .children(trailing),
        )
}

/// `.project-detail-empty`: a dashed note inside a panel.
pub fn empty(text_: impl Into<SharedString>) -> gpui::Div {
    let base = theme().base;
    div()
        .p(px(12.))
        .rounded(px(7.))
        .border_1()
        .border_dashed()
        .border_color(color(base.line_soft))
        .text_size(text::control())
        .line_height(px(18.))
        .text_color(color(base.faint))
        .child(text_.into())
}

/// Body copy in a note panel.
pub fn prose(text_: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(text::control())
        .line_height(px(18.))
        .text_color(color(theme().base.dim))
        .child(text_.into())
}

/// The narrowest a column of [`columns`] gets before the pair stacks.
const COLUMN_MIN: f32 = 280.;

/// `.project-detail-columns`: a wide panel row, then two columns, which
/// stack when the pane is too narrow for both.
pub fn columns(wide: Vec<AnyElement>, pair: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(wide)
        .when(!pair.is_empty(), |el| {
            el.child(
                div().flex().flex_wrap().gap(px(10.)).children(
                    pair.into_iter()
                        .map(|p| div().flex_1().min_w(px(COLUMN_MIN)).child(p)),
                ),
            )
        })
}
