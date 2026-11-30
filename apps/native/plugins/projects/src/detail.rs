//! A project's page: the header (stage, organisation, description, the next
//! actions, figures), the area strip, Overview (what is happening and the
//! setup at a glance), Design's way into the Design screen, and the
//! Repositories, Rules and Skills settings pages.

use super::playbook::PlaybookEditor;
use super::{columns, empty, panel, prose, ProjectsScreen};
use autopilot_kit::screen::{show, ScreenEvent};
use autopilot_shared::api::Project;
use autopilot_shared::present::{now_seconds, relative_time, workstream_tone, Tone};
use autopilot_shared::projects::sections::{self, Area};
use autopilot_shared::projects::{
    default_branches, description, last_activity, project_tasks, project_workstreams,
    repository_meta, repository_sub, spaced, task_tone, DetailTab, Stage,
};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, StageBadge, StatusDot, Tabs, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, FontWeight, SharedString, Window,
};

fn metric(value: String, label: &'static str) -> AnyElement {
    let base = theme().base;
    div()
        .flex_1()
        .min_w(px(110.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(7.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.bg))
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .child(
            div()
                .text_size(px(9.5))
                .text_color(color(base.faint))
                .child(label.to_uppercase()),
        )
        .into_any_element()
}

/// `.project-detail-about dl`: a small label over a value.
pub(super) fn fact(label: &'static str, value: impl Into<SharedString>) -> AnyElement {
    let base = theme().base;
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(9.5))
                .text_color(color(base.faint))
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .truncate()
                .text_size(text::control())
                .child(value.into()),
        )
        .into_any_element()
}

/// `.project-detail-row`: a dot, a title and faint metadata.
fn row(
    id: SharedString,
    tone: Tone,
    title: String,
    meta: Vec<String>,
) -> gpui::Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(7.))
        .py(px(6.))
        .rounded(px(6.))
        .text_size(text::control())
        .text_color(color(base.dim))
        .cursor_pointer()
        .hover(move |el| el.bg(color(base.panel_2)).text_color(color(base.text)))
        .child(StatusDot::new(tone.into()))
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(meta.into_iter().map(|m| {
            div()
                .text_size(px(10.))
                .text_color(color(base.faint))
                .child(m)
        }))
        .child(div().text_color(color(base.faint)).child("›"))
}

/// A place on the project page's area strip: one of the page's areas, or a
/// tab another plugin contributes (by its index among those).
#[derive(Clone, Copy, PartialEq)]
enum AreaItem {
    Area(Area),
    Other(usize),
}

impl ProjectsScreen {
    /// A project's page: who it is and the next action, the area strip
    /// (Overview, Design, other plugins' tabs, Settings), then the area.
    pub(super) fn render_detail(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = self.project_header(project, cx);
        let strip = self.render_areas(cx);

        if !self.on(DetailTab::Agents) {
            self.agents = None;
            self.tools = None;
        }
        let other = self.others.element();
        let body = match other {
            Some(other) => other.into_any_element(),
            None => match self.tab.area() {
                Area::Overview => self.overview_tab(project, cx),
                Area::Design => {
                    let id = project.id.clone();
                    handoff(
                        "Design",
                        "Design reviews for this project open in the Design screen.",
                        Button::new("project-open-design", "Open Design")
                            .primary()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.go(show::DESIGN, Some(id.clone()), None, cx)
                            }))
                            .into_any_element(),
                    )
                }
                Area::Settings => self.render_settings(project, window, cx),
            },
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(18.))
            .pt(px(14.))
            .pb(px(22.))
            .min_w_0()
            .child(header)
            .child(strip)
            .child(body)
            .into_any_element()
    }

    /// The strip's places in order: Overview and Design where the layout
    /// lists them, other plugins' tabs, and Settings last.
    fn area_items(&self) -> Vec<AreaItem> {
        let areas = sections::areas(&self.tabs);
        let (settings, rest): (Vec<Area>, Vec<Area>) =
            areas.into_iter().partition(|area| *area == Area::Settings);
        rest.into_iter()
            .map(AreaItem::Area)
            .chain((0..self.others.len()).map(AreaItem::Other))
            .chain(settings.into_iter().map(AreaItem::Area))
            .collect()
    }

    fn render_areas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let items = self.area_items();
        if self.area_focus.len() != items.len() {
            self.area_focus = items.iter().map(|_| cx.focus_handle()).collect();
        }
        let titles: Vec<String> = self.others.titles().collect();
        let labels: Vec<SharedString> = items
            .iter()
            .map(|item| match item {
                AreaItem::Area(area) => area.label().into(),
                AreaItem::Other(ix) => titles.get(*ix).cloned().unwrap_or_default().into(),
            })
            .collect();
        let current = match self.others.selected() {
            Some(ix) => AreaItem::Other(ix),
            None => AreaItem::Area(self.tab.area()),
        };
        let selected = items.iter().position(|item| *item == current).unwrap_or(0);
        div()
            .flex()
            .min_w_0()
            .border_b_1()
            .border_color(color(theme().base.line_soft))
            .child(
                Tabs::new("project-areas")
                    .scrollable(self.areas_scroll.clone())
                    .items(labels)
                    .keyboard_focus(self.area_focus.clone())
                    .selected(selected)
                    .on_select(cx.listener(move |this, ix: &usize, window, cx| {
                        match items.get(*ix).copied() {
                            Some(AreaItem::Area(area)) => {
                                this.set_tab(sections::area_page(area, this.tab, &this.tabs), cx)
                            }
                            Some(AreaItem::Other(other)) => {
                                this.others.open(other, window, cx);
                                cx.notify();
                            }
                            None => {}
                        }
                    })),
            )
            .into_any_element()
    }

    /// Who the project is, what it is for, the next action and the figures
    /// that say how it is doing. Wraps instead of clipping when narrow.
    fn project_header(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let stage = Stage::of(project);
        let id = project.id.clone();
        let activity = last_activity(project)
            .map(|at| relative_time(at, now_seconds()))
            .unwrap_or_else(|| "—".to_owned());
        let task_total = project.task_count.map(|n| n.to_string()).unwrap_or_else(|| {
            self.tasks.as_ref().map_or_else(
                || "—".to_owned(),
                |tasks| project_tasks(tasks, &project.id).len().to_string(),
            )
        });

        let (pm, board, engineering, new_task) = (id.clone(), id.clone(), id.clone(), id);
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(4.))
            .child(
                Button::new("project-new-task", "+ New task")
                    .primary()
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_new_task(new_task.clone(), window, cx)
                    })),
            )
            .child(
                Button::new("project-open-pm", "Project manager").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.go(show::PLANNING, Some(pm.clone()), None, cx)
                    },
                )),
            )
            .child(
                Button::new("project-open-board", "Board").on_click(cx.listener(
                    move |_, _: &ClickEvent, _, cx| cx.emit(ScreenEvent::OpenBoard(board.clone())),
                )),
            )
            .child(
                Button::new("project-open-engineering", "Engineering").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.go(show::ENGINEERING, Some(engineering.clone()), None, cx)
                    },
                )),
            );

        div()
            .flex()
            .flex_wrap()
            .gap(px(16.))
            .px(px(18.))
            .py(px(16.))
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex_1()
                    .min_w(px(260.))
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(7.))
                            .text_size(px(10.5))
                            .text_color(color(base.faint))
                            .child(
                                Button::new("project-back", "‹ All projects").on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.close_project(cx)
                                    }),
                                ),
                            )
                            .child(StageBadge::new(stage.key(), stage.label()))
                            .child(project.organization_label().to_owned())
                            .when(project.source.as_deref() == Some("conductor"), |el| {
                                el.child(Tag::new("imported"))
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(project.name.clone()),
                    )
                    .child(
                        div()
                            .max_w(px(680.))
                            .text_size(text::control())
                            .line_height(px(18.))
                            .text_color(color(base.dim))
                            .child(description(project).map(str::to_owned).unwrap_or_else(|| {
                                "No description yet. Add one in Settings › General.".to_owned()
                            })),
                    )
                    .child(actions),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(240.))
                    .flex()
                    .flex_wrap()
                    .content_center()
                    .gap(px(6.))
                    .child(metric(project.active_workstreams.to_string(), "active workstreams"))
                    .child(metric(task_total, "planning tasks"))
                    .child(metric(project.repositories.len().to_string(), "repositories"))
                    .child(metric(activity, "last activity")),
            )
            .into_any_element()
    }

    /// What is happening (active work and planning) and the project's
    /// setup at a glance, each line a way into its settings page.
    fn overview_tab(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let tasks = match (&self.tasks, &self.tasks_error) {
            (Some(tasks), _) => project_tasks(tasks, &project.id),
            _ => Vec::new(),
        };
        let open_board = project.id.clone();
        let mut planning = panel(
            "Planning tasks",
            self.tasks.as_ref().map(|_| tasks.len()),
            vec![Button::new("project-tasks-board", "Open board")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(ScreenEvent::OpenBoard(open_board.clone()))
                }))
                .into_any_element()],
        );
        planning = match (&self.tasks, &self.tasks_error) {
            (None, Some(error)) => {
                planning.child(empty(format!("Could not load planning tasks: {error}")))
            }
            (None, None) => planning.child(empty("Loading planning tasks…")),
            (Some(_), _) if tasks.is_empty() => planning.child(empty(
                "No planning tasks yet. Capture intent with the project manager or on the board.",
            )),
            (Some(_), error) => planning
                .when_some(error.as_ref(), |el, error| {
                    el.child(empty(format!(
                        "Showing the last tasks read; refreshing failed: {error}"
                    )))
                })
                .child(div().flex().flex_col().gap(px(2.)).children(
                    tasks.iter().take(6).map(|task| {
                        let board = project.id.clone();
                        row(
                            format!("project-task-{}", task.id).into(),
                            task_tone(task),
                            task.title.clone(),
                            vec![spaced(&task.status)],
                        )
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            cx.emit(ScreenEvent::OpenBoard(board.clone()))
                        }))
                    }),
                )),
        };

        let workstreams = project_workstreams(&self.workstreams, &project.id);
        let now = now_seconds();
        let engineering = project.id.clone();
        let mut recent = panel(
            "Recent work",
            Some(workstreams.len()),
            vec![Button::new("project-work-engineering", "Open engineering")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(show::ENGINEERING, Some(engineering.clone()), None, cx)
                }))
                .into_any_element()],
        );
        recent = if workstreams.is_empty() {
            recent.child(empty(
                "No work yet. Start some with New task, or from a planning task.",
            ))
        } else {
            recent.child(div().flex().flex_col().gap(px(2.)).children(
                workstreams.iter().take(8).map(|ws| {
                    let (project_id, ws_id) = (project.id.clone(), ws.id.clone());
                    row(
                        format!("project-ws-{}", ws.id).into(),
                        workstream_tone(&ws.status),
                        ws.title.clone(),
                        vec![spaced(&ws.status), relative_time(&ws.updated_at, now)],
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.go(
                            show::ENGINEERING,
                            Some(project_id.clone()),
                            Some(ws_id.clone()),
                            cx,
                        )
                    }))
                }),
            ))
        };

        // The default branch's CI has its one home here, above the work built on it.
        self.default_ci.update(cx, |ci, cx| ci.show(project, cx));
        columns(
            vec![self.default_ci.clone().into_any_element()],
            vec![recent.into_any_element(), planning.into_any_element()],
        )
        .child(self.setup_panel(cx))
        .into_any_element()
    }

    /// Every settings page with what it covers and whom it reaches: the
    /// map of Settings, one click from each page.
    fn setup_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let groups = sections::settings_pages(&self.tabs);
        panel("Setup", None, Vec::new())
            .children(groups.into_iter().map(|(group, pages)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .px(px(7.))
                            .pt(px(4.))
                            .text_size(px(10.))
                            .text_color(color(base.faint))
                            .child(group.label().to_uppercase()),
                    )
                    .children(pages.into_iter().map(|page| {
                        div()
                            .id(SharedString::from(format!("project-setup-{}", page.key())))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .px(px(7.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |el| el.bg(color(base.panel_2)))
                            .child(
                                div()
                                    .w(px(130.))
                                    .flex_none()
                                    .text_size(text::control())
                                    .child(page.label()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(160.))
                                    .text_size(text::small())
                                    .text_color(color(base.dim))
                                    .child(page.summary()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(color(base.faint))
                                    .child(page.scope().label()),
                            )
                            .child(div().text_color(color(base.faint)).child("›"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set_tab(page, cx)
                            }))
                    }))
            }))
            .into_any_element()
    }

    /// The playbook editor for `project`, created once per opened project so
    /// an edit typed for one is never saved to another.
    fn playbook_editor_for(&mut self, project: &Project, cx: &mut Context<Self>) -> Entity<PlaybookEditor> {
        if let Some((id, editor)) = &self.playbook_editor {
            if *id == project.id {
                let editor = editor.clone();
                editor.update(cx, |editor, cx| editor.set_project(project, cx));
                return editor;
            }
        }
        let client = self.client.clone();
        let editor = cx.new(|cx| PlaybookEditor::new(client, project, cx));
        self._playbook_events = Some(cx.subscribe(&editor, |_, _, event: &ScreenEvent, cx| cx.emit(event.clone())));
        self.playbook_editor = Some((project.id.clone(), editor.clone()));
        editor
    }

    pub(super) fn repositories_tab(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let playbook = self.playbook_editor_for(project, cx);
        let base = theme().base;
        let manage = project.id.clone();
        let mut list = panel(
            "Repositories",
            Some(project.repositories.len()),
            vec![Button::new("project-manage-repos", "+ Manage repositories")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.show_dialog(super::DialogMode::Repositories(manage.clone()), window, cx)
                }))
                .into_any_element()],
        );
        list = if project.repositories.is_empty() {
            list.child(empty("This project has no checkout yet. Add one, or assign a repository from another project, with Manage repositories."))
        } else {
            list.child(div().flex().flex_col().gap(px(5.)).children(
                project.repositories.iter().map(|repo| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(9.))
                        .py(px(8.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(color(base.line_soft))
                        .bg(color(base.panel_2))
                        .child(div().text_size(text::heading()).child(repo.name.clone()))
                        .child(
                            div()
                                .truncate()
                                .text_size(text::small())
                                .text_color(color(base.dim))
                                .child(repository_sub(repo)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(color(base.faint))
                                .child(repository_meta(repo, true)),
                        )
                }),
            ))
        };
        columns(
            vec![list.into_any_element(), playbook.into_any_element()],
            vec![panel("Ownership", None, Vec::new())
                .child(prose("A repository belongs to exactly one project. Assigning an existing checkout moves its workstreams with it, which is how a plan that started as several imported projects becomes one container."))
                .into_any_element()],
        )
        .into_any_element()
    }
}

fn handoff(title: &'static str, text_: &'static str, action: AnyElement) -> AnyElement {
    panel(title, None, Vec::new())
        .child(prose(text_))
        .child(div().flex().child(action))
        .into_any_element()
}

pub(super) fn rules_tab(project: &Project) -> AnyElement {
    let base = theme().base;
    let branches = default_branches(project);
    let bases = if branches.is_empty() {
        "No repository yet".to_owned()
    } else {
        branches.join(", ")
    };
    let rule = |title: &'static str, hint: String| {
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(text::control())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(hint),
            )
    };
    columns(
        vec![panel("Project guardrails", None, Vec::new())
            .child(rule("Risk gate", "Medium risk and above needs approval before a run starts.".into()))
            .child(rule("Pull request contract", "Runs commit only in their own worktree and hand the PR title/description to the platform.".into()))
            .child(rule("Default bases", format!("{bases} — used for the first branch unless a task overrides it.")))
            .into_any_element()],
        vec![panel("Project-specific rules", None, Vec::new())
            .child(prose("Per-project instructions, protected paths and conventions will sit here. The platform-wide gates above already apply to every run."))
            .into_any_element()],
    )
    .into_any_element()
}

pub(super) fn skills_tab() -> AnyElement {
    columns(
        vec![panel("Project skills", Some(0), Vec::new())
            .child(empty("No project-specific skills yet. This is where reusable instructions for this product will be attached, so a run can discover them without repeating context in every objective."))
            .into_any_element()],
        vec![panel("How skills will work", None, Vec::new())
            .child(prose("Skills stay attached to the project container, alongside its repositories and rules. A run inherits them from the project it belongs to, not from a global install."))
            .into_any_element()],
    )
    .into_any_element()
}
