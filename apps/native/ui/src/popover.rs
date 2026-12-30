use crate::layer::{closes_on_escape, over, over_window};
use crate::theme::{color, theme};
use gpui::{
    anchored, div, point, prelude::*, px, AnyElement, App, Corner, ElementId, MouseButton,
    Stateful, Window,
};
use std::rc::Rc;

pub fn popover(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> [AnyElement; 2] {
    layers(id, window, cx, false, on_dismiss, panel)
}

pub fn popover_above(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> [AnyElement; 2] {
    layers(id, window, cx, true, on_dismiss, panel)
}

fn layers(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    upward: bool,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> [AnyElement; 2] {
    let id = id.into();
    let on_dismiss = Rc::new(on_dismiss);
    let escape = on_dismiss.clone();
    let layer = closes_on_escape(id.clone(), window, cx, move |window, cx| escape(window, cx));
    let backdrop = div()
        .id(ElementId::NamedChild(
            Box::new(id.clone()),
            "backdrop".into(),
        ))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_dismiss(window, cx)
        });
    let backdrop = over_window(layer, backdrop, window);
    let anchor = if upward {
        anchored()
            .anchor(Corner::BottomLeft)
            .offset(point(px(0.), px(-4.)))
    } else {
        anchored()
    };
    let panel = crate::motion::fade_in(
        div().child(panel),
        ElementId::NamedChild(Box::new(id.clone()), "enter".into()),
    );
    let panel = over(layer, anchor.snap_to_window_with_margin(px(8.)).child(panel));
    [backdrop.into_any_element(), panel.into_any_element()]
}

pub fn surface(id: impl Into<ElementId>) -> Stateful<gpui::Div> {
    surface_above(id).mt(px(4.))
}

pub fn surface_above(id: impl Into<ElementId>) -> Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(id)
        .occlude()
        .rounded(theme().radius())
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .child(crate::web_preview::cover())
}
