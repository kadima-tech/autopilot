use crate::events::ClickHandler;
use crate::theme::{color, text, theme, translucent};
use gpui::{
    actions, anchored, div, point, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontWeight,
    KeyBinding, SharedString, Window,
};
use std::rc::Rc;

actions!(dialog, [CloseDialog]);

const CONTEXT: &str = "Dialog";
/// The title and crumb bars of a screen, which it must not start under.
const BELOW_BARS: f32 = 108.;

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", CloseDialog, Some(CONTEXT))]
}

#[derive(IntoElement)]
pub struct Dialog {
    id: ElementId,
    title: SharedString,
    width: f32,
    on_close: Option<ClickHandler>,
    body: Vec<AnyElement>,
    footer: Vec<AnyElement>,
}

impl Dialog {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width: 620.,
            on_close: None,
            body: Vec::new(),
            footer: Vec::new(),
        }
    }

    pub fn wide(mut self) -> Self {
        self.width = 760.;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    pub fn footer(mut self, element: impl IntoElement) -> Self {
        self.footer.push(element.into_any_element());
        self
    }
}

impl ParentElement for Dialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements)
    }
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let viewport = window.viewport_size();
        let top = (viewport.height * 0.1).max(px(BELOW_BARS));
        let width = px(self.width).min(viewport.width * 0.92);
        let child_id =
            |name: &'static str| ElementId::NamedChild(Box::new(self.id.clone()), name.into());
        let on_escape = self.on_close.clone();
        let close = div()
            .id(child_id("close"))
            .px(px(6.))
            .rounded(px(4.))
            .text_color(color(base.faint))
            .child("✕")
            .when_some(self.on_close, |el, handler| {
                el.cursor_pointer()
                    .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                    .on_click(move |event, window, cx| handler(event, window, cx))
            });
        let modal = div()
            .w(width)
            .max_h((viewport.height - top) * 0.95)
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(16.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .text_size(text::body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title)
                    .child(close),
            )
            .child(
                div()
                    .id(child_id("body"))
                    .flex_shrink()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(self.body),
            )
            .when(!self.footer.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .px(px(16.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(color(base.line))
                        .children(self.footer),
                )
            });
        let enter = child_id("enter");
        // Not deferred: GPUI cannot nest deferred draws, and a Select inside defers its menu. Render the dialog last in its screen.
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id(self.id)
                .key_context(CONTEXT)
                .when_some(on_escape, |el, handler| el.on_action(move |_: &CloseDialog, window, cx| {
                    handler(&ClickEvent::default(), window, cx)
                }))
                .occlude()
                .w(viewport.width)
                .h(viewport.height)
                .bg(translucent(theme.backdrop))
                .flex()
                .justify_center()
                .items_start()
                .pt(top)
                .child(crate::web_preview::cover())
                .child(crate::motion::fade_in(modal, enter)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Select;
    use gpui::{Context, FocusHandle, Modifiers, Render, TestAppContext};

    struct Screen {
        focus: FocusHandle,
        closed: usize,
    }

    impl Render for Screen {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            Dialog::new("dialog", "A dialog")
                .on_close(cx.listener(|this, _: &ClickEvent, _, _| this.closed += 1))
                .child(div().track_focus(&self.focus).child("A field"))
                .child(div().debug_selector(|| "menu".into()).child(Select::new("menu").options(["One", "Two"])))
        }
    }

    struct Page {
        focus: FocusHandle,
        left: usize,
        outer: bool,
    }

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if self.outer {
                let this = cx.entity().downgrade();
                crate::popover::closes_on_escape("outer", window, cx, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.outer = false;
                        cx.notify();
                    });
                });
            }
            div()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, _| {
                    this.left += usize::from(event.keystroke.key == "escape");
                }))
                .child(div().debug_selector(|| "menu".into()).child(Select::new("menu").options(["One", "Two"])))
        }
    }

    fn page(outer: bool, cx: &mut TestAppContext) -> (gpui::Entity<Page>, &mut gpui::VisualTestContext) {
        cx.update(crate::init);
        cx.update(crate::init);
        let (page, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            Page { focus, left: 0, outer }
        });
        cx.run_until_parked();
        let menu = cx.debug_bounds("menu").expect("the menu was laid out").center();
        cx.simulate_click(menu, Modifiers::default());
        (page, cx)
    }

    #[gpui::test]
    fn escape_closes_a_menu_on_a_page_before_the_page_hears_it(cx: &mut TestAppContext) {
        let (page, cx) = page(false, cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(page.read_with(cx, |page, _| page.left), 0, "only the menu closed");
        cx.simulate_keystrokes("escape");
        assert_eq!(page.read_with(cx, |page, _| page.left), 1);
    }

    #[gpui::test]
    fn escape_closes_one_layer_at_a_time_and_the_last_opened_first(cx: &mut TestAppContext) {
        let (page, cx) = page(true, cx);
        let state = |cx: &mut gpui::VisualTestContext| page.read_with(cx, |page, _| (page.outer, page.left));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (true, 0), "the menu opened last");
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (false, 0));
        cx.simulate_keystrokes("escape");
        assert_eq!(state(cx), (false, 1));
    }

    #[gpui::test]
    fn escape_closes_an_open_menu_and_then_the_dialog(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (screen, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            Screen { focus, closed: 0 }
        });
        cx.run_until_parked();
        let menu = cx.debug_bounds("menu").expect("the menu was laid out").center();
        cx.simulate_click(menu, Modifiers::default());
        cx.simulate_keystrokes("escape");
        assert_eq!(screen.read_with(cx, |screen, _| screen.closed), 0, "only the menu closed");
        cx.simulate_keystrokes("escape");
        assert_eq!(screen.read_with(cx, |screen, _| screen.closed), 1);
    }
}
