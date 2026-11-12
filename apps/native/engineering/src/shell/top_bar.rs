//! The top bar: project tabs (All Work + projects, which filter the
//! sidebar) and the views toggle, which marks the screen on show. Projects,
//! the one view without a native screen, hands off to the web workbench.

use super::nav::VIEWS;
use autopilot_shared::surface::Screen;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Segmented, Tabs};
use gpui::{div, prelude::*, px, App, SharedString, Window};
use std::rc::Rc;

type OnIndex = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type OnScreen = Rc<dyn Fn(Screen, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct TopBar {
    /// Tab labels after All Work, in the web's order.
    projects: Vec<SharedString>,
    /// 0 is All Work, then one per project.
    selected: usize,
    screen: Screen,
    on_project: OnIndex,
    on_view: OnScreen,
}

impl TopBar {
    pub fn new(
        projects: Vec<SharedString>,
        selected: usize,
        screen: Screen,
        on_project: impl Fn(usize, &mut Window, &mut App) + 'static,
        on_view: impl Fn(Screen, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            projects,
            selected,
            screen,
            on_project: Rc::new(on_project),
            on_view: Rc::new(on_view),
        }
    }
}

/// The views toggle's segment for `screen`.
pub fn view_index(screen: Screen) -> usize {
    VIEWS.iter().position(|(_, s)| *s == screen).unwrap_or(0)
}

impl RenderOnce for TopBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let on_project = self.on_project;
        let on_view = self.on_view;
        let empty = self.projects.is_empty();
        div()
            .h(px(42.))
            .flex_none()
            .flex()
            .items_end()
            // Room for the traffic lights of the transparent titlebar.
            .pl(px(84.))
            .pr(px(14.))
            .gap(px(12.))
            .border_b_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        Tabs::new("project-tabs")
                            .item("All Work")
                            .items(self.projects)
                            .selected(self.selected)
                            .on_select(move |ix, window, cx| on_project(*ix, window, cx)),
                    )
                    .when(empty, |el| {
                        el.child(
                            div()
                                .pb(px(8.))
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child("No projects match these filters."),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pb(px(6.))
                    .child(
                        Segmented::new("views")
                            .items(VIEWS.iter().map(|(label, _)| *label))
                            .selected(view_index(self.screen))
                            .on_select(move |ix, window, cx| {
                                if let Some((_, screen)) = VIEWS.get(*ix) {
                                    on_view(*screen, window, cx);
                                }
                            }),
                    )
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Projects opens in web ↗"),
                    ),
            )
    }
}
