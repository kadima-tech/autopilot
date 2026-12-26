use crate::theme::{color, theme};
use crate::tooltip;
use autopilot_shared::panel_sizes::{Edge, PanelSizes, PanelSpec, HANDLE_HINT};
use gpui::{
    div, prelude::*, px, relative, AnyElement, App, ClickEvent, Context, DragMoveEvent, Global,
    SharedString, Window,
};

#[derive(Debug, Clone, Default)]
pub struct PanelLayout {
    pub sizes: PanelSizes,
    pub project: Option<String>,
}

impl Global for PanelLayout {}

pub fn init(sizes: PanelSizes, project: Option<String>, cx: &mut App) {
    cx.set_global(PanelLayout { sizes, project });
}

pub fn set_project(project: Option<&str>, cx: &mut App) {
    let changed = cx
        .try_global::<PanelLayout>()
        .is_some_and(|layout| layout.project.as_deref() != project);
    if changed {
        cx.global_mut::<PanelLayout>().project = project.map(str::to_owned);
        cx.refresh_windows();
    }
}

pub fn sizes(cx: &App) -> PanelSizes {
    cx.try_global::<PanelLayout>()
        .map(|layout| layout.sizes.clone())
        .unwrap_or_default()
}

fn saved(spec: &PanelSpec, cx: &App) -> Option<f32> {
    let layout = cx.try_global::<PanelLayout>()?;
    layout.sizes.saved(layout.project.as_deref(), spec)
}

pub fn width(spec: &PanelSpec, cx: &App) -> f32 {
    saved(spec, cx).unwrap_or(spec.default)
}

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

pub fn reset_all(cx: &mut App) {
    update(cx, |sizes, project| sizes.reset_all(project));
}

#[derive(Clone)]
struct ResizeDrag(&'static str);

impl Render for ResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

const HANDLE_WIDTH: f32 = 5.;
const TALLEST: f32 = 0.7;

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
        let sideways = edge != Edge::Top;
        let size = saved(&spec, cx);
        let root = div().id(spec.id).relative().flex_none().flex();
        let root = match (sideways, size, fraction) {
            (false, size, _) => root
                .w_full()
                .h(px(size.unwrap_or(spec.default)))
                .max_h(relative(TALLEST)),
            (true, Some(width), _) => root.h_full().min_h_0().w(px(width)),
            (true, None, Some(fraction)) => root
                .h_full()
                .min_h_0()
                .w(relative(fraction))
                .min_w(px(spec.min))
                .max_w(px(spec.max)),
            (true, None, None) => root.h_full().min_h_0().w(px(spec.default)),
        };
        let handle = div()
            .id(SharedString::from(format!("{}-resize", spec.id)))
            .absolute()
            .top_0()
            .map(|el| match edge {
                Edge::Right => el.bottom_0().right_0().w(px(HANDLE_WIDTH)),
                Edge::Left => el.bottom_0().left_0().w(px(HANDLE_WIDTH)),
                Edge::Top => el.left_0().right_0().h(px(HANDLE_WIDTH)),
            })
            .map(|el| if sideways { el.cursor_col_resize() } else { el.cursor_row_resize() })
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
            let (bounds, pointer) = (event.bounds, event.event.position);
            let (start, end, pointer) = if sideways {
                (bounds.left(), bounds.right(), pointer.x)
            } else {
                (bounds.top(), bounds.bottom(), pointer.y)
            };
            let size = edge.dragged_size(f32::from(start), f32::from(end), f32::from(pointer));
            update(cx, |sizes, project| sizes.set(project, &spec, size));
        })
        .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(child))
        .child(handle)
    }
}
