use crate::theme::{color, theme};
use crate::tooltip;
use autopilot_shared::panel_sizes::{Edge, PanelSizes, PanelSpec, HANDLE_HINT};
use gpui::{
    div, prelude::*, px, relative, AnyElement, App, ClickEvent, Context,
    DragMoveEvent, Global,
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
/// The share of its row a side panel may take, whatever width it was given.
const WIDEST: f32 = 0.45;

#[derive(IntoElement)]
pub struct Resizable {
    spec: PanelSpec,
    edge: Edge,
    fraction: Option<f32>,
    room: Option<f32>,
    child: AnyElement,
}

impl Resizable {
    pub fn new(spec: PanelSpec, edge: Edge, child: impl IntoElement) -> Self {
        Self {
            spec,
            edge,
            fraction: None,
            room: None,
            child: child.into_any_element(),
        }
    }

    pub fn default_fraction(mut self, fraction: f32) -> Self {
        self.fraction = Some(fraction);
        self
    }

    /// The most it takes now; the width the user chose is kept for when there is more room.
    pub fn at_most(mut self, room: f32) -> Self {
        self.room = Some(room);
        self
    }
}

impl RenderOnce for Resizable {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            spec,
            edge,
            fraction,
            room,
            child,
        } = self;
        let base = theme().base;
        let sideways = edge != Edge::Top;
        let size = saved(&spec, cx);
        let root = div().id(spec.id).relative().flex_none().flex();
        let widest = room.map_or(relative(WIDEST), |room| px(room).into());
        let root = match (sideways, size, fraction) {
            (false, size, _) => root
                .w_full()
                .h(px(size.unwrap_or(spec.default)))
                .max_h(relative(TALLEST)),
            (true, Some(width), _) => root.h_full().min_h_0().w(px(width)).max_w(widest),
            (true, None, Some(fraction)) => root
                .h_full()
                .min_h_0()
                .w(relative(fraction))
                .min_w(px(spec.min))
                .max_w(px(spec.max)),
            (true, None, None) => root.h_full().min_h_0().w(px(spec.default)).max_w(widest),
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

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::panel_sizes::panels::{ENGINEERING_WORKFLOW, SHELL_SIDEBAR};
    use gpui::{size, TestAppContext};

    struct Row(Option<f32>);

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let side = div().size_full().debug_selector(|| "side".into());
            let side = match self.0 {
                Some(room) => Resizable::new(SHELL_SIDEBAR, Edge::Right, side).at_most(room),
                None => Resizable::new(ENGINEERING_WORKFLOW, Edge::Left, side),
            };
            div().size_full().flex().child(div().flex_1().min_w_0().h_full().debug_selector(|| "page".into())).child(side)
        }
    }

    fn widths(room: Option<f32>, saved: f32, window: f32, cx: &mut TestAppContext) -> (f32, f32) {
        let mut sizes = PanelSizes::default();
        sizes.set(None, &SHELL_SIDEBAR, saved);
        sizes.set(None, &ENGINEERING_WORKFLOW, saved);
        cx.update(|cx| init(sizes, None, cx));
        let (_, cx) = cx.add_window_view(|_, _| Row(room));
        cx.simulate_resize(size(px(window), px(600.)));
        cx.run_until_parked();
        let mut width = |name| f32::from(cx.debug_bounds(name).expect("it was laid out").size.width);
        (width("page"), width("side"))
    }

    #[gpui::test]
    fn a_side_panel_the_user_made_wide_leaves_its_page_the_larger_part(cx: &mut TestAppContext) {
        assert_eq!(widths(None, 340., 900., cx), (560., 340.));
        assert_eq!(widths(None, 560., 900., cx), (495., 405.));
        assert_eq!(widths(None, 560., 1400., cx), (840., 560.));
    }

    #[gpui::test]
    fn a_panel_takes_no_more_than_the_room_it_is_given(cx: &mut TestAppContext) {
        assert_eq!(widths(Some(280.), 310., 1140., cx), (860., 280.));
        assert_eq!(widths(Some(900.), 480., 900., cx), (420., 480.));
    }
}
