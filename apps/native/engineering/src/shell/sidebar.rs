use autopilot_shared::navigation::ALL_PROJECTS;
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_shared::pending::{self, icon as request_icon, PendingKind};
use autopilot_shared::present::palette::NEW_TASK;
use autopilot_shared::present::project_tree::{RowKind, Section, TreeRow};
use autopilot_shared::present::{count_noun, initials, Tone};
use autopilot_shared::shell::AgentRef;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, one_line, resizable, tooltip, Count, Keycap, Resizable, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, FontWeight, ScrollHandle,
    SharedString, Stateful, Window,
};
use std::rc::Rc;

pub const HEAD_HEIGHT: f32 = 50.;
pub const TRAFFIC_LIGHTS: f32 = 84.;
const EDGE: f32 = 12.;
const NAME_ROOM: f32 = 290.;
const AVATAR: f32 = 32.;
const LEAD: f32 = 36.;
const ICON: f32 = 14.;

#[derive(Debug, Clone, PartialEq)]
pub enum SidebarAction {
    AllProjects,
    Search,
    NewTask,
    Next,
    CollapseAll,
    Elsewhere,
    Handled,
    Project(String),
    Close(String),
    Request(String),
    Agent(String, AgentRef),
    Fold(String, bool),
}

impl SidebarAction {
    /// It changes the sidebar itself, so one that is open over the page stays.
    pub fn stays(&self) -> bool {
        matches!(self, Self::Fold(..) | Self::CollapseAll)
    }
}

pub type OnAction = Rc<dyn Fn(SidebarAction, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Sidebar {
    pub rows: Vec<TreeRow>,
    pub projects: usize,
    pub any_open: bool,
    pub pending: Option<usize>,
    pub elsewhere: usize,
    pub handled: bool,
    pub all_projects: bool,
    pub scroll: ScrollHandle,
    pub open_project: AnyElement,
    /// The most points it may take of the window.
    pub room: f32,
    pub on: OnAction,
}

fn id(parts: &[&str]) -> ElementId {
    ElementId::Name(SharedString::from(parts.join("-")))
}

pub fn open_project_row(key: &'static str) -> Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(key)
        .h(px(34.))
        .mt(px(8.))
        .mx(px(6.))
        .pl(px(EDGE - 6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |el| el.bg(color(base.panel_2)))
        .child(Sidebar::lead("plus", base.accent))
        .child(Sidebar::label("Open project", base.dim))
}

impl Sidebar {
    fn press(&self, action: SidebarAction) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let on = self.on.clone();
        move |_, window, cx| {
            cx.stop_propagation();
            on(action.clone(), window, cx)
        }
    }

    fn row(&self, key: ElementId, height: f32, selected: bool, action: SidebarAction) -> Stateful<gpui::Div> {
        let base = theme().base;
        div()
            .id(key)
            .relative()
            .flex_none()
            .mx(px(6.))
            .h(px(height))
            .pl(px(EDGE - 6.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |el| el.bg(color(if selected { base.accent_dim } else { base.panel_2 })))
            .when(selected, |el| {
                el.bg(color(base.accent_dim)).child(
                    div().absolute().left_0().top(px(6.)).bottom(px(6.)).w(px(3.)).rounded(px(2.)).bg(color(base.accent)),
                )
            })
            .on_click(self.press(action))
    }

    fn head(&self, width: f32) -> AnyElement {
        let base = theme().base;
        div()
            .flex_none()
            .h(px(HEAD_HEIGHT))
            .pl(px(TRAFFIC_LIGHTS))
            .pr(px(EDGE))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .child(icons::line("layers", 16., base.accent))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(text::body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(width >= NAME_ROOM, |el| el.child("Autopilot")),
            )
            .child(
                div()
                    .id("tree-new-task")
                    .flex_none()
                    .p(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(move |el| el.bg(color(base.panel_3)))
                    .tooltip(tooltip(format!("{NEW_TASK} (⌘N)")))
                    .on_click(self.press(SidebarAction::NewTask))
                    .child(icons::line("plus", ICON, base.dim)),
            )
            .child(
                div()
                    .id("tree-search")
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .p(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(move |el| el.bg(color(base.panel_3)))
                    .tooltip(tooltip("Search"))
                    .on_click(self.press(SidebarAction::Search))
                    .child(icons::line("search", ICON, base.dim))
                    .child(Keycap::new("⌘K")),
            )
            .into_any_element()
    }

    fn summary(&self) -> AnyElement {
        let base = theme().base;
        let waiting = self.pending.is_some_and(|count| count > 0);
        let quiet_button = |key: &'static str| {
            div()
                .id(key)
                .flex_none()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(text::small())
                .text_color(color(base.dim))
                .hover(move |el| el.text_color(color(base.text)))
        };
        div()
            .flex_none()
            .px(px(EDGE + 4.))
            .pt(px(10.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Project managers"))
                    .child(div().flex_1().child(self.projects.to_string()))
                    .when(self.projects > 0, |el| {
                        el.child(
                            quiet_button("tree-collapse")
                                .on_click(self.press(SidebarAction::CollapseAll))
                                .child(if self.any_open { "Collapse all" } else { "Expand all" }),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .when(self.pending == Some(0), |el| el.child(icons::line("check", 15., base.green)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(if waiting { text::title() } else { text::body() })
                            .text_color(color(if waiting { base.text } else { base.dim }))
                            .child(pending::heading(self.pending)),
                    )
                    .child(
                        quiet_button("tree-handled")
                            .when(self.handled, |el| el.text_color(color(base.accent)))
                            .tooltip(tooltip("What you handled, newest first"))
                            .on_click(self.press(SidebarAction::Handled))
                            .child("Handled"),
                    )
                    .when(waiting, |el| {
                        el.child(
                            div()
                                .id("tree-next")
                                .flex_none()
                                .px(px(10.))
                                .py(px(4.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .cursor_pointer()
                                .bg(color(base.panel_3))
                                .hover(move |el| el.bg(color(base.accent_dim)))
                                .text_size(text::control())
                                .text_color(color(base.accent))
                                .tooltip(tooltip("Open the next request, oldest first (⌘⇧N)"))
                                .on_click(self.press(SidebarAction::Next))
                                .child("Next")
                                .child(icons::line("arrow-right", 12., base.accent)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn lead(icon: &str, tint: u32) -> gpui::Div {
        div().flex_none().w(px(LEAD)).flex().justify_center().child(icons::line(icon, ICON, tint))
    }

    fn label(label: impl Into<SharedString>, tint: u32) -> gpui::Div {
        div().flex_1().min_w_0().truncate().text_size(text::control()).text_color(color(tint)).child(label.into())
    }

    fn side(note: impl Into<SharedString>) -> gpui::Div {
        div().flex_none().max_w(px(110.)).truncate().text_size(text::small()).text_color(color(theme().base.faint)).child(note.into())
    }

    fn fold(&self, key: &str, open: bool, tip: &'static str) -> AnyElement {
        let base = theme().base;
        div()
            .id(id(&["tree-fold", key]))
            .flex_none()
            .p(px(3.))
            .rounded(px(4.))
            .hover(move |el| el.bg(color(base.panel_3)))
            .tooltip(tooltip(tip))
            .on_click(self.press(SidebarAction::Fold(key.to_owned(), !open)))
            .child(icons::line(if open { "chevron-down" } else { "chevron-right" }, 12., base.dim))
            .into_any_element()
    }

    fn render_row(&self, row: &TreeRow) -> AnyElement {
        let base = theme().base;
        let project = row.project.as_str();
        match &row.kind {
            RowKind::Project { name, activity, dot, pending, open, current } => {
                let group: SharedString = format!("tree-{project}").into();
                let avatar = div()
                    .relative()
                    .flex_none()
                    .size(px(AVATAR))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color(if *current { base.accent_dim } else { base.panel_3 }))
                    .text_size(text::small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(initials(name))
                    .children(dot.map(|tone| {
                        div()
                            .absolute()
                            .right(px(-1.))
                            .bottom(px(-1.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(color(base.panel))
                            .child(StatusDot::new(tone.into()).size(px(6.)))
                    }));
                self.row(id(&["tree-project", project]), 44., row.selected, SidebarAction::Project(project.to_owned()))
                    .group(group.clone())
                    .mt(px(8.))
                    .child(div().flex_none().w(px(LEAD)).flex().justify_center().child(avatar))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                one_line(name)
                                    .text_size(text::body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(if *current && !row.selected { base.accent } else { base.text })),
                            )
                            .child(one_line(activity).text_size(text::small()).text_color(color(base.dim))),
                    )
                    .child(
                        div()
                            .id(id(&["tree-close", project]))
                            .flex_none()
                            .px(px(4.))
                            .rounded(px(4.))
                            .invisible()
                            .group_hover(group, |el| el.visible())
                            .text_size(px(10.))
                            .text_color(color(base.dim))
                            .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                            .tooltip(tooltip("Close project"))
                            .on_click(self.press(SidebarAction::Close(project.to_owned())))
                            .child("✕"),
                    )
                    .when(*pending > 0, |el| el.child(Count::new(*pending)))
                    .child(self.fold(project, *open, if *open { "Collapse" } else { "Expand" }))
                    .into_any_element()
            }
            RowKind::Request { id: request, kind, title, age, detail } => {
                let tint = if *kind == Some(PendingKind::Failure) { base.red } else { base.dim };
                self.row(id(&["tree-request", request]), 30., row.selected, SidebarAction::Request(request.clone()))
                    .tooltip(tooltip(detail.clone()))
                    .child(Self::lead(request_icon(*kind), tint))
                    .child(Self::label(title.clone(), base.text))
                    .child(Self::side(age.clone()))
                    .into_any_element()
            }
            RowKind::Quiet => div()
                .flex_none()
                .h(px(28.))
                .mx(px(6.))
                .pl(px(EDGE - 6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(Self::lead("check", base.green))
                .child(Self::label(pending::NOTHING, base.faint))
                .into_any_element(),
            RowKind::Section { section, count, open } => {
                let key = section.fold(project);
                let icon = match section {
                    Section::Subagents => "branch",
                    Section::Imported => "layers",
                    Section::Archived => "document",
                };
                self.row(id(&["tree-section", &key]), 28., false, SidebarAction::Fold(key.clone(), !open))
                    .child(Self::lead(icon, base.faint))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .gap(px(6.))
                            .text_size(text::control())
                            .text_color(color(base.dim))
                            .child(section.label())
                            .children(count.map(|count| div().text_color(color(base.faint)).child(count.to_string()))),
                    )
                    .child(self.fold(&key, *open, if *open { "Collapse" } else { "Expand" }))
                    .into_any_element()
            }
            RowKind::Agent { agent, title, note, tone, detail, last } => {
                let (key, icon) = match agent {
                    AgentRef::Workstream(id) => (id, "terminal"),
                    AgentRef::Breakout(id) => (id, "bubble"),
                };
                let line = || div().absolute().left(px(LEAD / 2.)).w(px(1.)).bg(color(base.line)).top_0();
                let branch = div()
                    .relative()
                    .flex_none()
                    .w(px(LEAD))
                    .h_full()
                    .child(if *last { line().h(px(14.)) } else { line().bottom_0() })
                    .child(div().absolute().left(px(LEAD / 2.)).top(px(14.)).w(px(14.)).h(px(1.)).bg(color(base.line)));
                self.row(id(&["tree-agent", key]), 28., row.selected, SidebarAction::Agent(project.to_owned(), agent.clone()))
                    .tooltip(tooltip(detail.clone()))
                    .child(branch)
                    .child(icons::line(icon, ICON, if *tone == Tone::Normal { base.dim } else { theme().tone(*tone) }))
                    .child(Self::label(title.clone(), if row.selected { base.text } else { base.dim }))
                    .child(Self::side(note.clone()))
                    .into_any_element()
            }
            RowKind::Note(note) => div()
                .flex_none()
                .h(px(24.))
                .pl(px(EDGE + LEAD + 8.))
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(note.clone())
                .into_any_element(),
            RowKind::More { section, hidden } => {
                let key = section.all_shown(project);
                self.row(id(&["tree-more", &key]), 24., false, SidebarAction::Fold(key.clone(), true))
                    .pl(px(EDGE + LEAD + 2.))
                    .child(Self::label(format!("Show {hidden} more"), base.accent))
                    .into_any_element()
            }
        }
    }

    fn all_projects(&self) -> AnyElement {
        let base = theme().base;
        div()
            .flex_none()
            .py(px(5.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .child(
                self.row("tree-all".into(), 38., self.all_projects, SidebarAction::AllProjects)
                    .child(Self::lead("layers", base.accent))
                    .child(Self::label(ALL_PROJECTS, base.text).text_size(text::body()))
                    .child(icons::line("chevron-right", 12., base.dim)),
            )
            .into_any_element()
    }
}

impl RenderOnce for Sidebar {
    fn render(mut self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let width = resizable::width(&panels::SHELL_SIDEBAR, cx).min(self.room);
        let open_project = std::mem::replace(&mut self.open_project, gpui::Empty.into_any_element());
        let rows: Vec<AnyElement> = self.rows.iter().map(|row| self.render_row(row)).collect();
        let elsewhere = (self.elsewhere > 0).then(|| {
            self.row("tree-elsewhere".into(), 30., false, SidebarAction::Elsewhere)
                .mt(px(8.))
                .tooltip(tooltip("Opens the oldest one"))
                .child(Self::lead("question", base.dim))
                .child(Self::label(format!("{} in projects that are not open", count_noun(self.elsewhere, "request")), base.dim))
        });
        let panel = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.panel))
            .border_r_1()
            .border_color(color(base.line_soft))
            .child(self.head(width))
            .child(self.all_projects())
            .child(self.summary())
            .child(
                div()
                    .id("tree-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .pb(px(12.))
                    .children(rows)
                    .children(elsewhere)
                    .child(open_project),
            );
        Resizable::new(panels::SHELL_SIDEBAR, Edge::Right, panel).at_most(self.room)
    }
}
