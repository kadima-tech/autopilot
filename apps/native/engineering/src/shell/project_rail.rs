//! The project rail down the window's left edge: All Projects, then the
//! projects the user opened, then the switcher that opens another. The rail
//! is explicit membership, not the whole catalog; closing a project here only
//! edits that membership, and the project and its work are untouched. It
//! scrolls, so every open project keeps its place however many there are.

use autopilot_shared::navigation::ALL_PROJECTS;
use autopilot_shared::present::initials;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, tooltip, DotTone, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontWeight, SharedString,
    Window,
};
use std::rc::Rc;

type OnProject = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
type OnClose = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The rail's width; the tiles are centred in it.
pub const RAIL_WIDTH: f32 = 64.;
const TILE: f32 = 38.;

/// One project the user opened.
#[derive(Debug, Clone)]
pub struct RailProject {
    pub id: SharedString,
    pub label: SharedString,
    /// Running or in-flight work, shown as a dot on the tile.
    pub running: bool,
}

/// What the rail's tiles do. The window owns the state.
pub struct RailActions {
    /// `None` is All Projects.
    pub on_project: OnProject,
    /// Close a project. The window decides whether to guard first.
    pub on_close: OnClose,
}

#[derive(IntoElement)]
pub struct ProjectRail {
    open: Vec<RailProject>,
    /// The selected project; `None` is All Projects.
    selected: Option<SharedString>,
    actions: RailActions,
    switcher: Option<AnyElement>,
}

impl ProjectRail {
    pub fn new(open: Vec<RailProject>, selected: Option<SharedString>, actions: RailActions) -> Self {
        Self {
            open,
            selected,
            actions,
            switcher: None,
        }
    }

    /// The project switcher, rendered after the open projects.
    pub fn switcher(mut self, element: impl IntoElement) -> Self {
        self.switcher = Some(element.into_any_element());
        self
    }
}

/// A rail tile: a rounded square holding `face`, marked when `active` by a
/// bar on the rail's edge and an accent fill. The switcher's open control
/// uses the same tile.
pub fn tile(id: impl Into<ElementId>, active: bool, face: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(id.into())
        .relative()
        .flex_none()
        .size(px(TILE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.))
        .cursor_pointer()
        .text_size(text::control())
        .font_weight(FontWeight::SEMIBOLD)
        .when(active, |el| {
            el.bg(color(base.accent_dim))
                .text_color(color(base.text))
                .border_1()
                .border_color(color(base.accent))
        })
        .when(!active, |el| {
            el.bg(color(base.panel_2))
                .text_color(color(base.dim))
                .border_1()
                .border_color(color(base.line_soft))
                .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
        })
        .child(face)
}

/// The bar beside the selected tile, on the rail's left edge.
fn marker(active: bool) -> impl IntoElement {
    div()
        .absolute()
        .left(px(0.))
        .top(px(9.))
        .w(px(3.))
        .h(px(20.))
        .rounded_r(px(2.))
        .when(active, |el| el.bg(color(theme().base.accent)))
}

fn slot(active: bool, tile: impl IntoElement) -> AnyElement {
    div()
        .relative()
        .w_full()
        .flex()
        .justify_center()
        .child(marker(active))
        .child(tile)
        .into_any_element()
}

impl RenderOnce for ProjectRail {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let RailActions {
            on_project,
            on_close,
        } = self.actions;

        let all_active = self.selected.is_none();
        let all = {
            let on_project = on_project.clone();
            let tint = if all_active { base.text } else { base.dim };
            tile(
                "project-rail-all",
                all_active,
                icons::a2ui("home", 17., tint).unwrap_or_else(|| "⌂".into_any_element()),
            )
            .tooltip(tooltip(ALL_PROJECTS))
            .on_click(move |_: &ClickEvent, window, cx| on_project(None, window, cx))
        };

        let projects: Vec<AnyElement> = self
            .open
            .iter()
            .map(|project| {
                let active = self.selected.as_ref() == Some(&project.id);
                let group: SharedString = format!("project-rail-{}", project.id).into();
                let select = {
                    let on_project = on_project.clone();
                    let id = project.id.to_string();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        on_project(Some(id.clone()), window, cx)
                    }
                };
                let close = {
                    let on_close = on_close.clone();
                    let id = project.id.to_string();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        on_close(id.clone(), window, cx)
                    }
                };
                let tile = tile(
                    ElementId::Name(format!("project-tab-{}", project.id).into()),
                    active,
                    initials(&project.label),
                )
                .group(group.clone())
                .tooltip(tooltip(project.label.clone()))
                .on_click(select)
                .when(project.running, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(color(base.panel))
                            .child(StatusDot::new(DotTone::Live).size(px(7.))),
                    )
                })
                .child(
                    div()
                        .id(ElementId::Name(format!("project-tab-{}-close", project.id).into()))
                        .absolute()
                        .right(px(-5.))
                        .top(px(-5.))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(color(base.line))
                        .bg(color(base.panel_3))
                        .text_size(px(9.))
                        .text_color(color(base.dim))
                        .invisible()
                        .group_hover(group, |el| el.visible())
                        .hover(move |el| el.text_color(color(base.text)))
                        .tooltip(tooltip("Close project"))
                        .on_click(close)
                        .child("✕"),
                );
                slot(active, tile)
            })
            .collect();

        div()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(6.))
            .pb(px(12.))
            .gap(px(10.))
            .bg(color(base.panel))
            .child(slot(all_active, all))
            .child(div().w(px(24.)).h(px(1.)).bg(color(base.line)))
            .child(
                div()
                    .id("project-rail-projects")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    // Room for the close badge that overhangs the first tile.
                    .pt(px(6.))
                    .gap(px(10.))
                    .children(projects)
                    .children(self.switcher.map(|switcher| {
                        div().w_full().flex().justify_center().child(switcher)
                    })),
            )
    }
}
