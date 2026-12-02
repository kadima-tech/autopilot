//! The project page's Environments tab: the declared inventory, the state a
//! provider last reported, the production candidate and its blockers, and the
//! guarded release with a confirmation that names the target and version.

use super::{empty, panel, prose, ProjectsScreen, WriteStatus};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, ApiClient, Project};
use autopilot_shared::api::Repository;
use autopilot_shared::environments::{
    blocker_kind_label, candidate_label, check_state_label, checked_label, confidence_tone,
    declare_command, detect_command, environment_summary, health_tone, kind_label,
    provenance_line, read_from_label, release_command, release_flow_line, release_line,
    release_status_label, release_tone, requirement_keys, CandidateFeature, EnvironmentDraft,
    EnvironmentState, EnvironmentView, ReleaseCandidate, ReleaseRecord, READ_FROM,
};
use autopilot_shared::present::{now_seconds, Tone};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, Banner, Button, Dialog, Field, Select, StatusDot, Tag, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, Focusable,
    Subscription, Window,
};
use serde_json::Value;

/* -------------------------------------------------------------------- */
/* Tab                                                                   */
/* -------------------------------------------------------------------- */

impl ProjectsScreen {
    /// Read the ledger for the open project. One request in flight; a refresh
    /// asked for meanwhile runs once after it lands.
    pub(super) fn load_environments(&mut self, cx: &mut Context<Self>) {
        let Some(project_id) = self.open.clone() else {
            return;
        };
        if !self.environments_read.start() {
            return;
        }
        let apply_id = project_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.environment_ledger(&project_id),
            move |this, result, cx| {
                let again = this.environments_read.finish();
                if this.open.as_deref() == Some(apply_id.as_str()) {
                    match result {
                        Ok(ledger) => {
                            this.environments = Some(ledger);
                            this.environments_error = None;
                        }
                        Err(error) => this.environments_error = Some(error.message()),
                    }
                }
                if again {
                    this.load_environments(cx);
                }
            },
        );
    }

    /// Ask the control plane to look at the project's repositories again for
    /// environments and the release flow that deploys them.
    fn detect_environments(&mut self, cx: &mut Context<Self>) {
        let Some(project_id) = self.open.clone() else {
            return;
        };
        if self.environments_detecting {
            return;
        }
        self.environments_detecting = true;
        self.environments_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let (kind, payload) = detect_command(&project_id);
                Ok(run_command(
                    &client,
                    kind,
                    payload,
                    "Could not look for environments.",
                ))
            },
            |this, result, cx| {
                this.environments_detecting = false;
                match result {
                    Ok(Ok(_)) => this.load_environments(cx),
                    Ok(Err(error)) => this.environments_error = Some(error),
                    Err(error) => this.environments_error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn show_environment_dialog(
        &mut self,
        mode: EnvironmentDialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let dialog = cx.new(|cx| EnvironmentDialog::new(client, mode, window, cx));
        let subscription = cx.subscribe(&dialog, |this, _, event: &EnvironmentDialogEvent, cx| {
            match event {
                EnvironmentDialogEvent::Close => {
                    this.environment_dialog = None;
                    cx.notify();
                }
                EnvironmentDialogEvent::Changed => {
                    this.environment_dialog = None;
                    this.load_environments(cx);
                    cx.emit(ScreenEvent::Refresh);
                    cx.notify();
                }
            }
        });
        self.environment_dialog = Some((dialog, subscription));
        cx.notify();
    }

    pub(super) fn environments_tab(
        &mut self,
        project: &Project,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.environments.is_none() && self.environments_error.is_none() {
            self.load_environments(cx);
        }
        let project_id = project.id.clone();

        if let Some(error) = self.environments_error.clone() {
            return panel("Environments", None, Vec::new())
                .child(Banner::error(error))
                .child(
                    div().flex().child(
                        Button::new("environments-retry", "Retry")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.environments_error = None;
                                this.load_environments(cx);
                            })),
                    ),
                )
                .into_any_element();
        }
        let Some(ledger) = self.environments.clone() else {
            return panel("Environments", None, Vec::new())
                .child(empty("Loading environments…"))
                .into_any_element();
        };

        let now = now_seconds();
        let add_project = project_id.clone();
        let repositories = project.repositories.clone();
        let detecting = self.environments_detecting;
        let mut inventory = panel(
            "Environments",
            Some(ledger.environments.len()),
            vec![
                Button::new("environment-detect", "Detect again")
                    .pending(detecting)
                    .pending_label("Looking…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.detect_environments(cx)
                    }))
                    .into_any_element(),
                Button::new("environment-add", "+ Add environment")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_environment_dialog(
                            EnvironmentDialogMode::Declare {
                                project_id: add_project.clone(),
                                existing: None,
                                repositories: repositories.clone(),
                            },
                            window,
                            cx,
                        )
                    }))
                    .into_any_element(),
            ],
        );
        if ledger.environments.is_empty() {
            inventory = inventory.child(empty(
                "No environments declared. Add production, staging or preview so their state has somewhere to live.",
            ));
        } else {
            inventory = inventory.child(div().flex().flex_col().gap(px(5.)).children(
                ledger.environments.iter().map(|environment| {
                    environment_row(environment, &project.repositories, now, cx)
                }),
            ));
        }

        let production = ledger.production_environment();
        let candidate = ledger.candidate.clone().unwrap_or_default();
        let candidate_known = candidate.version.is_some() && candidate.commit.is_some();
        let candidate_body: AnyElement = if candidate_known {
            let mut body = div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(text::heading())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(candidate_label(&candidate)),
                        )
                        .child(
                            div()
                                .text_size(text::small())
                                .text_color(color(theme().base.faint))
                                .child(format!(
                                    "{} merged change{}",
                                    candidate.features.len(),
                                    if candidate.features.len() == 1 { "" } else { "s" }
                                )),
                        ),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(theme().base.faint))
                        .child(format!(
                            "commit {} · detected {}",
                            candidate.commit.as_deref().unwrap_or("unknown"),
                            candidate
                                .detected_at
                                .as_deref()
                                .map(|at| autopilot_shared::present::relative_time(at, now))
                                .unwrap_or_else(|| "unknown".to_owned())
                        )),
                )
                .children(candidate.features.iter().map(feature_row));
            if let Some(production) = production {
                let mode = EnvironmentDialogMode::Release {
                    project_id: project_id.clone(),
                    environment: production.clone(),
                    candidate: candidate.clone(),
                };
                let ready = ledger.release_ready();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new("environment-release", "Review release")
                                .primary()
                                .disabled(!ready)
                                .explains_when_disabled()
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.show_environment_dialog(mode.clone(), window, cx)
                                })),
                        )
                        .child(hint_text(if ready {
                            "Names the environment and version before anything is sent."
                        } else {
                            "Clear the production blockers first."
                        })),
                );
            }
            body.into_any_element()
        } else {
            empty("No merged change is ready. Merge a change first; the candidate is the newest unreleased merge.")
                .into_any_element()
        };
        let candidate_panel = panel("Production candidate", None, Vec::new()).child(candidate_body);

        let blockers = production.map(|env| env.blockers.clone()).unwrap_or_default();
        let mut blocker_panel = panel("Production blockers", Some(blockers.len()), Vec::new());
        blocker_panel = if production.is_none() {
            blocker_panel.child(empty(
                "This project has no production environment yet. Add one to guard its releases.",
            ))
        } else if blockers.is_empty() {
            blocker_panel.child(prose(
                "No blockers. Every required check and flag is in place and the candidate can be released.",
            ))
        } else {
            blocker_panel.child(div().flex().flex_col().gap(px(4.)).children(
                blockers.iter().map(|blocker| {
                    let base = theme().base;
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(color(base.line_soft))
                        .bg(color(base.panel_2))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(Tag::new(blocker_kind_label(&blocker.kind)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(text::control())
                                        .child(blocker.label.clone()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child(blocker.detail.clone()),
                        )
                }),
            ))
        };

        let mut releases = panel("Recent releases", Some(ledger.releases.len()), Vec::new());
        releases = if ledger.releases.is_empty() {
            releases.child(empty(
                "No releases recorded yet. A blocked or failed attempt is recorded here too.",
            ))
        } else {
            releases.child(div().flex().flex_col().gap(px(2.)).children(
                ledger
                    .releases
                    .iter()
                    .take(8)
                    .map(|release| release_row(release, now)),
            ))
        };

        let base = theme().base;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(inventory)
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(candidate_panel))
                    .child(div().flex_1().min_w_0().child(blocker_panel)),
            )
            .child(releases)
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(format!(
                        "Provider {} · state only changes when a reading arrives",
                        production
                            .map(|env| env.provider.clone())
                            .unwrap_or_else(|| "none".to_owned())
                    )),
            )
            .into_any_element()
    }
}

fn environment_row(
    environment: &EnvironmentView,
    repositories: &[Repository],
    now: i64,
    cx: &mut Context<ProjectsScreen>,
) -> AnyElement {
    let base = theme().base;
    let id = environment.id.clone();
    let project_id = environment.project_id.clone();
    let existing = environment.clone();
    let repositories = repositories.to_vec();
    let detection = environment.detection.clone();
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .px(px(9.))
        .py(px(8.))
        .rounded(px(7.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.panel_2))
        .child(
            div()
                .pt(px(2.))
                .child(StatusDot::new(health_tone(&environment.state.health).into())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(text::heading())
                                .child(environment.name.clone()),
                        )
                        .child(Tag::new(kind_label(&environment.kind)))
                        .when(environment.protected, |el| el.child(Tag::new("protected")))
                        .when(environment.derived, |el| el.child(Tag::new("derived")))
                        .when_some(environment.repository_name.clone(), |el, name| {
                            el.child(Tag::new(name))
                        }),
                )
                .child(
                    div()
                        .text_size(text::control())
                        .text_color(color(base.dim))
                        .child(environment_summary(environment)),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!(
                            "{} · {}{}",
                            checked_label(&environment.state, now),
                            environment.provider,
                            environment
                                .url
                                .as_deref()
                                .map(|url| format!(" · {url}"))
                                .unwrap_or_default()
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(StatusDot::new(
                            detection
                                .as_ref()
                                .map(|found| confidence_tone(&found.confidence))
                                .unwrap_or(Tone::Faint)
                                .into(),
                        ))
                        .child(provenance_line(environment))
                        .when_some(environment.release_flow.as_ref(), |el, flow| {
                            el.child(format!("· {}", release_flow_line(flow)))
                        }),
                )
                .children(detection.iter().flat_map(|found| found.evidence.iter()).take(3).map(
                    |line| {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(format!("– {line}"))
                    },
                ))
                .when(!environment.state.checks.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(check_line(&environment.state)),
                    )
                }),
        )
        .child(
            Button::new(gpui::ElementId::Name(format!("environment-edit-{id}").into()), "Edit").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.show_environment_dialog(
                        EnvironmentDialogMode::Declare {
                            project_id: project_id.clone(),
                            existing: Some(existing.clone()),
                            repositories: repositories.clone(),
                        },
                        window,
                        cx,
                    )
                },
            )),
        )
        .into_any_element()
}

fn check_line(state: &EnvironmentState) -> String {
    state
        .checks
        .iter()
        .map(|check| format!("{}: {}", check.label, check_state_label(&check.state)))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn feature_row(feature: &CandidateFeature) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(text::small())
        .text_color(color(base.dim))
        .child(StatusDot::new(
            if feature.status == "done" {
                Tone::Green
            } else {
                Tone::Amber
            }
            .into(),
        ))
        .child(div().flex_1().min_w_0().truncate().child(feature.title.clone()))
        .child(
            div()
                .text_size(px(9.5))
                .text_color(color(base.faint))
                .child(feature.status.replace('_', " ")),
        )
        .into_any_element()
}

fn release_row(release: &ReleaseRecord, now: i64) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(7.))
        .py(px(5.))
        .rounded(px(6.))
        .text_size(text::small())
        .text_color(color(base.dim))
        .child(StatusDot::new(release_tone(&release.status).into()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(release_line(release, now)),
        )
        .child(
            div()
                .text_size(px(9.5))
                .text_color(color(base.faint))
                .child(release_status_label(&release.status)),
        )
        .into_any_element()
}

/* -------------------------------------------------------------------- */
/* Dialog                                                                */
/* -------------------------------------------------------------------- */

pub(super) enum EnvironmentDialogEvent {
    Close,
    /// A declaration or release was accepted; the screen re-reads the ledger.
    Changed,
}

#[derive(Clone)]
pub(super) enum EnvironmentDialogMode {
    Release {
        project_id: String,
        environment: EnvironmentView,
        candidate: ReleaseCandidate,
    },
    Declare {
        project_id: String,
        existing: Option<EnvironmentView>,
        /// The project's applications an environment can belong to.
        repositories: Vec<Repository>,
    },
}

pub(super) struct EnvironmentDialog {
    client: ApiClient,
    mode: EnvironmentDialogMode,
    name: Entity<TextInput>,
    url: Entity<TextInput>,
    checks: Entity<TextInput>,
    flags: Entity<TextInput>,
    branch: Entity<TextInput>,
    tag: Entity<TextInput>,
    workflow: Entity<TextInput>,
    deployment: Entity<TextInput>,
    confirm: Entity<TextInput>,
    kind: String,
    provider: String,
    /// The application's repository id; empty for none.
    repository_id: String,
    /// One of `READ_FROM`; empty when no release flow is set.
    read_from: String,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<EnvironmentDialogEvent> for EnvironmentDialog {}

impl EnvironmentDialog {
    pub(super) fn new(
        client: ApiClient,
        mode: EnvironmentDialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (name_text, url_text, checks_text, flags_text, kind, provider) = match &mode {
            EnvironmentDialogMode::Declare {
                existing: Some(existing),
                ..
            } => (
                existing.name.clone(),
                existing.url.clone().unwrap_or_default(),
                requirement_keys(&existing.required_checks),
                requirement_keys(&existing.required_flags),
                existing.kind.clone(),
                existing.provider.clone(),
            ),
            _ => (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                "staging".to_owned(),
                "none".to_owned(),
            ),
        };
        let (repository_id, flow) = match &mode {
            EnvironmentDialogMode::Declare {
                existing: Some(existing),
                ..
            } => (
                existing.repository_id.clone().unwrap_or_default(),
                existing.release_flow.clone().unwrap_or_default(),
            ),
            // A new environment starts on the project's only application, when it has one.
            EnvironmentDialogMode::Declare { repositories, .. } if repositories.len() == 1 => {
                (repositories[0].id.clone(), Default::default())
            }
            _ => Default::default(),
        };
        let flow_input =
            |placeholder: &'static str, value: Option<String>, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut input = TextInput::new(placeholder, cx);
                    input.set_text(value.unwrap_or_default(), cx);
                    input
                })
            };
        let branch = flow_input("main", flow.branch.clone(), cx);
        let tag = flow_input("v*", flow.tag.clone(), cx);
        let workflow = flow_input("deploy.yml", flow.workflow.clone(), cx);
        let deployment = flow_input("production", flow.deployment.clone(), cx);
        let name = cx.new(|cx| {
            let mut input = TextInput::new("Staging", cx);
            input.set_text(name_text, cx);
            input
        });
        let url = cx.new(|cx| {
            let mut input = TextInput::new("https://staging.example.test", cx);
            input.set_text(url_text, cx);
            input
        });
        let checks = cx.new(|cx| {
            let mut input = TextInput::new("smoke, health=Health check", cx);
            input.set_text(checks_text, cx);
            input
        });
        let flags = cx.new(|cx| {
            let mut input = TextInput::new("new-checkout=New checkout", cx);
            input.set_text(flags_text, cx);
            input
        });
        let confirm = cx.new(|cx| TextInput::new("Type the environment name", cx));
        let focus = match &mode {
            EnvironmentDialogMode::Release { .. } => confirm.focus_handle(cx),
            EnvironmentDialogMode::Declare { .. } => name.focus_handle(cx),
        };
        window.focus(&focus);

        let mut inputs = Vec::new();
        inputs.push(cx.observe(&confirm, |_, _, cx| cx.notify()));
        inputs.push(cx.observe(&name, |_, _, cx| cx.notify()));
        // The kind select is rendered from `self.kind`; nothing observes it.

        Self {
            client,
            mode,
            name,
            url,
            checks,
            flags,
            branch,
            tag,
            workflow,
            deployment,
            confirm,
            kind,
            provider,
            repository_id,
            read_from: flow.read_from.clone(),
            status: WriteStatus::default(),
            _inputs: inputs,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(EnvironmentDialogEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        match self.mode.clone() {
            EnvironmentDialogMode::Release {
                project_id,
                environment,
                candidate,
            } => {
                let typed = self.confirm.read(cx).text().trim().to_owned();
                if typed != environment.name {
                    self.status.error = Some(format!(
                        "Type {} exactly to confirm this release.",
                        environment.name
                    ));
                    cx.notify();
                    return;
                }
                let Some((kind, payload)) = release_command(&project_id, &environment, &candidate)
                else {
                    self.status.error = Some("There is no production candidate to release.".to_owned());
                    cx.notify();
                    return;
                };
                self.send(kind, payload, "Could not release.", cx);
            }
            EnvironmentDialogMode::Declare {
                project_id,
                existing,
                ..
            } => {
                let name = self.name.read(cx).text().trim().to_owned();
                if name.is_empty() {
                    self.status.error = Some("Give the environment a name.".to_owned());
                    cx.notify();
                    return;
                }
                let (kind, payload) = declare_command(
                    &project_id,
                    &EnvironmentDraft {
                        environment_id: existing.as_ref().map(|env| env.id.as_str()),
                        name: &name,
                        kind: &self.kind,
                        url: self.url.read(cx).text(),
                        provider: &self.provider,
                        checks: self.checks.read(cx).text(),
                        flags: self.flags.read(cx).text(),
                        repository_id: &self.repository_id,
                        read_from: &self.read_from,
                        branch: self.branch.read(cx).text(),
                        tag: self.tag.read(cx).text(),
                        workflow: self.workflow.read(cx).text(),
                        deployment: self.deployment.read(cx).text(),
                    },
                );
                self.send(kind, payload, "Could not save the environment.", cx);
            }
        }
    }

    fn send(
        &mut self,
        kind: &'static str,
        payload: Value,
        fallback: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, kind, payload, fallback)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        this.status.note = Some(match this.mode {
                            EnvironmentDialogMode::Release { .. } => {
                                "Release recorded.".to_owned()
                            }
                            EnvironmentDialogMode::Declare { .. } => {
                                "Environment saved.".to_owned()
                            }
                        });
                        cx.emit(EnvironmentDialogEvent::Changed);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn render_release(&self, environment: &EnvironmentView, candidate: &ReleaseCandidate) -> AnyElement {
        let base = theme().base;
        let version = candidate.version.as_deref().unwrap_or("unknown");
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(prose(format!(
                "This records a release of {version} to {}. The previous deployment stays visible until the new state is reported.",
                environment.name
            )))
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(format!("Environment · {}", environment.name))
                    .child(format!("Version · {version}"))
                    .child(format!(
                        "Commit · {}",
                        candidate.commit.as_deref().unwrap_or("unknown")
                    ))
                    .child(format!(
                        "Features · {}",
                        candidate.features.len()
                    )),
            )
            .child(
                Field::new(
                    format!("Type {} to confirm", environment.name),
                    self.confirm.clone(),
                )
                .hint("The server refuses a release when the typed name or version does not match."),
            )
            .into_any_element()
    }

    fn render_declare(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let kinds = ["production", "staging", "preview", "custom"];
        let selected = kinds.iter().position(|kind| *kind == self.kind);
        let kind = Field::new(
            "Kind",
            Select::new("environment-kind")
                .options(kinds.iter().map(|kind| kind_label(kind)))
                .selected(selected)
                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                    if let Some(kind) = kinds.get(*ix) {
                        this.kind = (*kind).to_owned();
                        if this.kind == "production" {
                            this.provider = "none".to_owned();
                        }
                        cx.notify();
                    }
                })),
        );
        let repositories = match &self.mode {
            EnvironmentDialogMode::Declare { repositories, .. } => repositories.clone(),
            _ => Vec::new(),
        };
        let application_ids: Vec<String> =
            repositories.iter().map(|repo| repo.id.clone()).collect();
        let application_names: Vec<String> = std::iter::once("No application".to_owned())
            .chain(repositories.iter().map(|repo| repo.name.clone()))
            .collect();
        let application_selected = application_ids
            .iter()
            .position(|id| *id == self.repository_id)
            .map(|ix| ix + 1)
            .unwrap_or(0);
        let application = Field::new(
            "Application",
            Select::new("environment-application")
                .options(application_names)
                .selected(Some(application_selected))
                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                    this.repository_id = ix
                        .checked_sub(1)
                        .and_then(|ix| application_ids.get(ix))
                        .cloned()
                        .unwrap_or_default();
                    cx.notify();
                })),
        );
        let read_options: Vec<&str> = std::iter::once("Not configured")
            .chain(READ_FROM.iter().map(|source| read_from_label(source)))
            .collect();
        let read_selected = READ_FROM
            .iter()
            .position(|source| *source == self.read_from)
            .map(|ix| ix + 1)
            .unwrap_or(0);
        let read_from = Field::new(
            "Read deployed state from",
            Select::new("environment-read-from")
                .options(read_options)
                .selected(Some(read_selected))
                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                    this.read_from = ix
                        .checked_sub(1)
                        .and_then(|ix| READ_FROM.get(ix))
                        .map(|source| (*source).to_owned())
                        .unwrap_or_default();
                    cx.notify();
                })),
        );
        let mut fields = vec![
            Field::new("Name", self.name.clone()).into_any_element(),
            kind.into_any_element(),
            Field::new("URL", self.url.clone())
                .hint("Optional; where this environment is reachable.")
                .into_any_element(),
            application.into_any_element(),
            read_from.into_any_element(),
        ];
        let (subject, hint) = match self.read_from.as_str() {
            "deployment" => (
                Some(Field::new("Deployment environment", self.deployment.clone())),
                "The environment name on the forge, for example production.",
            ),
            "workflow" => (
                Some(Field::new("Deploy workflow", self.workflow.clone())),
                "The CI workflow file or name that deploys. Its newest passing run is what is live.",
            ),
            "tag" => (
                Some(Field::new("Release tag", self.tag.clone())),
                "A tag name or pattern that marks a release, for example v*.",
            ),
            "branch" => (None, "The head of the release branch is what is live."),
            _ => (
                None,
                "Choose where the deployed version is read from. Without one the environment stays unknown.",
            ),
        };
        fields.extend(subject.map(|field| field.hint(hint).into_any_element()));
        if self.read_from.is_empty() || self.read_from == "branch" {
            fields.push(hint_text(hint).into_any_element());
        }
        if !self.read_from.is_empty() {
            fields.push(
                Field::new("Release branch", self.branch.clone())
                    .hint(if self.read_from == "branch" {
                        "Required: the branch whose head is deployed."
                    } else {
                        "Optional: the branch a release is cut from or deployed from."
                    })
                    .into_any_element(),
            );
        }
        fields.extend([
            Field::new("Required checks", self.checks.clone())
                .hint("Comma-separated keys, or key=Label. A missing or unpassed check blocks production.")
                .into_any_element(),
            Field::new("Required feature flags", self.flags.clone())
                .hint("Comma-separated keys, or key=Label. An off flag blocks production.")
                .into_any_element(),
        ]);
        fields
    }
}

impl gpui::Render for EnvironmentDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.status.busy;
        let title = match &self.mode {
            EnvironmentDialogMode::Release {
                environment,
                candidate,
                ..
            } => format!(
                "Release {} to {}",
                candidate.version.as_deref().unwrap_or("candidate"),
                environment.name
            ),
            EnvironmentDialogMode::Declare {
                existing: Some(existing),
                ..
            } => format!("Edit {}", existing.name),
            EnvironmentDialogMode::Declare { .. } => "Add environment".to_owned(),
        };
        let body: Vec<AnyElement> = match &self.mode {
            EnvironmentDialogMode::Release {
                environment,
                candidate,
                ..
            } => vec![self.render_release(environment, candidate)],
            EnvironmentDialogMode::Declare { .. } => self.render_declare(cx),
        };
        let typed = self.confirm.read(cx).text().trim().to_owned();
        let release_ready = match &self.mode {
            EnvironmentDialogMode::Release { environment, .. } => typed == environment.name,
            EnvironmentDialogMode::Declare { .. } => true,
        };
        let primary = match &self.mode {
            EnvironmentDialogMode::Release { environment, .. } => {
                format!("Release to {}", environment.name)
            }
            EnvironmentDialogMode::Declare { .. } => "Save environment".to_owned(),
        };

        let mut dialog = Dialog::new("environment-dialog", title)
            .children(body)
            .children(self.status.banners());
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        dialog
            .footer(
                Button::new("environment-dialog-cancel", "Cancel")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("environment-dialog-submit", primary)
                    .primary()
                    .disabled(!release_ready)
                    .pending(busy)
                    .pending_label("Sending…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            )
    }
}
