//! The default branch's CI, shown once, on the project that owns it: one row
//! per repository with the head commit, what ran and how it went. A
//! workstream never repeats it; its own branch's runs are in
//! `crate::ci_panel`. Reads `GET /api/projects/:id/ci`. Read-only.

use crate::marks::{forge_mark, state_label};
use crate::panel::{empty, panel};
use crate::screen;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::ci::{self, DefaultBranchCi, ProjectCi};
use autopilot_shared::present::{self, Forge};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Window};
use std::collections::BTreeMap;

enum Load {
    Idle,
    Loading,
    Ready(ProjectCi),
    Failed(String),
}

pub struct ProjectCiPanel {
    client: ApiClient,
    project_id: String,
    /// Where each repository is hosted, for its mark.
    forges: BTreeMap<String, Forge>,
    load: Load,
    /// A refresh in flight while the last answer stays on screen.
    refreshing: bool,
    /// The last refresh failed; what is shown is the earlier read.
    refresh_error: Option<String>,
    epoch: u64,
}

impl ProjectCiPanel {
    pub fn new(client: ApiClient) -> Self {
        Self {
            client,
            project_id: String::new(),
            forges: BTreeMap::new(),
            load: Load::Idle,
            refreshing: false,
            refresh_error: None,
            epoch: 0,
        }
    }

    /// Point the panel at a project; another project reads its own CI.
    pub fn show(&mut self, project: &Project, cx: &mut Context<Self>) {
        self.forges = project
            .repositories
            .iter()
            .map(|repo| (repo.id.clone(), Forge::of(Some(repo.provider.as_str()))))
            .collect();
        if self.project_id != project.id {
            self.project_id = project.id.clone();
            self.load = Load::Idle;
            self.refresh_error = None;
            self.refresh(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.project_id.is_empty() {
            return;
        }
        self.epoch += 1;
        let epoch = self.epoch;
        self.refreshing = true;
        if !matches!(self.load, Load::Ready(_)) {
            self.load = Load::Loading;
        }
        let id = self.project_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.project_ci(&id),
            move |this, result, _| {
                if this.epoch != epoch {
                    return;
                }
                this.refreshing = false;
                match (result, &this.load) {
                    (Ok(reply), _) => {
                        this.refresh_error = None;
                        this.load = Load::Ready(reply);
                    }
                    (Err(error), Load::Ready(_)) => this.refresh_error = Some(error.message()),
                    (Err(error), _) => this.load = Load::Failed(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn row(&self, repo: &DefaultBranchCi) -> AnyElement {
        let base = theme().base;
        let now = present::now_seconds();
        let stale = (self.refresh_error.is_some()
            || ci::is_stale(repo.verified_at.as_deref(), now))
        .then(|| present::age_words(repo.verified_at.as_deref().unwrap_or_default(), now))
        .filter(|age| !age.is_empty());
        let mark = repo.mark(stale);
        let forge = self
            .forges
            .get(&repo.repository_id)
            .copied()
            .unwrap_or(Forge::Other);
        let mut facts: Vec<AnyElement> = vec![div()
            .font_family(MONO_FONT)
            .child(repo.branch.clone())
            .into_any_element()];
        let detail = match (repo.state.as_str(), &repo.scope) {
            ("ok", Some(scope)) if !scope.sha.is_empty() => {
                facts.push(
                    div()
                        .font_family(MONO_FONT)
                        .child(format!("· {}", scope.short_sha()))
                        .into_any_element(),
                );
                if scope.checks.is_empty() {
                    ci::PROJECT_NO_CHECKS.to_owned()
                } else {
                    scope.summary()
                }
            }
            ("ok", _) => ci::PROJECT_NO_CHECKS.to_owned(),
            (_, _) => repo.message.clone().unwrap_or_default(),
        };
        if !detail.is_empty() {
            facts.push(div().child(format!("· {detail}")).into_any_element());
        }
        if let Some(source) = &repo.source {
            facts.push(
                div()
                    .child(format!("· {}", source.label))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(6.))
            .child(forge_mark(forge, 14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(repo.repository.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .children(facts),
                    ),
            )
            .child(state_label(&mark))
            .into_any_element()
    }
}

impl Render for ProjectCiPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let refresh = Button::new("project-ci-refresh", "Refresh")
            .pending(self.refreshing)
            .pending_label("Reading…")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx)))
            .into_any_element();
        let body: AnyElement = match &self.load {
            Load::Idle | Load::Loading => {
                empty("Reading the default branch's CI…").into_any_element()
            }
            Load::Failed(error) => {
                empty(format!("Could not read the default branch's CI: {error}")).into_any_element()
            }
            Load::Ready(reply) if reply.repositories.is_empty() => {
                empty(ci::PROJECT_EMPTY).into_any_element()
            }
            Load::Ready(reply) => div()
                .flex()
                .flex_col()
                .when_some(self.refresh_error.clone(), |el, error| {
                    el.child(empty(format!(
                        "Showing the last read; refreshing failed: {error}"
                    )))
                })
                .children(reply.repositories.iter().map(|repo| self.row(repo)))
                .into_any_element(),
        };
        panel(ci::PROJECT_TITLE, None, vec![refresh]).child(body)
    }
}
