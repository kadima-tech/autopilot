use crate::screen::RequestsScreen;
use autopilot_kit::cards::{dim, hint};
use autopilot_shared::pending::{icon, Handled};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, Banner, Button, EmptyNote};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString};

impl RequestsScreen {
    pub(crate) fn render_handled(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![div().text_size(px(22.)).line_height(px(28.)).font_weight(FontWeight::SEMIBOLD).child("Handled").into_any_element()];
        if let Some(error) = &self.handled_error {
            out.push(Banner::error(error.clone()).into_any_element());
        }
        if self.handled.is_empty() && self.handled_error.is_none() {
            let note = if self.handled_loaded { "Nothing handled yet. What you decide in the app or by voice is listed here." } else { "Reading what you handled…" };
            out.push(EmptyNote::new(note).into_any_element());
        }
        let now = now_seconds();
        let rows: Vec<AnyElement> = self.handled.iter().enumerate().map(|(ix, item)| self.handled_row(ix, item, now, cx)).collect();
        out.push(div().flex().flex_col().children(rows).into_any_element());
        if self.handled_next.is_some() {
            let older = Button::new("handled-older", "Show older").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.read_older(cx)));
            out.push(div().flex().child(older).into_any_element());
        }
        out
    }

    fn handled_row(&self, ix: usize, item: &Handled, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let open = item.clone();
        let note = item.note.as_ref().map(|note| note.trim()).filter(|note| !note.is_empty());
        div()
            .id(SharedString::from(format!("handled-{ix}")))
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(8.))
            .py(px(10.))
            .rounded(px(6.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .cursor_pointer()
            .hover(move |el| el.bg(color(base.panel_2)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.go(&open)))
            .child(div().flex_none().pt(px(2.)).child(icons::line(icon(item.kind), 14., base.dim)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().truncate().child(item.title.clone()))
                    .child(div().truncate().text_size(text::small()).text_color(color(base.green)).child(item.line()))
                    .children(note.map(|note| dim(format!("\u{201c}{note}\u{201d}")).truncate().text_size(text::small()))),
            )
            .child(hint(relative_time(&item.handled_at, now)).flex_none())
            .into_any_element()
    }
}
