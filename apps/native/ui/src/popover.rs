use crate::theme::{color, theme};
use gpui::{
    anchored, deferred, div, point, prelude::*, px, AnyElement, AnyWindowHandle, App, Corner,
    ElementId, Global, MouseButton, Stateful, WeakEntity, Window,
};
use std::rc::Rc;

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

struct Layer {
    window: AnyWindowHandle,
    dismiss: Dismiss,
}

/// The layers on show, the one opened last at the end.
#[derive(Default)]
struct OpenLayers(Vec<WeakEntity<Layer>>);

impl Global for OpenLayers {}

pub(crate) fn init(cx: &mut App) {
    if cx.has_global::<OpenLayers>() {
        return;
    }
    cx.set_global(OpenLayers::default());
    cx.intercept_keystrokes(|event, window, cx| {
        let key = &event.keystroke;
        if key.key == "escape" && !key.modifiers.modified() && close_last(window, cx) {
            cx.stop_propagation();
        }
    })
    .detach();
}

/// Closes the layer of this window that was opened last and says whether there was one.
fn close_last(window: &mut Window, cx: &mut App) -> bool {
    let layers = &mut cx.default_global::<OpenLayers>().0;
    layers.retain(|layer| layer.upgrade().is_some());
    let open: Vec<_> = layers
        .iter()
        .rev()
        .filter_map(WeakEntity::upgrade)
        .collect();
    let handle = window.window_handle();
    let Some(layer) = open
        .into_iter()
        .find(|layer| layer.read(cx).window == handle)
    else {
        return false;
    };
    let dismiss = layer.read(cx).dismiss.clone();
    dismiss(window, cx);
    true
}

/// Escape runs `dismiss` for as long as the caller keeps rendering this, before any other key handler. Of several such layers it closes the one opened last.
pub fn closes_on_escape(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
) {
    let dismiss: Dismiss = Rc::new(dismiss);
    let first = dismiss.clone();
    let id = ElementId::NamedChild(Box::new(id.into()), "layer".into());
    let layer = window.use_keyed_state(id, cx, |window, cx| {
        let layer = cx.weak_entity();
        cx.default_global::<OpenLayers>().0.push(layer);
        Layer {
            window: window.window_handle(),
            dismiss: first,
        }
    });
    layer.update(cx, |layer, _| layer.dismiss = dismiss);
}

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
    closes_on_escape(id.clone(), window, cx, move |window, cx| escape(window, cx));
    let viewport = window.viewport_size();
    let backdrop = deferred(
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id(ElementId::NamedChild(
                    Box::new(id.clone()),
                    "backdrop".into(),
                ))
                .occlude()
                .w(viewport.width)
                .h(viewport.height)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_dismiss(window, cx)
                }),
        ),
    )
    .with_priority(10);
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
    let panel = deferred(anchor.snap_to_window_with_margin(px(8.)).child(panel)).with_priority(11);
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
