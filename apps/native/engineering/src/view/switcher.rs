//! The anchored, searchable project switcher beside the project tabs.
//!
//! It lists every project in the catalog, marks the ones whose tab is already
//! open, and opens a project on click or Enter. Search is the project filter's
//! name / organisation / slug / repository match. Opening here only changes
//! navigation: the tab set, the selected project and the screen's scope.

use autopilot_shared::api::Project;
use autopilot_shared::present::palette::step_active;
use autopilot_shared::present::{OpenProjects, SwitcherItem};
use autopilot_ui::text_input::{Down, Up};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, Button, InputEvent, Tag, TextInput};
use gpui::{
    actions, anchored, deferred, div, point, prelude::*, px, ClickEvent, Context, ElementId,
    Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton, SharedString,
    Subscription, Window,
};

actions!(project_switcher, [CloseSwitcher]);

const CONTEXT: &str = "ProjectSwitcher";
const PLACEHOLDER: &str = "Find a project…";

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", CloseSwitcher, Some(CONTEXT))]
}

/// A project the user picked. The host decides what opening it means; this
/// element already closed itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitcherEvent {
    Open(String),
}

pub struct ProjectSwitcher {
    projects: Vec<Project>,
    open: OpenProjects,
    query: Entity<TextInput>,
    last_query: String,
    active: usize,
    expanded: bool,
    /// Where focus returns when the panel closes.
    host_focus: FocusHandle,
    _typed: Subscription,
    _entered: Subscription,
}

impl EventEmitter<SwitcherEvent> for ProjectSwitcher {}

impl ProjectSwitcher {
    pub fn new(
        projects: Vec<Project>,
        open: Vec<String>,
        host_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new(PLACEHOLDER, cx));
        let typed = cx.observe(&query, |this: &mut Self, query, cx| {
            let text = query.read(cx).text().to_owned();
            if text != this.last_query {
                this.last_query = text;
                this.active = 0;
            }
            cx.notify();
        });
        let entered = cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Submit { .. }) {
                this.choose(this.active, window, cx);
            }
        });
        Self {
            projects,
            open: OpenProjects::from_ids(open),
            query,
            last_query: String::new(),
            active: 0,
            expanded: false,
            host_focus,
            _typed: typed,
            _entered: entered,
        }
    }

    /// Replace the catalog and the open set after a snapshot or a tab change.
    pub fn set_data(&mut self, projects: Vec<Project>, open: Vec<String>, cx: &mut Context<Self>) {
        self.projects = projects;
        self.open = OpenProjects::from_ids(open);
        let len = self.items().len();
        self.active = self.active.min(len.saturating_sub(1));
        cx.notify();
    }

    /// Show the panel and focus its search field, as the top bar's button and
    /// the empty strip's "Open a project" action both do.
    pub fn open_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.last_query.clear();
        self.active = 0;
        self.query.update(cx, |input, cx| input.clear(cx));
        self.expanded = true;
        window.focus(&self.query.focus_handle(cx));
        cx.notify();
    }

    fn collapse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.expanded {
            self.expanded = false;
            window.focus(&self.host_focus);
            cx.notify();
        }
    }

    fn items(&self) -> Vec<SwitcherItem<'_>> {
        self.open.switcher(&self.projects, &self.last_query)
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.active = step_active(self.active, delta, self.items().len());
        cx.stop_propagation();
        cx.notify();
    }

    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.items().get(ix).map(|item| item.project.id.clone());
        if let Some(id) = id {
            self.collapse(window, cx);
            cx.emit(SwitcherEvent::Open(id));
        }
    }
}

impl Render for ProjectSwitcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let items = self.items();
        let empty = self.projects.is_empty();
        let rows: Vec<gpui::AnyElement> = items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let active = ix == self.active;
                let open = item.open;
                let name: SharedString = item.project.name.clone().into();
                let organization: SharedString =
                    item.project.organization_label().to_owned().into();
                let entity = cx.entity().downgrade();
                div()
                    .id(ElementId::Name(format!("project-switcher-row-{ix}").into()))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(text::control())
                    .text_color(color(if active { base.text } else { base.dim }))
                    .when(active, |el| el.bg(color(base.panel_2)))
                    .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                    .on_click(move |_: &ClickEvent, window, cx| {
                        let _ = entity.update(cx, |this, cx| this.choose(ix, window, cx));
                    })
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .flex_none()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(organization),
                    )
                    .when(open, |el| el.child(Tag::new("Open")))
                    .into_any_element()
            })
            .collect();

        let search = div()
            .flex_none()
            .px(px(10.))
            .py(px(8.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .child(self.query.clone());

        let list = if rows.is_empty() {
            div()
                .px(px(12.))
                .py(px(12.))
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(if empty {
                    "No projects yet."
                } else {
                    "No projects match."
                })
                .into_any_element()
        } else {
            div()
                .id("project-switcher-rows")
                .max_h(px(320.))
                .overflow_y_scroll()
                .p(px(4.))
                .flex()
                .flex_col()
                .gap(px(1.))
                .children(rows)
                .into_any_element()
        };

        // A compact label keeps the switcher visible beside a full tab strip;
        // the empty strip still spells out its own open action.
        let trigger = Button::new("project-switcher-toggle", "Open")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_panel(window, cx)));

        let panel = self.expanded.then(|| {
            let viewport = window.viewport_size();
            let dismiss = cx.entity().downgrade();
            let backdrop = deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("project-switcher-backdrop")
                        .occlude()
                        .w(viewport.width)
                        .h(viewport.height)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.collapse(window, cx));
                        }),
                ),
            )
            .with_priority(10);
            let menu = deferred(
                anchored().snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("project-switcher-panel")
                        .occlude()
                        .mt(px(4.))
                        .w(px(360.))
                        .max_h(px(420.))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(theme().radius())
                        .border_1()
                        .border_color(color(base.line))
                        .bg(color(base.panel))
                        .child(autopilot_ui::web_preview::cover())
                        .child(search)
                        .child(list)
                        .child(
                            div()
                                .flex_none()
                                .px(px(10.))
                                .py(px(6.))
                                .border_t_1()
                                .border_color(color(base.line))
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child("↵ opens · esc closes"),
                        ),
                ),
            )
            .with_priority(11);
            [backdrop.into_any_element(), menu.into_any_element()]
        });

        div()
            .key_context(CONTEXT)
            .capture_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &Down, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &CloseSwitcher, window, cx| this.collapse(window, cx)))
            .pb(px(4.))
            .child(
                div()
                    .id("project-switcher-trigger")
                    .tooltip(tooltip("Open a project"))
                    .child(trigger),
            )
            .children(panel.into_iter().flatten())
    }
}
