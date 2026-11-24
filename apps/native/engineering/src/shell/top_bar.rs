//! The top bar: All Projects and the open project tabs, the project
//! switcher, and the views toggle. The strip is explicit membership — All
//! Projects plus the projects the user opened — rather than the whole
//! catalog. Closing a tab only edits that membership; the project and its
//! work are untouched. The toggle lists the selected tab's views: a
//! project's sub-views from its workflow (`autopilot_shared::navigation`),
//! or the portfolio and All Work.

use autopilot_shared::navigation::ALL_PROJECTS;
use autopilot_shared::present::tab_layout;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{popover, tooltip, DotTone, Segmented, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Div, ElementId, SharedString, Stateful,
    Window,
};
use std::rc::Rc;

type OnProject = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
type OnClose = Rc<dyn Fn(String, &mut Window, &mut App)>;
type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;
type OnView = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// One project with a tab in the strip.
#[derive(Debug, Clone)]
pub struct OpenTab {
    pub id: SharedString,
    pub label: SharedString,
    /// Running or in-flight work, shown as a dot before the label.
    pub running: bool,
}

/// What the top bar's controls do. The screen owns the state.
pub struct TopBarActions {
    /// `None` is All Projects.
    pub on_project: OnProject,
    /// Close a project tab. The screen decides whether to guard first.
    pub on_close: OnClose,
    /// Show the project switcher.
    pub on_open: OnPress,
    pub on_view: OnView,
}

#[derive(IntoElement)]
pub struct TopBar {
    open: Vec<OpenTab>,
    selected: Option<SharedString>,
    /// The views toggle: the selected tab's views, by label and route id.
    views: Vec<(SharedString, String)>,
    /// The entry of `views` on show.
    active: Option<usize>,
    /// Tab slots before the strip overflows.
    capacity: usize,
    actions: TopBarActions,
    switcher: Option<AnyElement>,
    trailing: Vec<AnyElement>,
}

impl TopBar {
    pub fn new(
        open: Vec<OpenTab>,
        selected: Option<SharedString>,
        views: Vec<(SharedString, String)>,
        active: Option<usize>,
        capacity: usize,
        actions: TopBarActions,
    ) -> Self {
        Self {
            open,
            selected,
            views,
            active,
            capacity,
            actions,
            switcher: None,
            trailing: Vec::new(),
        }
    }

    /// The anchored project switcher, rendered immediately after the tabs.
    pub fn switcher(mut self, element: impl IntoElement) -> Self {
        self.switcher = Some(element.into_any_element());
        self
    }

    /// A control after the views toggle (the Capture button).
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing.push(element.into_any_element());
        self
    }
}

/// A conservative width for the right-hand controls: the views toggle with
/// these labels, the Capture button, and the All Projects tab and switcher.
/// The toggle follows the project's workflow, so its width does too.
pub fn controls_width<'a>(labels: impl IntoIterator<Item = &'a str>) -> f32 {
    const CHAR: f32 = 7.5;
    const ITEM_PADDING: f32 = 22.;
    const FIXED: f32 = 250.;
    FIXED
        + labels
            .into_iter()
            .map(|label| label.chars().count() as f32 * CHAR + ITEM_PADDING)
            .sum::<f32>()
}

/// How many project tabs fit before the strip switches to its overflow menu.
/// A deliberately conservative width estimate keeps the last tab and its
/// close control on screen at the minimum window size.
pub fn tab_capacity(width: f32, controls: f32) -> usize {
    const TRAFFIC_LIGHTS: f32 = 84.;
    const TAB_WIDTH: f32 = 150.;
    (((width - TRAFFIC_LIGHTS - controls).max(TAB_WIDTH)) / TAB_WIDTH)
        .floor()
        .clamp(1., 8.) as usize
}

fn tab_button(
    id: SharedString,
    label: SharedString,
    active: bool,
    running: bool,
    on_select: OnPress,
    on_close: Option<(String, OnClose)>,
) -> Stateful<Div> {
    let base = theme().base;
    let tab_id = ElementId::Name(format!("project-tab-{id}").into());
    let tab = div()
        .id(tab_id.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .px(px(10.))
        .py(px(7.))
        .text_size(text::control())
        .border_b_2()
        .cursor_pointer()
        .when(active, |el| {
            el.border_color(color(base.accent))
                .text_color(color(base.text))
        })
        .when(!active, |el| {
            el.border_color(color(base.bg))
                .text_color(color(base.dim))
                .hover(move |el| el.text_color(color(base.text)))
        })
        .on_click(move |_: &ClickEvent, window, cx| on_select(window, cx))
        .children(running.then(|| StatusDot::new(DotTone::Live).size(px(5.))))
        .child(label);
    match on_close {
        Some((close_id, close)) => tab.child(
            div()
                .id(ElementId::NamedChild(Box::new(tab_id), "close".into()))
                .flex_none()
                .px(px(2.))
                .rounded(px(3.))
                .text_size(px(10.))
                .text_color(color(base.faint))
                .tooltip(tooltip("Close tab"))
                .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                .on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    close(close_id.clone(), window, cx);
                })
                .child("✕"),
        ),
        None => tab,
    }
}

impl RenderOnce for TopBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let TopBarActions {
            on_project,
            on_close,
            on_open,
            on_view,
        } = self.actions;
        let (visible, overflow) = tab_layout(&self.open, self.capacity);
        let hidden_selected = self
            .selected
            .as_ref()
            .is_some_and(|selected| overflow.iter().any(|tab| &tab.id == selected));

        let mut strip: Vec<AnyElement> = Vec::new();
        let all = {
            let on_project = on_project.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| on_project(None, window, cx))
        };
        strip.push(
            tab_button(
                "all-projects".into(),
                ALL_PROJECTS.into(),
                self.selected.is_none(),
                false,
                all,
                None,
            )
            .into_any_element(),
        );

        for tab in visible {
            let selected = self.selected.as_ref() == Some(&tab.id);
            let select = {
                let on_project = on_project.clone();
                let id = tab.id.to_string();
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    on_project(Some(id.clone()), window, cx)
                })
            };
            let id = tab.id.to_string();
            strip.push(
                tab_button(
                    tab.id.clone(),
                    tab.label.clone(),
                    selected,
                    tab.running,
                    select,
                    Some((id, on_close.clone())),
                )
                .into_any_element(),
            );
        }

        if self.open.is_empty() {
            let on_open = on_open.clone();
            strip.push(
                div()
                    .id("project-tabs-empty-open")
                    .flex()
                    .flex_none()
                    .items_center()
                    .pb(px(9.))
                    .pl(px(6.))
                    .text_size(text::control())
                    .text_color(color(base.accent))
                    .cursor_pointer()
                    .hover(move |el| el.text_color(color(base.text)))
                    .on_click(move |_: &ClickEvent, window, cx| on_open(window, cx))
                    .child("+ Open a project")
                    .into_any_element(),
            );
        }

        if !overflow.is_empty() {
            let menu_open = window.use_keyed_state("project-overflow-open", cx, |_, _| false);
            let is_open = *menu_open.read(cx);
            let toggle = menu_open.clone();
            let trigger = div()
                .id("project-overflow-toggle")
                .flex()
                .flex_none()
                .items_center()
                .px(px(9.))
                .py(px(7.))
                .text_size(text::control())
                .border_b_2()
                .cursor_pointer()
                .when(hidden_selected, |el| {
                    el.border_color(color(base.accent))
                        .text_color(color(base.text))
                })
                .when(!hidden_selected, |el| {
                    el.border_color(color(base.bg))
                        .text_color(color(base.dim))
                        .hover(move |el| el.text_color(color(base.text)))
                })
                .tooltip(tooltip("More open projects"))
                .on_click(move |_: &ClickEvent, _, cx| {
                    toggle.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    })
                })
                .child(format!("+{}", overflow.len()));

            let menu = is_open.then(|| {
                let dismiss = menu_open.clone();
                let rows: Vec<AnyElement> = overflow
                    .iter()
                    .map(|tab| {
                        let select_for_row = {
                            let on_project = on_project.clone();
                            let id = tab.id.to_string();
                            Rc::new(move |window: &mut Window, cx: &mut App| {
                                on_project(Some(id.clone()), window, cx)
                            })
                        };
                        let close = on_close.clone();
                        let close_id = tab.id.to_string();
                        let close_tab_menu = menu_open.clone();
                        let close_row_menu = menu_open.clone();
                        let active = self.selected.as_ref() == Some(&tab.id);
                        div()
                            .id(ElementId::Name(
                                format!("project-overflow-{}", tab.id).into(),
                            ))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(text::control())
                            .text_color(color(if active { base.text } else { base.dim }))
                            .when(active, |el| el.bg(color(base.panel_2)))
                            .hover(move |el| {
                                el.bg(color(base.panel_3)).text_color(color(base.text))
                            })
                            .when(tab.running, |el| {
                                el.child(StatusDot::new(DotTone::Live).size(px(5.)))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(tab.label.clone()))
                            .child(
                                div()
                                    .id(ElementId::Name(
                                        format!("project-overflow-{}-close", tab.id).into(),
                                    ))
                                    .flex_none()
                                    .px(px(2.))
                                    .rounded(px(3.))
                                    .text_size(px(10.))
                                    .text_color(color(base.faint))
                                    .tooltip(tooltip("Close tab"))
                                    .hover(move |el| {
                                        el.bg(color(base.panel_3)).text_color(color(base.text))
                                    })
                                    .on_click(move |_: &ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        close_tab_menu.update(cx, |open, cx| {
                                            *open = false;
                                            cx.notify();
                                        });
                                        close(close_id.clone(), window, cx);
                                    })
                                    .child("✕"),
                            )
                            .on_click(move |_: &ClickEvent, window, cx| {
                                close_row_menu.update(cx, |open, cx| {
                                    *open = false;
                                    cx.notify();
                                });
                                select_for_row(window, cx);
                            })
                            .into_any_element()
                    })
                    .collect();
                let menu = popover::surface("project-overflow-menu")
                    .min_w(px(220.))
                    .max_w(px(360.))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .children(rows);
                popover::popover(
                    "project-overflow-menu",
                    window,
                    move |_, cx| {
                        dismiss.update(cx, |open, cx| {
                            *open = false;
                            cx.notify();
                        })
                    },
                    menu,
                )
            });

            let overflow_control = div()
                .flex()
                .flex_col()
                .child(trigger)
                .children(menu.into_iter().flatten());
            strip.push(overflow_control.into_any_element());
        }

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
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_end()
                            .gap(px(4.))
                            .children(strip),
                    )
                    .children(
                        self.switcher
                            .map(|switcher| div().flex_none().child(switcher)),
                    )
                    .child(div().flex_1()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pb(px(6.))
                    .child({
                        let toggle = Segmented::new("views")
                            .items(self.views.iter().map(|(label, _)| label.clone()));
                        let toggle = match self.active {
                            Some(ix) => toggle.selected(ix),
                            None => toggle,
                        };
                        let views = self.views.clone();
                        toggle.on_select(move |ix, window, cx| {
                            if let Some((_, id)) = views.get(*ix) {
                                on_view(id.clone(), window, cx);
                            }
                        })
                    })
                    .children(self.trailing),
            )
    }
}
