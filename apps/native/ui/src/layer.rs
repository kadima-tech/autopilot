//! What opens over the page. The order the layers opened in decides both which one is drawn on top and which one Escape closes.

use gpui::{
    anchored, deferred, prelude::*, AnyElement, AnyWindowHandle, App, AvailableSpace, Bounds, Div,
    Element, ElementId, Entity, EntityId, FocusHandle, Global, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Point, Position, Refineable, Stateful, Style, TextStyleRefinement, WeakEntity, Window,
};
use std::cell::RefCell;
use std::rc::Rc;

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

struct Layer {
    id: ElementId,
    window: AnyWindowHandle,
    order: usize,
    /// The layer it was opened in, such as a menu's dialog.
    inside: Option<EntityId>,
    dismiss: Dismiss,
}

/// The layers on show, the topmost at the end.
#[derive(Default)]
struct OpenLayers {
    layers: Vec<WeakEntity<Layer>>,
    opened: usize,
}

impl Global for OpenLayers {}

impl OpenLayers {
    fn next(&mut self) -> usize {
        self.opened += 1;
        self.opened
    }
}

pub(crate) fn init(cx: &mut App) {
    if cx.has_global::<OpenLayers>() {
        return;
    }
    cx.set_global(OpenLayers::default());
    cx.intercept_keystrokes(|event, window, cx| {
        let key = &event.keystroke;
        if key.key == "escape" && !key.modifiers.modified() && close_top(window, cx) {
            cx.stop_propagation();
        }
    })
    .detach();
}

fn open_in(window: &Window, cx: &mut App) -> Vec<Entity<Layer>> {
    let layers = &mut cx.default_global::<OpenLayers>().layers;
    layers.retain(|layer| layer.upgrade().is_some());
    let open: Vec<_> = layers.iter().filter_map(WeakEntity::upgrade).collect();
    let handle = window.window_handle();
    open.into_iter()
        .filter(|layer| layer.read(cx).window == handle)
        .collect()
}

fn close_top(window: &mut Window, cx: &mut App) -> bool {
    let Some(layer) = open_in(window, cx).pop() else {
        return false;
    };
    let dismiss = layer.read(cx).dismiss.clone();
    dismiss(window, cx);
    true
}

/// The layer `id`, the topmost if several have it, with the ones opened in it, and whether another layer is over them.
fn stack(id: &ElementId, window: &Window, cx: &mut App) -> (Vec<Entity<Layer>>, bool) {
    let mut own: Vec<Entity<Layer>> = Vec::new();
    let mut covered = false;
    for layer in open_in(window, cx) {
        let shown = layer.read(cx);
        let inside = |inside| own.iter().any(|layer| layer.entity_id() == inside);
        if shown.id == *id {
            own = vec![layer];
            covered = false;
        } else if shown.inside.is_some_and(inside) {
            own.push(layer);
        } else {
            covered |= !own.is_empty();
        }
    }
    (own, covered)
}

/// Whether the layer `id` is open with nothing over it but what was opened in it.
pub fn on_top(id: impl Into<ElementId>, window: &Window, cx: &mut App) -> bool {
    let (own, covered) = stack(&id.into(), window, cx);
    !own.is_empty() && !covered
}

/// Puts the open layer `id` over the ones that cover it, and says whether there were any.
pub fn raise(id: impl Into<ElementId>, window: &Window, cx: &mut App) -> bool {
    let (own, covered) = stack(&id.into(), window, cx);
    if !covered {
        return false;
    }
    for layer in own {
        let open = cx.default_global::<OpenLayers>();
        let order = open.next();
        let weak = layer.downgrade();
        open.layers.retain(|other| *other != weak);
        open.layers.push(weak);
        layer.update(cx, |layer, cx| {
            layer.order = order;
            cx.notify();
        });
    }
    true
}

/// An open layer, to draw with [`over`] or [`over_window`].
#[derive(Clone, Copy)]
pub struct OpenLayer {
    entity: EntityId,
    order: usize,
}

/// Escape runs `dismiss` for as long as the caller keeps rendering this, before any other key handler. Of several such layers it closes the topmost.
pub fn closes_on_escape(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> OpenLayer {
    let id = id.into();
    let dismiss: Dismiss = Rc::new(dismiss);
    let first = dismiss.clone();
    let key = ElementId::NamedChild(Box::new(id.clone()), "layer".into());
    let layer = window.use_keyed_state(key, cx, |window, cx| {
        let layer = cx.weak_entity();
        let open = cx.default_global::<OpenLayers>();
        open.layers.push(layer);
        Layer {
            id,
            window: window.window_handle(),
            order: open.next(),
            inside: DRAWING.with_borrow(|drawing| drawing.last().map(|open| open.layer)),
            dismiss: first,
        }
    });
    layer.update(cx, |layer, _| layer.dismiss = dismiss);
    OpenLayer {
        entity: layer.entity_id(),
        order: layer.read(cx).order,
    }
}

/// `child` over everything opened before `layer`, and clipped by nothing but the window. It keeps its place in the tree for its position and its keys.
pub fn over(layer: OpenLayer, child: impl IntoElement) -> Over {
    Over {
        order: layer.order,
        contents: Some(Contents {
            layer: layer.entity,
            child: child.into_any_element(),
            nested: Vec::new(),
        }),
    }
}

/// `backdrop` over the whole window, sidebar and bars included, keeping the pointer from what is under it.
pub fn over_window(layer: OpenLayer, backdrop: Stateful<Div>, window: &Window) -> Over {
    let viewport = window.viewport_size();
    over(
        layer,
        anchored()
            .position(Point::default())
            .child(backdrop.occlude().w(viewport.width).h(viewport.height)),
    )
}

/// `child` over every layer, for a notice that must stay in reach while one is open.
pub fn above_all(child: impl IntoElement) -> impl IntoElement {
    deferred(child).with_priority(usize::MAX)
}

/// What had the focus before a layer took it.
#[derive(Default)]
pub struct FocusBelow(Option<FocusHandle>);

impl FocusBelow {
    pub fn take(&mut self, field: &FocusHandle, window: &mut Window, cx: &App) {
        if !field.is_focused(window) {
            self.0 = window.focused(cx);
            window.focus(field);
        }
    }

    /// Gives the focus back as the layer `id` closes, or to `root` once the element that had it is gone; without a `root` the window decides. A layer over it keeps the focus.
    pub fn give_back(
        &mut self,
        id: impl Into<ElementId>,
        root: Option<&FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let shown = |below: &FocusHandle| root.is_none_or(|root| root.contains(below, window));
        let below = self.0.take().filter(shown);
        if let Some(handle) = below.as_ref().or(root) {
            if on_top(id, window, cx) {
                window.focus(handle);
            }
        }
    }
}

struct Drawing {
    layer: EntityId,
    nested: Vec<Nested>,
}

struct Nested {
    order: usize,
    origin: Point<Pixels>,
    text: TextStyleRefinement,
    element: AnyElement,
}

thread_local! {
    /// The layers whose elements are being drawn, the innermost last.
    static DRAWING: RefCell<Vec<Drawing>> = const { RefCell::new(Vec::new()) };
}

fn drawing<R>(layer: EntityId, draw: impl FnOnce() -> R) -> (R, Vec<Nested>) {
    DRAWING.with_borrow_mut(|drawing| {
        drawing.push(Drawing {
            layer,
            nested: Vec::new(),
        })
    });
    let result = draw();
    let drawn = DRAWING.with_borrow_mut(Vec::pop);
    (result, drawn.map(|drawn| drawn.nested).unwrap_or_default())
}

pub struct Over {
    order: usize,
    contents: Option<Contents>,
}

pub enum Placed {
    Deferred(AnyElement),
    /// GPUI cannot nest deferred draws, so the layer it is in draws it last.
    Nested(Option<(AnyElement, TextStyleRefinement)>),
}

impl IntoElement for Over {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Over {
    type RequestLayoutState = Placed;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Placed) {
        let contents = self
            .contents
            .take()
            .expect("an element is laid out once")
            .into_any_element();
        if DRAWING.with_borrow(Vec::is_empty) {
            let mut deferred = deferred(contents)
                .with_priority(self.order)
                .into_any_element();
            return (
                deferred.request_layout(window, cx),
                Placed::Deferred(deferred),
            );
        }
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        (
            window.request_layout(style, [], cx),
            Placed::Nested(Some((
                contents,
                window
                    .text_style()
                    .subtract(&TextStyleRefinement::default()),
            ))),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        placed: &mut Placed,
        window: &mut Window,
        cx: &mut App,
    ) {
        match placed {
            Placed::Deferred(deferred) => {
                deferred.prepaint(window, cx);
            }
            Placed::Nested(nested) => DRAWING.with_borrow_mut(|drawing| {
                if let (Some(drawing), Some((element, text))) = (drawing.last_mut(), nested.take()) {
                    drawing.nested.push(Nested {
                        order: self.order,
                        origin: bounds.origin,
                        text,
                        element,
                    });
                }
            }),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        placed: &mut Placed,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Placed::Deferred(deferred) = placed {
            deferred.paint(window, cx);
        }
    }
}

struct Contents {
    layer: EntityId,
    child: AnyElement,
    nested: Vec<Nested>,
}

impl IntoElement for Contents {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Contents {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let (layout, _) = drawing(self.layer, || self.child.request_layout(window, cx));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (_, mut nested) = drawing(self.layer, || self.child.prepaint(window, cx));
        nested.sort_by_key(|nested| nested.order);
        let space = window.viewport_size().map(AvailableSpace::Definite);
        for Nested {
            origin,
            text,
            element,
            ..
        } in &mut nested
        {
            window.with_text_style(Some(text.clone()), |window| {
                element.prepaint_as_root(*origin, space, window, cx)
            });
        }
        self.nested = nested;
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
        for nested in &mut self.nested {
            nested.element.paint(window, cx);
        }
    }
}
