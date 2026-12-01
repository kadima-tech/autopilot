//! A floating panel by its trigger (a select's menu, an overflow menu,
//! the project switcher): a click-away backdrop over the window and the
//! panel above it, both deferred so they paint over the screen.

use crate::theme::{color, theme};
use gpui::{
    anchored, deferred, div, point, prelude::*, px, AnyElement, App, Corner, ElementId,
    MouseButton, Stateful, Window,
};

/// The backdrop and `panel` below the trigger, to add after the trigger. A
/// press on the backdrop, the trigger included, calls `on_dismiss` and
/// nothing else.
pub fn popover(
    id: impl Into<ElementId>,
    window: &Window,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> [AnyElement; 2] {
    layers(id, window, false, on_dismiss, panel)
}

/// [`popover`] opening upward: add it before the trigger, and give the
/// surface [`surface_above`].
pub fn popover_above(
    id: impl Into<ElementId>,
    window: &Window,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> [AnyElement; 2] {
    layers(id, window, true, on_dismiss, panel)
}

fn layers(
    id: impl Into<ElementId>,
    window: &Window,
    upward: bool,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> [AnyElement; 2] {
    let id = id.into();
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

/// The panel's surface, just below the trigger; it covers web previews.
pub fn surface(id: impl Into<ElementId>) -> Stateful<gpui::Div> {
    surface_above(id).mt(px(4.))
}

/// [`surface`] for [`popover_above`], whose anchor already leaves the gap.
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
