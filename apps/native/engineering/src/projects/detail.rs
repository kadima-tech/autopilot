//! A project's page: the hero (stage, organisation, description, actions,
//! metrics), the web's tabs, and every tab but Harnesses
//! (`ProjectDetail.tsx`). Design opens the native Design screen on this
//! project; Agents (MCP access) and New task hand off to the web.

use super::{columns, empty, panel, prose, ProjectsScreen};
use autopilot_shared::api::Project;
use autopilot_shared::present::{now_seconds, relative_time, Tone};
use autopilot_shared::projects::{
    default_branches, description, github_status, last_activity, linear_status, project_tasks,
    project_workstreams, repository_meta, repository_sub, source_label, spaced, task_tone,
    workstream_tone, DetailTab, Stage,
};
use autopilot_shared::surface::Screen;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, DotTone, Pill, Segmented, StageBadge, StatusDot, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString, Window,
};

fn dot(tone: Tone) -> DotTone {
    match tone {
        Tone::Green => DotTone::Live,
        Tone::Red => DotTone::Error,
        Tone::Amber => DotTone::Warning,
        Tone::Accent => DotTone::Accent,
        _ => DotTone::Idle,
    }
}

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
fn fact(label: &'static str, value: impl Into<SharedString>) -> AnyElement {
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
        .child(StatusDot::new(dot(tone)))
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(meta.into_iter().map(|m| {
            div()
                .text_size(px(10.))
                .text_color(color(base.faint))
                .child(m)
        }))
        .child(div().text_color(color(base.faint)).child("›"))
}

impl ProjectsScreen {
    pub(super) fn render_detail(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let stage = Stage::of(project);
        let id = project.id.clone();
        let activity = last_activity(project)
            .map(|at| relative_time(at, now_seconds()))
            .unwrap_or_else(|| "—".to_owned());
        let task_total = project.task_count.unwrap_or_else(|| {
            self.tasks
                .as_ref()
                .map_or(0, |tasks| project_tasks(tasks, &project.id).len() as i64)
        });

        let (open_planning, open_engineering, settings) = (id.clone(), id.clone(), id.clone());
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(4.))
            .child(
                Button::new("project-settings", "Project settings").on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.show_dialog(Some(settings.clone()), window, cx)
                    },
                )),
            )
            .child(
                Button::new("project-open-planning", "Open planning").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.go(Screen::Planning, Some(open_planning.clone()), None, cx)
                    },
                )),
            )
            .child(
                Button::new("project-open-engineering", "Open engineering").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.go(
                            Screen::Engineering,
                            Some(open_engineering.clone()),
                            None,
                            cx,
                        )
                    },
                )),
            )
            .child(
                Button::new("project-new-task", "New task in web ↗")
                    .disabled(!self.hosted)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.emit(crate::screen::ScreenEvent::OpenInWeb)
                    })),
            );

        let hero = div()
            .flex()
            .gap(px(24.))
            .px(px(18.))
            .py(px(16.))
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .text_size(px(10.5))
                            .text_color(color(base.faint))
                            .child(StageBadge::new(stage.key(), stage.label()))
                            .child(project.organization_label().to_owned())
                            .when(project.source.as_deref() == Some("conductor"), |el| {
                                el.child(Tag::new("imported"))
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(25.))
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
                                "No description yet. Project settings is the place to capture what this container is for.".to_owned()
                            })),
                    )
                    .child(actions),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(260.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(metric(project.repositories.len().to_string(), "repositories"))
                            .child(metric(task_total.to_string(), "planning tasks")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(metric(project.active_workstreams.to_string(), "active workstreams"))
                            .child(metric(activity, "last activity")),
                    ),
            );

        let harness_count = self.harness_assigned(project);
        let labels: Vec<String> = DetailTab::ALL
            .iter()
            .map(|tab| {
                let count = match tab {
                    DetailTab::Repositories => Some(project.repositories.len()),
                    DetailTab::Harnesses => Some(harness_count),
                    DetailTab::Integrations => {
                        Some(self.providers.len() + project.integrations.len())
                    }
                    _ => None,
                };
                match count {
                    Some(count) => format!("{}  {count}", tab.label()),
                    None => tab.label().to_owned(),
                }
            })
            .collect();
        let selected = DetailTab::ALL
            .iter()
            .position(|tab| *tab == self.tab)
            .unwrap_or(0);
        let tabs = Segmented::new("project-tabs")
            .items(labels)
            .selected(selected)
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(tab) = DetailTab::ALL.get(*ix) {
                    this.set_tab(*tab, cx);
                }
            }));

        let body = match self.tab {
            DetailTab::Overview => self.overview_tab(project, cx),
            DetailTab::Design => handoff(
                "Design",
                "Design tickets for this project open in the native Design screen.",
                Button::new("project-open-design", "Open Design")
                    .primary()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.go(Screen::Design, Some(id.clone()), None, cx)
                    }))
                    .into_any_element(),
            ),
            DetailTab::Repositories => self.repositories_tab(project, cx),
            DetailTab::Harnesses => self.harnesses_tab(project, window, cx),
            DetailTab::Integrations => self.integrations_tab(project, cx),
            DetailTab::Agents => handoff(
                "Agent access",
                "MCP access for outside agents (tokens and scopes) is managed in the web workbench.",
                crate::screen::open_in_web(self.hosted, cx),
            ),
            DetailTab::Rules => rules_tab(project),
            DetailTab::Skills => skills_tab(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(18.))
            .pt(px(14.))
            .pb(px(22.))
            .child(
                div().flex().child(
                    Button::new("project-back", "‹ All projects").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.close_project(cx)),
                    ),
                ),
            )
            .child(hero)
            .child(div().flex().child(tabs))
            .child(body)
            .into_any_element()
    }

    fn overview_tab(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let order: Vec<&str> = self.projects.iter().map(|p| p.id.as_str()).collect();
        let position = order.iter().position(|id| *id == project.id).unwrap_or(0);
        let (left, right) = (project.id.clone(), project.id.clone());
        let busy = self.reorder.busy;
        let about = panel("About", None, Vec::new())
            .child(prose(
                description(project)
                    .unwrap_or("This project has no description yet.")
                    .to_owned(),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .child(fact("Stage", Stage::of(project).label()))
                    .child(fact("Source", source_label(project))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .child(fact(
                        "Workspaces",
                        format!(
                            "{} open · {} total",
                            project.open_workspaces, project.total_workspaces
                        ),
                    ))
                    .child(fact(
                        "Configuration keys",
                        match project.configuration.len() {
                            0 => "None yet".to_owned(),
                            n => n.to_string(),
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(fact(
                        "Tab order",
                        format!("{} of {}", position + 1, order.len()),
                    ))
                    .child(
                        Button::new("project-move-left", "‹ Earlier")
                            .disabled(position == 0)
                            .pending(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_project(left.clone(), -1, cx)
                            })),
                    )
                    .child(
                        Button::new("project-move-right", "Later ›")
                            .disabled(position + 1 >= order.len())
                            .pending(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_project(right.clone(), 1, cx)
                            })),
                    ),
            )
            .children(self.reorder.banners());

        let tasks = match (&self.tasks, &self.tasks_error) {
            (Some(tasks), _) => project_tasks(tasks, &project.id),
            _ => Vec::new(),
        };
        let open_board = project.id.clone();
        let mut planning = panel(
            "Planning tasks",
            Some(tasks.len()),
            vec![Button::new("project-open-board", "Open board")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(Screen::Planning, Some(open_board.clone()), None, cx)
                }))
                .into_any_element()],
        );
        planning = match (&self.tasks, &self.tasks_error) {
            (None, Some(error)) => {
                planning.child(empty(format!("Could not load planning tasks: {error}")))
            }
            (None, None) => planning.child(empty("Loading planning tasks…")),
            (Some(_), _) if tasks.is_empty() => planning.child(empty(
                "No planning tasks yet. Capture intent on the planning board.",
            )),
            (Some(_), _) => planning.child(div().flex().flex_col().gap(px(2.)).children(
                tasks.iter().take(6).map(|task| {
                    let project_id = project.id.clone();
                    row(
                        format!("project-task-{}", task.id).into(),
                        task_tone(task),
                        task.title.clone(),
                        vec![spaced(&task.status)],
                    )
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.go(Screen::Planning, Some(project_id.clone()), None, cx)
                        },
                    ))
                }),
            )),
        };

        let workstreams = project_workstreams(&self.workstreams, &project.id);
        let now = now_seconds();
        let engineering = project.id.clone();
        let mut recent = panel(
            "Recent workstreams",
            Some(workstreams.len()),
            vec![
                Button::new("project-open-engineering-2", "Open engineering")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.go(Screen::Engineering, Some(engineering.clone()), None, cx)
                    }))
                    .into_any_element(),
            ],
        );
        recent = if workstreams.is_empty() {
            recent.child(empty(
                "No workstreams yet. Start one with New task, or spawn from a planning task.",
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
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.go(
                                Screen::Engineering,
                                Some(project_id.clone()),
                                Some(ws_id.clone()),
                                cx,
                            )
                        },
                    ))
                }),
            ))
        };
        columns(
            vec![],
            vec![about.into_any_element(), planning.into_any_element()],
        )
        .child(recent)
        .into_any_element()
    }

    fn repositories_tab(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let manage = project.id.clone();
        let mut list = panel(
            "Repositories",
            Some(project.repositories.len()),
            vec![Button::new("project-manage-repos", "+ Manage repositories")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.show_dialog(Some(manage.clone()), window, cx)
                }))
                .into_any_element()],
        );
        list = if project.repositories.is_empty() {
            list.child(empty("This project has no checkout yet. Add one or assign a repository from another project in project settings."))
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
            vec![list.into_any_element()],
            vec![panel("Ownership", None, Vec::new())
                .child(prose("A repository belongs to exactly one project. Assigning an existing checkout moves its workstreams with it, which is how a plan that started as several imported projects becomes one container."))
                .into_any_element()],
        )
        .into_any_element()
    }

    fn integrations_tab(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let web = |id: &'static str, cx: &mut Context<Self>| {
            Button::new(id, "Manage in web ↗")
                .disabled(!self.hosted)
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.emit(crate::screen::ScreenEvent::OpenInWeb)
                }))
                .into_any_element()
        };
        let facts = |rows: Vec<(&'static str, String)>| {
            div().flex().flex_wrap().gap(px(14.)).children(
                rows.into_iter()
                    .map(|(label, value)| div().min_w(px(160.)).child(fact(label, value))),
            )
        };
        let on_off = |on: bool| if on { "on" } else { "off" }.to_owned();

        let (pill, label) = linear_status(project);
        let mut linear = panel("Linear", None, vec![Pill::new(pill, label).into_any_element(), web("linear-web", cx)])
            .child(prose("Two-way ticket sync: Linear issues appear on this project's board, and edits here push back. Moving a card to In Progress in our planner claims the ticket and starts an agent; a status change made in Linear updates the card but never starts one."));
        if let Some(l) = project.integration("linear") {
            linear = linear.child(facts(vec![
                ("Team", l.config_text("teamId").unwrap_or("—").to_owned()),
                (
                    "Claim as",
                    l.config_text("assigneeId")
                        .unwrap_or("API token owner")
                        .to_owned(),
                ),
                ("Import issues", on_off(l.config_on("importIssues"))),
                ("Export tasks", on_off(l.config_on("exportTasks"))),
                ("Start on In Progress", on_off(l.config_on("autoStart"))),
            ]));
            if let Some(message) = l
                .status
                .message
                .clone()
                .filter(|_| l.status.state == "error")
            {
                linear = linear.child(autopilot_ui::Banner::error(message));
            }
        }

        let (pill, label) = github_status(project);
        let mut github = panel("GitHub Issues", None, vec![Pill::new(pill, label).into_any_element(), web("github-web", cx)])
            .child(prose("Two-way issue sync for one repository. Connecting and reconnecting use GitHub's OAuth device flow, which runs in the web workbench."));
        if let Some(g) = project.integration("github") {
            github = github.child(facts(vec![
                (
                    "Repository",
                    g.config_text("repository").unwrap_or("—").to_owned(),
                ),
                (
                    "Signed in as",
                    g.config_text("oauthLogin")
                        .map(|l| format!("@{l}"))
                        .unwrap_or_else(|| "—".to_owned()),
                ),
                ("Import issues", on_off(g.config_on("importIssues"))),
                ("Export tasks", on_off(g.config_on("exportTasks"))),
                ("Start on In Progress", on_off(g.config_on("autoStart"))),
            ]));
            if g.auth.state == "needs_reauth" {
                github = github.child(autopilot_ui::Banner::error(g.auth.message.clone().unwrap_or_else(|| {
                    "The saved credential was rejected. Reconnect to resume issue sync and delivery.".to_owned()
                })));
            }
        }

        let mut forges = panel("Forge integrations", Some(self.providers.len()), Vec::new());
        forges =
            if self.providers.is_empty() {
                forges.child(empty("No provider status has been read yet."))
            } else {
                forges.child(div().flex().flex_wrap().gap(px(8.)).children(
                    self.providers.iter().map(|p| {
                        div()
                            .w(px(220.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .px(px(10.))
                            .py(px(9.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(color(if p.available {
                                base.accent_dim
                            } else {
                                base.line_soft
                            }))
                            .bg(color(base.panel_2))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(text::control())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if p.label.is_empty() {
                                        p.id.clone()
                                    } else {
                                        p.label.clone()
                                    })
                                    .child(Tag::new(if p.available {
                                        "connected"
                                    } else {
                                        "unavailable"
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(color(base.dim))
                                    .child(p.detail.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(color(base.faint))
                                    .child(format!(
                                        "{} · {}",
                                        if p.capabilities.push {
                                            "push"
                                        } else {
                                            "no push"
                                        },
                                        if p.capabilities.change_requests {
                                            "change requests"
                                        } else {
                                            "no change requests"
                                        }
                                    )),
                            )
                    }),
                ))
            };

        let mut links = panel("Repository links", None, Vec::new());
        links = if project.repositories.is_empty() {
            links.child(prose(
                "Add a repository before linking a forge integration.",
            ))
        } else {
            links.child(div().flex().flex_col().gap(px(4.)).children(
                project.repositories.iter().map(|repo| {
                    div()
                        .flex()
                        .justify_between()
                        .text_size(text::control())
                        .child(repo.name.clone())
                        .child(
                            div()
                                .text_color(color(if repo.has_remote {
                                    base.green
                                } else {
                                    base.faint
                                }))
                                .child(if repo.has_remote {
                                    repo.provider.clone()
                                } else {
                                    "local".to_owned()
                                }),
                        )
                }),
            ))
        };

        columns(
            vec![
                linear.into_any_element(),
                github.into_any_element(),
                forges.into_any_element(),
            ],
            vec![links.into_any_element()],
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

fn rules_tab(project: &Project) -> AnyElement {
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

fn skills_tab() -> AnyElement {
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
