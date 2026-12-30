use autopilot_ui::{layer, Button, Dialog, Palette, Select};
use gpui::{
    div, point, prelude::*, px, AnyElement, ClickEvent, Context, Entity, Modifiers, Pixels, Point,
    TestAppContext, VisualTestContext, Window,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    InPage,
    AboveInTree,
    Palette,
}

/// A window whose page is clipped on every side, like the one beside the sidebar.
#[derive(Default)]
struct Shell {
    open: Vec<Open>,
    picked: Option<usize>,
    pressed: Vec<Open>,
}

impl Shell {
    fn dialog(&self, open: Open, id: &'static str, cx: &mut Context<Self>) -> Dialog {
        let press = cx.listener(move |this, _: &ClickEvent, _, _| this.pressed.push(open));
        Dialog::new(id, "A dialog")
            .on_close(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.open.retain(|shown| *shown != open);
                cx.notify();
            }))
            .child(div().debug_selector(move || id.into()).child(Button::new("press", "Press").on_click(press)))
    }

    fn shown(&self, open: Open) -> bool {
        self.open.contains(&open)
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let in_page = self.shown(Open::InPage).then(|| {
            let menu = Select::new("menu")
                .options(["One", "Two"])
                .on_select(cx.listener(|this, ix: &usize, _, _| this.picked = Some(*ix)));
            self.dialog(Open::InPage, "in-page", cx).child(div().debug_selector(|| "menu".into()).child(menu))
        });
        let palette: Option<AnyElement> = self.shown(Open::Palette).then(|| {
            let press = cx.listener(|this, _: &ClickEvent, _, _| this.pressed.push(Open::Palette));
            Palette::new("palette", div().debug_selector(|| "palette".into()).child(Button::new("press", "Press").on_click(press)))
                .into_any_element()
        });
        let above = self.shown(Open::AboveInTree).then(|| self.dialog(Open::AboveInTree, "above", cx));
        div()
            .size_full()
            .relative()
            .child(
                div().absolute().left(px(600.)).top(px(400.)).w(px(200.)).h(px(100.)).overflow_hidden().children(in_page),
            )
            .children(palette)
            .children(above)
    }
}

fn shell<'a>(open: &[Open], cx: &'a mut TestAppContext) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.update(autopilot_ui::init);
    let (shell, cx) = cx.add_window_view(|_, _| Shell::default());
    for open in open {
        shell.update(cx, |shell, cx| {
            shell.open.push(*open);
            cx.notify();
        });
        cx.run_until_parked();
    }
    (shell, cx)
}

fn press(name: &'static str, offset: Point<Pixels>, cx: &mut VisualTestContext) {
    let origin = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} was not laid out")).origin;
    cx.simulate_click(origin + offset, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn the_page_does_not_clip_a_dialog_it_opens(cx: &mut TestAppContext) {
    let (shell, cx) = shell(&[Open::InPage], cx);
    press("in-page", point(px(10.), px(10.)), cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.pressed.clone()), [Open::InPage]);
}

#[gpui::test]
fn a_menu_in_a_dialog_opens_over_it_by_its_field(cx: &mut TestAppContext) {
    let (shell, cx) = shell(&[Open::InPage], cx);
    press("menu", point(px(10.), px(10.)), cx);
    press("menu", point(px(20.), px(50.)), cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.picked), Some(1));
}

#[gpui::test]
fn the_layer_opened_last_is_on_top_wherever_it_is_in_the_tree(cx: &mut TestAppContext) {
    let (shell, cx) = shell(&[Open::AboveInTree, Open::InPage, Open::Palette], cx);
    press("palette", point(px(10.), px(10.)), cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.pressed.clone()), [Open::Palette]);
    shell.update(cx, |shell, cx| {
        shell.open.pop();
        cx.notify();
    });
    cx.run_until_parked();
    press("in-page", point(px(10.), px(10.)), cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.pressed.clone()), [Open::Palette, Open::InPage]);
    cx.simulate_keystrokes("escape");
    assert_eq!(shell.read_with(cx, |shell, _| shell.open.clone()), [Open::AboveInTree], "Escape closed the one on top");
}

#[gpui::test]
fn of_two_layers_with_one_id_the_topmost_counts(cx: &mut TestAppContext) {
    cx.update(autopilot_ui::init);
    let (_, cx) = cx.add_window_view(|_, _| Twins);
    cx.run_until_parked();
    assert!(cx.update(|window, cx| layer::on_top("twin", window, cx)));
    assert!(!cx.update(|window, cx| layer::raise("twin", window, cx)), "nothing covers it");
}

struct Twins;

impl Render for Twins {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().children(["twin", "between", "twin"].into_iter().enumerate().map(|(ix, id)| div().id(ix).child(Dialog::new(id, "A dialog"))))
    }
}
