use autopilot_shared::images::AttachmentRef;
use autopilot_ui::{Dialog, ImageViewer, Palette, Select};
use gpui::{
    div, prelude::*, AnyElement, ClickEvent, Context, Entity, FocusHandle, KeyDownEvent, Modifiers,
    TestAppContext, VisualTestContext, Window,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layer {
    Dialog,
    Second,
    Busy,
    Palette,
    Viewer,
}

struct Page {
    focus: FocusHandle,
    viewer: FocusHandle,
    open: Vec<Layer>,
    heard: usize,
}

impl Page {
    fn close(&mut self, layer: Layer, cx: &mut Context<Self>) {
        self.open.retain(|open| *open != layer);
        cx.notify();
    }

    fn dialog(&self, layer: Layer, id: &'static str, cx: &mut Context<Self>) -> Dialog {
        Dialog::new(id, "A dialog").on_close(cx.listener(move |this, _: &ClickEvent, _, cx| this.close(layer, cx)))
    }

    fn layer(&self, layer: Layer, cx: &mut Context<Self>) -> AnyElement {
        let page = cx.entity().downgrade();
        let close = move |_: &mut Window, cx: &mut gpui::App| {
            let _ = page.update(cx, |page, cx| page.close(layer, cx));
        };
        match layer {
            Layer::Dialog => self
                .dialog(layer, "dialog", cx)
                .child(div().debug_selector(|| "menu".into()).child(Select::new("menu").options(["One", "Two"])))
                .into_any_element(),
            Layer::Second => self.dialog(layer, "second", cx).into_any_element(),
            Layer::Busy => Dialog::new("busy", "Saving").into_any_element(),
            Layer::Palette => Palette::new("palette", div()).on_dismiss(close).into_any_element(),
            Layer::Viewer => {
                let image = AttachmentRef { id: "image".into(), ..Default::default() };
                ImageViewer::new(vec![image], 0, self.viewer.clone(), close, |_, _, _| {}).into_any_element()
            }
        }
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layers: Vec<_> = self.open.clone().into_iter().map(|layer| self.layer(layer, cx)).collect();
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                this.heard += usize::from(event.keystroke.key == "escape");
            }))
            .children(layers)
    }
}

fn page<'a>(layers: &[Layer], cx: &'a mut TestAppContext) -> (Entity<Page>, &'a mut VisualTestContext) {
    cx.update(autopilot_ui::init);
    let (page, cx) = cx.add_window_view(|_, cx| Page {
        focus: cx.focus_handle(),
        viewer: cx.focus_handle(),
        open: Vec::new(),
        heard: 0,
    });
    for layer in layers {
        open(&page, *layer, cx);
    }
    (page, cx)
}

fn open(page: &Entity<Page>, layer: Layer, cx: &mut VisualTestContext) {
    page.update(cx, |page, cx| {
        page.open.push(layer);
        cx.notify();
    });
    cx.run_until_parked();
}

fn escape(page: &Entity<Page>, cx: &mut VisualTestContext) -> Vec<Layer> {
    cx.simulate_keystrokes("escape");
    page.read_with(cx, |page, _| page.open.clone())
}

#[gpui::test]
fn a_dialog_closes_with_nothing_focused(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog], cx);
    assert!(cx.update(|window, cx| window.focused(cx).is_none()));
    assert_eq!(escape(&page, cx), []);
}

#[gpui::test]
fn a_dialog_closes_with_the_page_under_it_focused(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog], cx);
    cx.update(|window, cx| window.focus(&page.read(cx).focus));
    assert_eq!(escape(&page, cx), []);
    assert_eq!(page.read_with(cx, |page, _| page.heard), 0, "the page does not hear the key");
    escape(&page, cx);
    assert_eq!(page.read_with(cx, |page, _| page.heard), 1);
}

#[gpui::test]
fn an_open_menu_closes_before_its_dialog(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog], cx);
    let menu = cx.debug_bounds("menu").expect("the menu was laid out").center();
    cx.simulate_click(menu, Modifiers::default());
    assert_eq!(escape(&page, cx), [Layer::Dialog], "only the menu closed");
    assert_eq!(escape(&page, cx), []);
}

#[gpui::test]
fn only_the_topmost_of_stacked_dialogs_closes(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog, Layer::Second], cx);
    assert_eq!(escape(&page, cx), [Layer::Dialog]);
    assert_eq!(escape(&page, cx), []);
}

#[gpui::test]
fn a_dialog_without_a_close_handler_stays_and_shields_what_is_under_it(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog, Layer::Busy], cx);
    cx.update(|window, cx| window.focus(&page.read(cx).focus));
    assert_eq!(escape(&page, cx), [Layer::Dialog, Layer::Busy]);
    assert_eq!(page.read_with(cx, |page, _| page.heard), 0, "the page does not hear the key");
    page.update(cx, |page, cx| page.close(Layer::Busy, cx));
    cx.run_until_parked();
    assert_eq!(escape(&page, cx), []);
}

#[gpui::test]
fn the_palette_closes_before_the_dialog_under_it(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog, Layer::Palette], cx);
    assert_eq!(escape(&page, cx), [Layer::Dialog]);
    assert_eq!(escape(&page, cx), []);
}

#[gpui::test]
fn an_image_closes_before_the_dialog_under_it(cx: &mut TestAppContext) {
    let (page, cx) = page(&[Layer::Dialog, Layer::Viewer], cx);
    assert_eq!(escape(&page, cx), [Layer::Dialog]);
    assert_eq!(escape(&page, cx), []);
}
