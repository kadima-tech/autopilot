//! A sidebar or panel the user resizes by dragging its edge. Double-clicking
//! the edge puts it back to its default width.
//!
//! The widths live in an app-wide [`PanelLayout`], scoped to the project the
//! window shows ([`set_project`]); the host seeds it from the state file
//! ([`init`]) and saves it when it changes. Bounds, defaults and the per-project
//! map are [`autopilot_shared::panel_sizes`]; this only draws and drags.

use crate::theme::{color, theme};
use crate::tooltip;
use autopilot_shared::panel_sizes::{Edge, PanelSizes, PanelSpec, HANDLE_HINT};
use gpui::{
    div, prelude::*, px, relative, AnyElement, App, ClickEvent, Context, DragMoveEvent, Global,
    SharedString, Window,
};

/// The widths the user chose, and the project they apply to now.
#[derive(Debug, Clone, Default)]
pub struct PanelLayout {
    pub sizes: PanelSizes,
    pub project: Option<String>,
}

impl Global for PanelLayout {}

/// Install the widths the state file kept.
pub fn init(sizes: PanelSizes, project: Option<String>, cx: &mut App) {
    cx.set_global(PanelLayout { sizes, project });
}

/// Show the widths kept for this project (`None` is All Work).
pub fn set_project(project: Option<&str>, cx: &mut App) {
    let changed = cx
        .try_global::<PanelLayout>()
        .is_some_and(|layout| layout.project.as_deref() != project);
    if changed {
        cx.global_mut::<PanelLayout>().project = project.map(str::to_owned);
        cx.refresh_windows();
    }
}

/// Every width the user chose, for the state file.
pub fn sizes(cx: &App) -> PanelSizes {
    cx.try_global::<PanelLayout>()
        .map(|layout| layout.sizes.clone())
        .unwrap_or_default()
}

/// The width the user chose for this panel in the current project.
fn saved(spec: &PanelSpec, cx: &App) -> Option<f32> {
    let layout = cx.try_global::<PanelLayout>()?;
    layout.sizes.saved(layout.project.as_deref(), spec)
}

/// The panel's width in the current project, for a layout that depends on
/// it.
pub fn width(spec: &PanelSpec, cx: &App) -> f32 {
    saved(spec, cx).unwrap_or(spec.default)
}

/// Change the current project's widths; redraws when something changed.
fn update(cx: &mut App, change: impl FnOnce(&mut PanelSizes, Option<&str>) -> bool) {
    if !cx.has_global::<PanelLayout>() {
        return;
    }
    let changed = cx.update_global::<PanelLayout, _>(|layout, _| {
        let project = layout.project.clone();
        change(&mut layout.sizes, project.as_deref())
    });
    if changed {
        cx.refresh_windows();
    }
}

/// Every panel back to its default width in the current project.
pub fn reset_all(cx: &mut App) {
    update(cx, |sizes, project| sizes.reset_all(project));
}

/// What is dragged: the panel by id. It draws nothing under the pointer.
#[derive(Clone)]
struct ResizeDrag(&'static str);

impl Render for ResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// How wide the grab area on the edge is.
const HANDLE_WIDTH: f32 = 5.;

/// A panel with a draggable edge. The child fills it, so it sets no width of
/// its own.
#[derive(IntoElement)]
pub struct Resizable {
    spec: PanelSpec,
    edge: Edge,
    fraction: Option<f32>,
    child: AnyElement,
}

impl Resizable {
    pub fn new(spec: PanelSpec, edge: Edge, child: impl IntoElement) -> Self {
        Self {
            spec,
            edge,
            fraction: None,
            child: child.into_any_element(),
        }
    }

    /// Until the user resizes it, take this share of the parent's width
    /// (within the panel's bounds) rather than a fixed default.
    pub fn default_fraction(mut self, fraction: f32) -> Self {
        self.fraction = Some(fraction);
        self
    }
}

impl RenderOnce for Resizable {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            spec,
            edge,
            fraction,
            child,
        } = self;
        let base = theme().base;
        let root = div()
            .id(spec.id)
            .relative()
            .flex_none()
            .h_full()
            .min_h_0()
            .flex();
        let root = match (saved(&spec, cx), fraction) {
            (Some(width), _) => root.w(px(width)),
            (None, Some(fraction)) => root
                .w(relative(fraction))
                .min_w(px(spec.min))
                .max_w(px(spec.max)),
            (None, None) => root.w(px(spec.default)),
        };
        let handle = div()
            .id(SharedString::from(format!("{}-resize", spec.id)))
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(HANDLE_WIDTH))
            .map(|el| match edge {
                Edge::Right => el.right_0(),
                Edge::Left => el.left_0(),
            })
            .cursor_col_resize()
            .hover(move |el| el.bg(color(base.accent_dim)))
            .tooltip(tooltip(HANDLE_HINT))
            .on_drag(ResizeDrag(spec.id), |drag, _, _, cx| cx.new(|_| drag.clone()))
            .on_click(move |event: &ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    update(cx, |sizes, project| sizes.reset(project, &spec));
                }
            });
        root.on_drag_move::<ResizeDrag>(move |event: &DragMoveEvent<ResizeDrag>, _, cx| {
            if event.drag(cx).0 != spec.id {
                return;
            }
            let bounds = event.bounds;
            let width = edge.dragged_width(
                f32::from(bounds.left()),
                f32::from(bounds.right()),
                f32::from(event.event.position.x),
            );
            update(cx, |sizes, project| sizes.set(project, &spec, width));
        })
        .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(child))
        .child(handle)
    }
}
